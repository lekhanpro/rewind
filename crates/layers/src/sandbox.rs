//! What a command can see: the system read-only, an empty home with only toolchains in it, and the project.

use crate::fsx::chmod;
use anyhow::{Context, Result, bail, ensure};
use std::{
    ffi::{OsStr, OsString},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::{Mutex, OwnedMutexGuard};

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

/// Download caches builds write to. The user's own copy is the read-only base, and what a command with network
/// access adds is kept for the session.
const CACHES: &[&str] = &[".cargo/registry", ".cargo/git", "go/pkg/mod"];

/// Ends of paths that are masked wherever a shown folder holds them.
const SECRETS: &[&str] = &[
    ".aws",
    ".azure",
    ".claude",
    ".claude.json",
    ".codex",
    ".docker",
    ".env",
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
    "credentials",
    "credentials.json",
    "credentials.toml",
    ".config/gcloud",
    ".config/gh",
    "id_ecdsa",
    "id_ed25519",
    "id_rsa",
    ".local/share/keyrings",
];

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
    project: PathBuf,
    caches: Vec<Cache>,
    /// Held by the one command that may add to the download caches.
    fetching: Arc<Mutex<()>>,
}

struct Cache {
    host: PathBuf,
    upper: PathBuf,
    work: PathBuf,
    dest: PathBuf,
}

pub struct Mount<'a> {
    /// Lowest first, without the project.
    pub lowers: &'a [PathBuf],
    pub upper: &'a Path,
    pub work: &'a Path,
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
        for dir in ["/tmp", "/var/tmp"] {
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
        shown.dedup();
        for path in &shown {
            push(a, &[&"--ro-bind", path, path]);
            let mut secrets = vec![];
            find_secrets(path, 3, &mut secrets);
            for secret in secrets {
                if secret.is_dir() {
                    push(a, &[&"--tmpfs", &secret]);
                } else {
                    push(a, &[&"--ro-bind", &blank, &secret]);
                }
            }
            if data.starts_with(path) {
                push(a, &[&"--tmpfs", &data]);
            }
        }

        let cache = data.join("cache/home");
        fs::create_dir_all(&cache)?;
        push(a, &[&"--bind", &cache, &home.join(".cache")]);

        let mut caches = vec![];
        for rel in CACHES {
            let dest = place(rel);
            let own = data.join("cache").join(rel.replace('/', "-"));
            let host = if dest.is_dir() { &dest } else { &empty };
            let cache = Cache {
                host: host.clone(),
                upper: own.join("upper"),
                work: own.join("work"),
                dest,
            };
            fs::create_dir_all(&cache.upper)?;
            fs::create_dir_all(&cache.work)?;
            caches.push(cache);
        }
        Ok(Sandbox {
            base: args,
            project: project.into(),
            caches,
            fetching: Arc::default(),
        })
    }

    pub fn unlock_caches(&self) {
        for c in &self.caches {
            let _ = chmod(&c.work.join("work"), 0o700);
        }
    }

    /// Arguments for bwrap. Keep the guard until the command is gone.
    pub fn args(
        &self,
        mount: Mount,
        network: bool,
        command: &str,
    ) -> (Vec<OsString>, Option<OwnedMutexGuard<()>>) {
        let mut args = self.base.clone();
        let a = &mut args;
        let guard = network
            .then(|| self.fetching.clone().try_lock_owned().ok())
            .flatten();
        for c in &self.caches {
            push(a, &[&"--overlay-src", &c.host]);
            if guard.is_some() {
                push(a, &[&"--overlay", &c.upper, &c.work, &c.dest]);
            } else {
                push(a, &[&"--overlay-src", &c.upper, &"--tmp-overlay", &c.dest]);
            }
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
        push(a, &[&"--overlay-src", &self.project]);
        for lower in mount.lowers {
            push(a, &[&"--overlay-src", lower]);
        }
        push(a, &[&"--overlay", &mount.upper, &mount.work, &self.project]);
        push(a, &[&"--chdir", &self.project, &"--"]);
        let shell = ["/usr/bin/bash", "/bin/bash"]
            .into_iter()
            .find(|s| Path::new(s).exists())
            .unwrap_or("/bin/sh");
        push(a, &[&shell, &"-c", &command]);
        (args, guard)
    }
}

fn find_secrets(path: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    if SECRETS.iter().any(|s| path.ends_with(s)) {
        // A mount cannot be placed on a link, and what it points to is hidden or masked by itself.
        if !path.is_symlink() {
            out.push(path.into());
        }
        return;
    }
    if depth == 0 || path.is_symlink() || !path.is_dir() {
        return;
    }
    for entry in path.read_dir().into_iter().flatten().flatten() {
        find_secrets(&entry.path(), depth - 1, out);
    }
}
