//! What a command can see: the system read-only, an empty home with only toolchains in it, and the project.

use crate::git::{self, Git};
use anyhow::{Context, Result, bail, ensure};
use ignore::{WalkBuilder, WalkState};
use std::{
    ffi::{OsStr, OsString},
    fs::{self, File, FileType},
    io::Read,
    path::{Path, PathBuf},
};

/// Shown read-only from the home folder. Listed one by one so that tokens lying next to them stay out.
const TOOLS: &[&str] = &[
    ".cargo/bin",
    ".rustup",
    ".nvm",
    ".bun",
    ".deno",
    ".volta",
    ".pyenv",
    ".rbenv",
    ".asdf",
    ".sdkman",
    ".ghcup",
    ".elan",
    ".juliaup",
    ".nix-profile",
    "go/bin",
    ".local/bin",
    ".local/lib",
    ".local/share/mise",
    ".local/share/uv",
    ".local/share/pipx",
    ".local/share/pnpm",
    ".local/share/fnm",
];

/// Folders of programs that `~/.local/bin` and the like often lead to. Each folder in them is one program.
const HOMES_OF_TOOLS: &[&str] = &[".local/opt", ".local/share", ".local", ".opt", "opt"];

/// Caches that builds write to. The user's own copy of a download cache is the read-only base; for `.cache` it is
/// empty. What commands add lies in layers like the project's files, one per step. So a lane of a race cannot spoil
/// the cache of another, and going back takes the caches along.
const CACHES: &[&str] = &[".cache", ".cargo/registry", ".cargo/git", "go/pkg/mod"];

/// Ends of paths that are masked wherever a shown folder holds them. To show one of them itself is refused.
const SECRETS: &[&str] = &[
    ".aws",
    ".azure",
    ".claude",
    ".claude.json",
    ".codex",
    ".docker",
    ".gemini",
    ".git-credentials",
    ".gnupg",
    ".kube",
    ".netrc",
    ".npmrc",
    ".password-store",
    ".pgpass",
    ".pypirc",
    ".qoder",
    ".ssh",
    ".vault-token",
    "credentials.json",
    "credentials.toml",
    ".credentials.json",
    ".mozilla",
    ".thunderbird",
    ".config/anthropic",
    ".config/Bitwarden",
    ".config/BraveSoftware",
    ".config/chromium",
    ".config/gcloud",
    ".config/gh",
    ".config/google-chrome",
    ".config/op",
    ".config/rclone",
    ".config/sops",
    ".local/share/keyrings",
    ".local/share/kwalletd",
    ".local/share/opencode/auth.json",
];
/// What in the folders of other agents is not secret. Skills may bring scripts that commands need.
const HARMLESS: &[&str] = &["agents", "commands", "plugins", "prompts", "skills"];
/// Sockets of the desktop, processes and devices. A read-only mount does not stop anyone from talking to a socket.
const LIVE: &[&str] = &["/run", "/var/run", "/proc", "/sys", "/dev"];
/// Kinds of files that hold keys and nothing else.
const KEY_FILES: &[&str] = &["p12", "pfx", "jks", "keystore", "kdbx", "ppk"];
/// So many mounts would make every command slow, and bwrap's command line too long.
const MAX_SECRETS: usize = 3000;

const ENV: &[&str] = &[
    "PATH",
    "LANG",
    "LANGUAGE",
    "TERM",
    "COLORTERM",
    "USER",
    "LOGNAME",
    "SHELL",
    "TZ",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
    "GOPATH",
    "GOROOT",
    "JAVA_HOME",
    "NVM_DIR",
    "BUN_INSTALL",
    "DENO_INSTALL",
    "VOLTA_HOME",
    "PYENV_ROOT",
    "PNPM_HOME",
    "MISE_DATA_DIR",
    "ANDROID_HOME",
    "ANDROID_SDK_ROOT",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
];

const SYSTEM: &[&str] = &[
    "/usr", "/etc", "/bin", "/sbin", "/lib", "/lib64", "/lib32", "/opt", "/nix", "/proc", "/dev",
    "/sys", "/boot",
];

pub struct Sandbox {
    /// What comes before the temporary folder, and what comes after it up to the project. Those two differ per layer.
    start: Vec<OsString>,
    base: Vec<OsString>,
    /// Hidden files and folders, true for folders.
    masks: Vec<(PathBuf, bool)>,
    blank: PathBuf,
    /// The session data, when it lies in a folder that is shown.
    data: Option<PathBuf>,
    project: PathBuf,
    /// Links that lead to the project, with where they point to.
    links: Vec<(PathBuf, PathBuf)>,
    /// What is shown of the home folder.
    shown: Vec<PathBuf>,
    /// Where the user's shell finds programs.
    path: Vec<PathBuf>,
    /// The repository, when it is not in the project itself.
    pub git: Option<Git>,
    /// The temporary folder is the first of them.
    pub caches: Vec<Cache>,
}

/// A folder outside the project that commands may write to. What they write lies in the layers.
pub struct Cache {
    /// Names its folder in a layer.
    pub name: String,
    host: PathBuf,
    dest: PathBuf,
    pub mode: u32,
}

pub const TMP: &str = "tmp";
pub const GIT: &str = "git";

pub struct Mount {
    /// Lowest first, without the base.
    pub lowers: Vec<PathBuf>,
    pub upper: PathBuf,
    pub work: PathBuf,
}

/// A command line made of pairs and triples reads better with this.
fn push(args: &mut Vec<OsString>, parts: &[&dyn AsRef<OsStr>]) {
    args.extend(parts.iter().map(|p| p.as_ref().to_owned()));
}

impl Sandbox {
    /// All paths must be canonical.
    pub fn new(
        project: &Path,
        data: &Path,
        expose: &[PathBuf],
        memory: u64,
        home: &Path,
        vars: &[(OsString, OsString)],
        given: &Path,
    ) -> Result<Sandbox> {
        ensure!(
            !home.starts_with(project),
            "{} holds your home folder; start in a project folder instead",
            project.display()
        );
        let inside_system = |p: &Path| SYSTEM.iter().any(|s| p.starts_with(s));
        ensure!(
            !inside_system(project),
            "{} is a system folder",
            project.display()
        );
        ensure!(
            !data.starts_with(project) && !project.starts_with(data),
            "the project and the session data must not lie inside each other"
        );

        let mut args = vec![];
        let a = &mut args;
        for flag in [
            "--unshare-user",
            "--disable-userns",
            "--unshare-pid",
            "--unshare-ipc",
            "--unshare-uts",
            "--unshare-cgroup-try",
            "--die-with-parent",
            "--new-session",
            "--clearenv",
        ] {
            push(a, &[&flag]);
        }
        push(a, &[&"--hostname", &"rewind"]);
        for (key, value) in vars {
            let name = key.to_string_lossy();
            if ENV.contains(&&*name) || name.starts_with("LC_") {
                push(a, &[&"--setenv", key, value]);
            }
        }
        for (key, value) in [
            ("HOME", home.into()),
            ("XDG_CACHE_HOME", home.join(".cache")),
            ("GIT_TERMINAL_PROMPT", "0".into()),
            // Else every run of Python would leave files in the project that nobody wrote.
            ("PYTHONPYCACHEPREFIX", "/tmp/pycache".into()),
            ("PAGER", "cat".into()),
            ("GIT_PAGER", "cat".into()),
            // The key is not in here. Without it a commit would fail where the project asks for a signature.
            ("GIT_CONFIG_COUNT", "2".into()),
            ("GIT_CONFIG_KEY_0", "commit.gpgsign".into()),
            ("GIT_CONFIG_VALUE_0", "false".into()),
            ("GIT_CONFIG_KEY_1", "tag.gpgsign".into()),
            ("GIT_CONFIG_VALUE_1", "false".into()),
        ] {
            push(a, &[&"--setenv", &key, &value]);
        }

        for dir in ["/usr", "/etc", "/opt", "/nix"] {
            push(a, &[&"--ro-bind-try", &dir, &dir]);
        }
        for dir in ["/bin", "/sbin", "/lib", "/lib64", "/lib32"] {
            match fs::read_link(dir) {
                Ok(target) => push(a, &[&"--symlink", &target, &dir]),
                Err(_) => push(a, &[&"--ro-bind-try", &dir, &dir]),
            }
        }
        // Some systems keep homes in /var/home and link to them.
        if let Ok(target) = fs::read_link("/home") {
            push(a, &[&"--symlink", &target, &"/home"]);
        }
        push(a, &[&"--dev", &"/dev", &"--proc", &"/proc"]);
        // It lives in memory. A full disk is an error a build can report; running out of memory kills it.
        let size = memory / 2;
        if size > 0 {
            push(a, &[&"--size", &size.to_string()]);
        }
        push(a, &[&"--perms", &"1777", &"--tmpfs", &"/var/tmp"]);
        let start = std::mem::take(a);
        push(a, &[&"--tmpfs", &"/run", &"--tmpfs", &home]);
        push(
            a,
            &[
                &"--ro-bind-try",
                &"/run/current-system",
                &"/run/current-system",
            ],
        );

        // It lists the names of the user's keys.
        if Path::new("/proc/keys").exists() {
            push(a, &[&"--ro-bind", &"/dev/null", &"/proc/keys"]);
        }

        let empty = data.join("cache/empty");
        fs::create_dir_all(&empty)?;
        let below = data.join("cache/tmp");
        let blank = data.join("cache/blank");
        fs::write(&blank, "")?;
        let var = |name: &str| vars.iter().find(|(k, _)| k == name).map(|(_, v)| v);
        let config = var("XDG_CONFIG_HOME").map(Path::new);
        if let Some(text) = git::identity(project, home, config) {
            let file = data.join("cache/gitconfig");
            fs::write(&file, text)?;
            push(a, &[&"--ro-bind", &file, &home.join(".gitconfig")]);
        }

        // Tools that were moved with a variable are shown where they are.
        let moved = |var: &str, usual: &str| {
            vars.iter()
                .find(|(k, _)| k == var)
                .map(|(_, v)| PathBuf::from(v))
                .filter(|p| p.is_absolute() && !inside_system(p) && !home.starts_with(p))
                .unwrap_or_else(|| home.join(usual))
        };
        let cargo = moved("CARGO_HOME", ".cargo");
        let place = |rel: &str| match rel.strip_prefix(".cargo/") {
            Some(rest) => cargo.join(rest),
            None => home.join(rel),
        };
        let mut shown: Vec<PathBuf> = TOOLS.iter().map(|t| place(t)).collect();
        shown.push(moved("RUSTUP_HOME", ".rustup"));
        shown.push("/home/linuxbrew/.linuxbrew".into());
        for name in ["config.toml", "config"] {
            let config = cargo.join(name);
            // Registry tokens may be written straight into it.
            if fs::read_to_string(&config).is_ok_and(|t| !t.contains("token") && !t.contains('@')) {
                shown.push(config);
            }
        }
        shown.retain(|p| p.exists());
        let bins = [place(".local/bin"), place(".cargo/bin"), place("go/bin")];
        for path in bins.iter().flat_map(|b| behind_links(b, home)) {
            let there = inside_system(&path) || shown.iter().any(|s| path.starts_with(s));
            let near = path.starts_with(project) || project.starts_with(&path);
            if !there && !near && !data.starts_with(&path) && refuse_secret(&path).is_ok() {
                shown.push(path);
            }
        }
        let tools = shown.len();
        let own = own_keys(home, config);
        for given in expose {
            let path = given
                .canonicalize()
                .with_context(|| format!("cannot expose {}", given.display()))?;
            // Under either name, as one may be a link to the other.
            for path in [given, &path] {
                refuse_secret(path)
                    .with_context(|| format!("refusing to expose {}", given.display()))?;
            }
            // Not masked: a file that is replaced, as at every renewal of a login, loses its mask in a sandbox that runs.
            if let Some(key) = own.iter().find(|k| k.starts_with(&path)) {
                bail!(
                    "refusing to expose {}, it holds the keys and logins of Rewind in {}; expose only the folders that \
                     you need",
                    path.display(),
                    key.display()
                );
            }
            if home.starts_with(&path) {
                bail!(
                    "refusing to expose {}, it holds your home folder",
                    path.display()
                );
            }
            shown.push(path);
        }
        let mut masks = vec![];
        for (n, path) in shown.iter().enumerate() {
            push(a, &[&"--ro-bind-try", path, path]);
            // Toolchains have a known shape. What the user adds may be anything.
            let depth = (n < tools).then_some(3);
            for secret in find_secrets(path, depth) {
                let is_dir = secret.is_dir();
                masks.push((secret, is_dir));
            }
            ensure!(
                masks.len() <= MAX_SECRETS,
                "{} holds too many files that look like keys; expose a smaller folder",
                path.display()
            );
        }
        let data = shown
            .iter()
            .any(|p| data.starts_with(p))
            .then_some(data.into());

        // Kept from step to step: agents leave notes and helpers there for later commands.
        // What is mounted below it has its place there already, or making one would count as a change.
        fs::create_dir_all(&below)?;
        let mut caches = vec![Cache {
            name: TMP.into(),
            host: below,
            dest: "/tmp".into(),
            mode: 0o1777,
        }];
        for rel in CACHES {
            let dest = place(rel);
            let host = if dest.is_dir() { &dest } else { &empty };
            // The rest of the user's own ~/.cache may hold anything, so it is not shown.
            let host = if *rel == ".cache" { &empty } else { host };
            caches.push(Cache {
                name: rel.trim_start_matches('.').replace('/', "-"),
                host: host.clone(),
                dest,
                mode: 0o755,
            });
        }
        let git = git::find(project, home);
        if let Some(git) = &git {
            if git.part.is_some() {
                // The project is a mount of its own.
                push(a, &[&"--setenv", &"GIT_DISCOVERY_ACROSS_FILESYSTEM", &"1"]);
            }
            caches.push(Cache {
                name: GIT.into(),
                host: git.dir.clone(),
                dest: git.dir.clone(),
                mode: 0o755,
            });
        }
        let path = var("PATH").map(std::env::split_paths).into_iter().flatten();
        let links = links_to(given, project);
        let hidden = |p: &Path| !inside_system(p) && !shown.iter().any(|s| p.starts_with(s));
        let sandbox = Sandbox {
            links: links.into_iter().filter(|l| hidden(&l.0)).collect(),
            path: path.collect(),
            git,
            start,
            base: args,
            shown,
            masks,
            blank,
            data,
            project: project.into(),
            caches,
        };
        for place in [home, project] {
            sandbox.place_in_tmp(place, true)?;
        }
        Ok(sandbox)
    }

    /// Hides the secrets in a folder that is shown to one program only. Not in one that is for secrets itself: that is
    /// shown because the program needs them, and the user has agreed.
    pub fn masks_in(&self, path: &Path) -> Result<Vec<OsString>> {
        let mut out = vec![];
        if !path.is_dir() || refuse_secret(path).is_err() {
            return Ok(out);
        }
        // Packages have a known shape, and there are many of them.
        let depth = path.ends_with("node_modules").then_some(3);
        let secrets = find_secrets(path, depth);
        ensure!(
            secrets.len() <= MAX_SECRETS,
            "{} holds too many files that look like keys; name a smaller folder",
            path.display()
        );
        for secret in &secrets {
            match secret.is_dir() {
                true => push(&mut out, &[&"--tmpfs", secret]),
                false => push(&mut out, &[&"--ro-bind", &self.blank, secret]),
            }
        }
        Ok(out)
    }

    /// What is mounted in the temporary folder needs a place there. Making it while a command runs would count as a
    /// change of that command.
    pub fn place_in_tmp(&self, path: &Path, dir: bool) -> Result<()> {
        let Ok(rel) = path.strip_prefix("/tmp") else {
            return Ok(());
        };
        let place = self.caches[0].host.join(rel);
        if dir {
            fs::create_dir_all(&place)?;
        } else if !place.exists() {
            fs::create_dir_all(place.parent().unwrap_or(&place))?;
            fs::write(&place, "")?;
        }
        Ok(())
    }

    /// The user's own folder below the cache `n`.
    pub fn cache_base(&self, n: usize) -> PathBuf {
        self.caches[n].host.clone()
    }

    /// Arguments for bwrap. `caches` go with `self.caches`. `limit` is shell code that runs before the command.
    pub fn args(
        &self,
        mount: &Mount,
        caches: &[Mount],
        network: bool,
        limit: &str,
        command: &str,
    ) -> Vec<OsString> {
        let mut args = self.start.clone();
        let a = &mut args;
        let mut caches = self.caches.iter().zip(caches);
        if let Some((tmp, mount)) = caches.next() {
            overlay(a, &tmp.host, mount, &tmp.dest);
        }
        a.extend(self.base.iter().cloned());
        for (path, is_dir) in &self.masks {
            // One that is gone by now has nothing to mount on.
            match path.symlink_metadata() {
                Ok(m) if m.is_dir() && *is_dir => push(a, &[&"--tmpfs", path]),
                Ok(m) if m.is_file() => push(a, &[&"--ro-bind", &self.blank, path]),
                _ => {}
            }
        }
        if let Some(data) = &self.data {
            push(a, &[&"--tmpfs", data]);
        }
        for (cache, mount) in caches {
            overlay(a, &cache.host, mount, &cache.dest);
        }
        if network {
            // Often a link into /run, which is hidden.
            if let Ok(real) = fs::canonicalize("/etc/resolv.conf")
                && !real.starts_with("/etc")
            {
                push(a, &[&"--ro-bind", &real, &real]);
            }
        } else {
            push(a, &[&"--unshare-net"]);
            // Otherwise they try, and wait, before they fall back to what is on disk.
            push(a, &[&"--setenv", &"CARGO_NET_OFFLINE", &"true"]);
            push(a, &[&"--setenv", &"GOPROXY", &"off"]);
        }
        overlay(a, &self.project, mount, &self.project);
        for (link, to) in &self.links {
            push(a, &[&"--symlink", to, link]);
        }
        push(a, &[&"--chdir", &self.project, &"--"]);
        let shell = ["/usr/bin/bash", "/bin/bash"]
            .into_iter()
            .find(|s| Path::new(s).exists())
            .unwrap_or("/bin/sh");
        // A limit on processes must be set in here: outside it would count those of the user's desktop, too.
        let start = format!("{limit}\nexec \"$0\" -c \"$1\"");
        push(a, &[&shell, &"-c", &start, &shell, &command]);
        args
    }
}

impl Sandbox {
    /// For a command that did not find a program which the user has: where it is, and the setting that shows it.
    pub fn hidden_tools(&self, output: &str) -> Option<String> {
        const MARK: &str = ": command not found";
        let missing = output.lines().filter_map(|l| {
            let name = l.trim_end().strip_suffix(MARK)?.rsplit([' ', ':']).next()?;
            (!name.is_empty() && !name.contains('/')).then_some(name)
        });
        let mut names: Vec<&str> = missing.take(20).collect();
        names.sort();
        names.dedup();
        let mut lines = vec![];
        for name in names {
            let places = self.path.iter().map(|dir| dir.join(name));
            let Some(found) = places.into_iter().find(|p| p.is_file()) else {
                continue;
            };
            let real = found.canonicalize().unwrap_or_else(|_| found.clone());
            let seen = |p: &Path| {
                let in_system = SYSTEM.iter().any(|s| p.starts_with(s));
                in_system || self.shown.iter().any(|s| p.starts_with(s))
            };
            if seen(&found) && seen(&real) {
                continue;
            }
            let bin = real.parent().unwrap_or(&real);
            let root = if bin.ends_with("bin") {
                bin.parent().unwrap_or(bin)
            } else {
                bin
            };
            lines.push(format!(
                "[{name} is installed as {}, which the sandbox does not show. The user can show it with this line in \
                 ~/.config/rewind/config.toml: expose = [\"{}\"]]",
                found.display(),
                root.display()
            ));
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    }
}

/// Where the links in a folder of programs lead to: the folder of the program that each belongs to, or only the file when
/// it lies somewhere that may hold anything.
fn behind_links(bin: &Path, home: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = vec![];
    for entry in fs::read_dir(bin).into_iter().flatten().flatten() {
        let mut at = entry.path();
        // From link to link, as each must be there.
        for _ in 0..8 {
            let Ok(target) = fs::read_link(&at) else {
                break;
            };
            let Some(dir) = at
                .parent()
                .and_then(|d| d.join(&target).parent()?.canonicalize().ok())
            else {
                break;
            };
            let Some(name) = target.file_name() else {
                break;
            };
            at = dir.join(name);
            if !at.is_file() {
                break;
            }
            let homes = HOMES_OF_TOOLS.iter().map(|h| home.join(h));
            let tool = dir.ends_with("bin").then(|| dir.parent()).flatten();
            let own = tool.filter(|t| {
                homes.into_iter().any(|h| t.starts_with(&h) && **t != h)
                    && !HOMES_OF_TOOLS.iter().any(|h| **t == home.join(h))
            });
            let show = own.map_or_else(|| at.clone(), Path::to_path_buf);
            if !out.iter().any(|o| show.starts_with(o)) {
                out.push(show);
            }
        }
    }
    out
}

/// The links on the way of `given`, which leads to `project`, and where they point to. With them the path works in the
/// sandbox as well.
fn links_to(given: &Path, project: &Path) -> Vec<(PathBuf, PathBuf)> {
    let mut out = vec![];
    if given.canonicalize().ok().as_deref() != Some(project) {
        return out;
    }
    let mut parts: Vec<_> = given.ancestors().collect();
    parts.pop();
    for part in parts.into_iter().rev() {
        let link = part.symlink_metadata().is_ok_and(|m| m.is_symlink());
        let place = part.parent().and_then(|p| p.canonicalize().ok());
        let (Some(place), Some(name)) = (place, part.file_name()) else {
            break;
        };
        let place = place.join(name);
        // Homes that lie elsewhere are taken care of, and what is in the project is there already.
        if link
            && place != Path::new("/home")
            && !place.starts_with(project)
            && let Ok(to) = part.canonicalize()
        {
            out.push((place, to));
        }
    }
    out
}

fn overlay(a: &mut Vec<OsString>, base: &Path, mount: &Mount, dest: &Path) {
    push(a, &[&"--overlay-src", &base]);
    for lower in &mount.lowers {
        push(a, &[&"--overlay-src", lower]);
    }
    push(a, &[&"--overlay", &mount.upper, &mount.work, &dest]);
}

/// Where Rewind keeps keys and logins, also if there are none yet, and where links lead that stand there.
fn own_keys(home: &Path, config: Option<&Path>) -> Vec<PathBuf> {
    let config = config.filter(|c| c.is_absolute());
    let dir = config.map_or_else(|| home.join(".config"), Path::to_path_buf);
    let dir = dir.canonicalize().unwrap_or(dir).join("rewind");
    let dir = dir.canonicalize().unwrap_or(dir);
    let files = ["keys.json", "accounts.json"].map(|name| dir.join(name));
    let real = files.iter().filter_map(|f| f.canonicalize().ok());
    real.chain(files.iter().cloned()).collect()
}

/// Commands see all of a project, and so does the model. So the keys and logins of Rewind must not lie in it.
pub fn refuse_own_keys(project: &Path, home: &Path, config: Option<&Path>) -> Result<()> {
    let all = own_keys(home, config);
    if let Some(key) = all.iter().find(|key| key.starts_with(project)) {
        bail!(
            "{} is where Rewind has its keys and logins ({}), and the agent could read all of it. Work in a folder below \
             it, or keep the keys somewhere else",
            project.display(),
            key.display()
        );
    }
    Ok(())
}

/// Showing something in a folder masks the secrets in it. What is a secret itself must not be asked for.
pub fn refuse_secret(path: &Path) -> Result<()> {
    ensure!(
        !LIVE.iter().any(|l| path.starts_with(l)) || path.starts_with("/run/media"),
        "it leads to running programs, not to files"
    );
    let inside = path.ancestors().find(|dir| {
        let agents = [".claude", ".codex", ".gemini", ".qoder"];
        let agent = agents.iter().any(|a| dir.ends_with(a));
        let next = path.strip_prefix(dir).ok().and_then(|p| p.iter().next());
        let harmless = agent && next.is_some_and(|n| HARMLESS.iter().any(|h| n == *h));
        !harmless && SECRETS.iter().any(|s| dir.ends_with(s))
    });
    let kind = path.symlink_metadata().map(|m| m.file_type());
    let itself = kind.is_ok_and(|k| is_secret(path, k));
    if let Some(place) = inside.or(itself.then_some(path)) {
        bail!(
            "{} is for keys or passwords, and every command of the agent could read them; take it out of the \
             \"expose\" setting",
            place.display()
        );
    }
    Ok(())
}

/// A mount cannot be placed on a link, and what it points to is hidden or masked by itself.
fn is_secret(path: &Path, kind: FileType) -> bool {
    if kind.is_symlink() {
        return false;
    }
    if SECRETS.iter().any(|s| path.ends_with(s)) {
        return true;
    }
    let Some(name) = path.file_name().map(|n| n.to_string_lossy()) else {
        return false;
    };
    // `.env.local` and such, but not the templates that show which settings there are.
    if let Some(rest) = name.strip_prefix(".env") {
        let template = ["example", "sample", "template", "dist"];
        return rest.is_empty()
            || rest.starts_with('.') && !template.iter().any(|t| rest.ends_with(t));
    }
    if !kind.is_file() {
        return false;
    }
    let ending = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let ssh = ["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519"];
    if ending == "pub" {
        return false;
    }
    name == "credentials"
        || ending == "env"
        || KEY_FILES.contains(&ending)
        || ssh.iter().any(|s| name.starts_with(s))
        || name.starts_with("id_") && !name.contains('.')
        || matches!(ending, "pem" | "key") && holds_private_key(path)
}

/// Toolchains ship lists of public certificates as .pem files, and need them.
fn holds_private_key(path: &Path) -> bool {
    let mut text = vec![];
    let read = File::open(path).and_then(|f| f.take(4 << 20).read_to_end(&mut text));
    read.is_err() || text.windows(11).any(|w| w == b"PRIVATE KEY")
}

/// The secrets in `path`, itself included, as far down as `depth`.
fn find_secrets(path: &Path, depth: Option<usize>) -> Vec<PathBuf> {
    let found = std::sync::Mutex::new(vec![]);
    let walk = WalkBuilder::new(path)
        .standard_filters(false)
        .follow_links(false)
        .max_depth(depth)
        .build_parallel();
    walk.run(|| {
        Box::new(|entry| {
            let Ok(entry) = entry else {
                return WalkState::Continue;
            };
            if entry
                .file_type()
                .is_some_and(|t| is_secret(entry.path(), t))
            {
                let mut found = found.lock().unwrap_or_else(|e| e.into_inner());
                found.push(entry.into_path());
                return WalkState::Skip;
            }
            WalkState::Continue
        })
    });
    let mut found = found.into_inner().unwrap_or_else(|e| e.into_inner());
    found.sort();
    found
}
