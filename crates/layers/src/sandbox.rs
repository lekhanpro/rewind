//! What a command can see: the system read-only, an empty home with only toolchains in it, and the project.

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

/// Caches that builds write to. The user's own copy of a download cache is the read-only base; for `.cache` it is
/// empty. What commands add lies in layers like the project's files, one per step. So a lane of a race cannot spoil
/// the cache of another, and going back takes the caches along.
const CACHES: &[&str] = &[".cache", ".cargo/registry", ".cargo/git", "go/pkg/mod"];

/// Ends of paths that are masked wherever a shown folder holds them.
const SECRETS: &[&str] = &[
    ".aws",
    ".azure",
    ".claude",
    ".claude.json",
    ".codex",
    ".docker",
    ".git-credentials",
    ".gnupg",
    ".kube",
    ".netrc",
    ".npmrc",
    ".password-store",
    ".pgpass",
    ".pypirc",
    ".ssh",
    ".vault-token",
    "credentials.json",
    "credentials.toml",
    ".config/gcloud",
    ".config/gh",
    ".local/share/keyrings",
];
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
    /// Everything up to the project mount, which differs per layer.
    base: Vec<OsString>,
    /// Hidden files and folders, true for folders.
    masks: Vec<(PathBuf, bool)>,
    blank: PathBuf,
    /// The session data, when it lies in a folder that is shown.
    data: Option<PathBuf>,
    project: PathBuf,
    pub caches: Vec<Cache>,
}

pub struct Cache {
    /// Names its folder in a layer.
    pub name: String,
    host: PathBuf,
    dest: PathBuf,
}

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
            ("PAGER", "cat".into()),
            ("GIT_PAGER", "cat".into()),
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
        // They live in memory. A full disk is an error a build can report; running out of memory kills it.
        let size = memory / 2;
        for dir in ["/tmp", "/var/tmp"] {
            if size > 0 {
                push(a, &[&"--size", &size.to_string()]);
            }
            push(a, &[&"--perms", &"1777", &"--tmpfs", &dir]);
        }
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
        let blank = data.join("cache/blank");
        fs::write(&blank, "")?;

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
        let tools = shown.len();
        for path in expose {
            let path = path
                .canonicalize()
                .with_context(|| format!("cannot expose {}", path.display()))?;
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

        let mut caches = vec![];
        for rel in CACHES {
            let dest = place(rel);
            let host = if dest.is_dir() { &dest } else { &empty };
            // The rest of the user's own ~/.cache may hold anything, so it is not shown.
            let host = if *rel == ".cache" { &empty } else { host };
            caches.push(Cache {
                name: rel.trim_start_matches('.').replace('/', "-"),
                host: host.clone(),
                dest,
            });
        }
        Ok(Sandbox {
            base: args,
            masks,
            blank,
            data,
            project: project.into(),
            caches,
        })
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
        let mut args = self.base.clone();
        let a = &mut args;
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
        for (cache, mount) in self.caches.iter().zip(caches) {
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

fn overlay(a: &mut Vec<OsString>, base: &Path, mount: &Mount, dest: &Path) {
    push(a, &[&"--overlay-src", &base]);
    for lower in &mount.lowers {
        push(a, &[&"--overlay-src", lower]);
    }
    push(a, &[&"--overlay", &mount.upper, &mount.work, &dest]);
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
