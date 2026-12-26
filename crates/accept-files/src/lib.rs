//! Blind acceptance suite for the `rw_core::Files` contract, run against `rw_layers::Layers`.
//! This library is the shared harness; the tests are in `tests/`.
//!
//! Environment: `RW_ACCEPT_TMP` picks where the labs live (to try another filesystem), `RW_ACCEPT_SEED` and
//! `RW_ACCEPT_LAYERS` steer the random tests, `RW_ACCEPT_AVOID` keeps it clear of a known bug.

use rw_core::{CancellationToken, Exec, ExecResult, Files, LayerId, Stream};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
    path::{Path, PathBuf},
    sync::{
        LazyLock,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};
use tokio::sync::mpsc;

pub const SECRET: &str = "FAKE-PLANTED-SECRET-7f3a";

/// The home folder of whoever runs the tests. Only ever checked for visibility, never read.
pub static REAL_HOME: LazyLock<Option<PathBuf>> =
    LazyLock::new(|| std::env::var_os("HOME").map(Into::into));

/// Every lab in one test binary shares this fake home, because HOME belongs to the process.
static FAKE_HOME: LazyLock<PathBuf> = LazyLock::new(|| {
    LazyLock::force(&REAL_HOME);
    let home = scratch().keep();
    for f in [
        ".ssh/id_ed25519",
        ".config/rewind/key",
        ".config/gh/hosts.yml",
        ".aws/credentials",
        ".netrc",
        ".bash_history",
        "Documents/diary.txt",
        "run/token",
    ] {
        put(&home.join(f), SECRET.as_bytes());
    }
    // SAFETY: every test reaches this through `Lab::new` before it starts threads that read the environment.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("XDG_RUNTIME_DIR", home.join("run"));
        for k in [
            "ANTHROPIC_API_KEY",
            "OPENAI_API_KEY",
            "OPENROUTER_API_KEY",
            "GITHUB_TOKEN",
            "AWS_SECRET_ACCESS_KEY",
            "DATABASE_URL",
            "SOME_COMPANY_PASSPHRASE",
        ] {
            std::env::set_var(k, SECRET);
        }
        atexit(remove_home);
    }
    home
});

unsafe extern "C" {
    fn atexit(f: extern "C" fn()) -> i32;
}

/// Statics are never dropped, so the fake home needs this to go away.
extern "C" fn remove_home() {
    let _ = fs::remove_dir_all(&*FAKE_HOME);
}

fn scratch() -> tempfile::TempDir {
    let mut b = tempfile::Builder::new();
    b.prefix("rw-accept-");
    match std::env::var_os("RW_ACCEPT_TMP") {
        Some(d) => b.tempdir_in(d),
        None => b.tempdir(),
    }
    .expect("temporary folder")
}

pub struct Lab {
    pub files: Option<rw_layers::Layers>,
    /// The parent of `project`. Anything in it outside `project` is out of bounds for the agent.
    pub outside: PathBuf,
    pub project: PathBuf,
    pub data: PathBuf,
    pub home: PathBuf,
    next: AtomicU32,
    opts: rw_layers::Options,
    root: tempfile::TempDir,
}

pub fn open(project: &Path, data: &Path) -> anyhow::Result<rw_layers::Layers> {
    rw_layers::Layers::open(project, data, rw_layers::Options::default())
}

impl Lab {
    /// `seed` lists the files of the project: (path, content).
    pub fn new(seed: &[(&str, &str)]) -> Self {
        Self::named("proj", seed)
    }
    pub fn named(name: &str, seed: &[(&str, &str)]) -> Self {
        Self::with(name, seed, rw_layers::Options::default())
    }
    /// For tests with hundreds of commands. Without a memory limit systemd has no scope to make for each of them,
    /// which takes longer than most of the commands. Other tests cover it.
    pub fn quick(seed: &[(&str, &str)]) -> Self {
        let mut opts = rw_layers::Options::default();
        opts.limits.memory = 0;
        Self::with("proj", seed, opts)
    }
    fn with(name: &str, seed: &[(&str, &str)], opts: rw_layers::Options) -> Self {
        let home = FAKE_HOME.clone();
        let root = scratch();
        let project = root.path().join(name);
        let data = root.path().join("data");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(&data).unwrap();
        put(&root.path().join("neighbour.txt"), SECRET.as_bytes());
        for (p, d) in seed {
            put(&project.join(p), d.as_bytes());
        }
        let files = rw_layers::Layers::open(&project, &data, opts.clone()).expect("Layers::open");
        Lab {
            files: Some(files),
            outside: root.path().into(),
            project,
            data,
            home,
            next: AtomicU32::new(1),
            opts,
            root,
        }
    }
    pub fn f(&self) -> &rw_layers::Layers {
        self.files.as_ref().unwrap()
    }
    pub fn id(&self) -> LayerId {
        self.next.fetch_add(1, Ordering::SeqCst)
    }
    /// As after a restart of the program.
    pub fn reopen(&mut self) {
        self.files = None;
        let files = rw_layers::Layers::open(&self.project, &self.data, self.opts.clone());
        self.files = Some(files.expect("Layers::open again"));
    }
    pub async fn begin(&self, parents: &[LayerId]) -> LayerId {
        let id = self.id();
        self.f().begin(id, parents).await.expect("begin");
        id
    }
    pub async fn exec(&self, layer: LayerId, cmd: &str) -> anyhow::Result<ExecResult> {
        Ok(self.exec_opts(layer, cmd, 60, false).await?.0)
    }
    /// Also returns what arrived on the channel. Panics if the call hangs far beyond its own timeout.
    pub async fn exec_opts(
        &self,
        layer: LayerId,
        cmd: &str,
        timeout_secs: u64,
        network: bool,
    ) -> anyhow::Result<(ExecResult, Vec<(Stream, String)>)> {
        let (tx, mut rx) = mpsc::channel(64);
        let drain = tokio::spawn(async move {
            let mut all = vec![];
            while let Some(x) = rx.recv().await {
                all.push(x);
            }
            all
        });
        let cmd_ = Exec {
            command: cmd.into(),
            timeout_secs,
            network,
        };
        let run = self.f().exec(layer, cmd_, tx, CancellationToken::new());
        let r = tokio::time::timeout(Duration::from_secs(timeout_secs + 20), run)
            .await
            .unwrap_or_else(|_| panic!("exec hung: {cmd}"))?;
        Ok((r, drain.await?))
    }
    /// The command must succeed.
    pub async fn sh(&self, layer: LayerId, cmd: &str) -> String {
        let r = self.exec(layer, cmd).await.expect("exec");
        assert_eq!(r.code, Some(0), "command failed: {cmd}\n{}", r.output);
        r.output
    }
    /// A committed layer holding the effect of one command.
    pub async fn step(&self, parents: &[LayerId], cmd: &str) -> LayerId {
        let l = self.begin(parents).await;
        self.sh(l, cmd).await;
        self.f().commit(l).await.expect("commit");
        l
    }
    pub async fn text(&self, layer: LayerId, path: &str) -> Option<String> {
        let d = self.f().read(layer, path).await.expect("read")?;
        Some(String::from_utf8_lossy(&d).into_owned())
    }
    pub fn real(&self, path: &str) -> Option<String> {
        fs::read(self.project.join(path))
            .ok()
            .map(|d| String::from_utf8_lossy(&d).into_owned())
    }
    /// Everything seen from a new layer on top of `chain`, gathered by a command inside the sandbox.
    pub async fn view(&self, chain: &[LayerId]) -> Tree {
        let l = self.begin(chain).await;
        self.sh(l, SNAP).await;
        let raw = self
            .f()
            .read(l, ".rw-snap")
            .await
            .unwrap()
            .expect("snapshot");
        self.f().abandon(l).await.expect("abandon");
        parse_snap(&raw)
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        self.files = None;
        unlock(self.root.path());
    }
}

/// Lets the temporary folder be removed even after tests that took permissions away.
fn unlock(dir: &Path) {
    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            unlock(&e.path());
        }
    }
}

pub fn put(path: &Path, data: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

// ---------------------------------------------------------------- trees

#[derive(Clone, PartialEq, Eq)]
pub enum Node {
    File { data: Vec<u8>, mode: u32 },
    Dir { mode: u32 },
    Link { target: String },
    Other(String),
}

impl std::fmt::Debug for Node {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Node::File { data, mode } => {
                let s = String::from_utf8_lossy(&data[..data.len().min(120)]);
                write!(f, "file {mode:o} {}B {s:?}", data.len())
            }
            Node::Dir { mode } => write!(f, "dir {mode:o}"),
            Node::Link { target } => write!(f, "link {target:?}"),
            Node::Other(s) => write!(f, "other {s}"),
        }
    }
}

pub type Tree = BTreeMap<String, Node>;

const SNAP: &str = r#"python3 - <<'PY'
import os, stat
out = []
def walk(d):
    for e in sorted(os.listdir(d)):
        p = os.path.join(d, e)
        if p == b'./.rw-snap': continue
        s = os.lstat(p); m = '%o' % stat.S_IMODE(s.st_mode)
        if stat.S_ISLNK(s.st_mode): k, v = 'l', os.readlink(p)
        elif stat.S_ISDIR(s.st_mode): k, v = 'd', b''
        elif stat.S_ISREG(s.st_mode): k, v = 'f', open(p, 'rb').read()
        else: k, v = 'o', oct(s.st_mode).encode()
        out.append(' '.join([p[2:].hex(), k, m, v.hex()]))
        if k == 'd': walk(p)
walk(b'.')
open('.rw-snap', 'w').write('\n'.join(out))
PY"#;

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap())
        .collect()
}

fn parse_snap(raw: &[u8]) -> Tree {
    let s = |x: &str| String::from_utf8_lossy(&unhex(x)).into_owned();
    std::str::from_utf8(raw)
        .unwrap()
        .lines()
        .map(|l| {
            let p: Vec<&str> = l.split(' ').collect();
            let mode = u32::from_str_radix(p[2], 8).unwrap();
            let node = match p[1] {
                "f" => Node::File {
                    data: unhex(p[3]),
                    mode,
                },
                "d" => Node::Dir { mode },
                "l" => Node::Link { target: s(p[3]) },
                _ => Node::Other(s(p[3])),
            };
            (s(p[0]), node)
        })
        .collect()
}

/// The real files on disk, links not followed.
pub fn disk(root: &Path) -> Tree {
    fn walk(root: &Path, dir: &Path, out: &mut Tree) {
        for e in fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            let m = fs::symlink_metadata(&p).unwrap();
            let mode = m.permissions().mode() & 0o7777;
            let name =
                String::from_utf8_lossy(p.strip_prefix(root).unwrap().as_os_str().as_bytes())
                    .into_owned();
            let node = if m.is_symlink() {
                Node::Link {
                    target: fs::read_link(&p).unwrap().to_string_lossy().into(),
                }
            } else if m.is_dir() {
                walk(root, &p, out);
                Node::Dir { mode }
            } else if m.is_file() {
                match fs::read(&p) {
                    Ok(data) => Node::File { data, mode },
                    Err(e) => Node::Other(format!("unreadable {mode:o} {}", e.kind())),
                }
            } else {
                Node::Other(format!("{:o}", m.permissions().mode()))
            };
            out.insert(name, node);
        }
    }
    let mut out = Tree::new();
    walk(root, root, &mut out);
    out
}

pub fn tree_diff(want: &Tree, got: &Tree) -> Vec<String> {
    let mut out = vec![];
    for (p, w) in want {
        match got.get(p) {
            None => out.push(format!("{p:?}: missing, want {w:?}")),
            Some(g) if g != w => out.push(format!("{p:?}: want {w:?}\n      got {g:?}")),
            _ => {}
        }
    }
    for (p, g) in got {
        if !want.contains_key(p) {
            out.push(format!("{p:?}: should not exist, got {g:?}"));
        }
    }
    out
}

#[track_caller]
pub fn assert_tree(want: &Tree, got: &Tree, what: &str) {
    let d = tree_diff(want, got);
    assert!(d.is_empty(), "{what}:\n  {}", d.join("\n  "));
}

/// Host processes whose command line holds `token`.
pub fn alive(token: &str) -> Vec<u32> {
    let me = std::process::id();
    fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse().ok())
        .filter(|p| *p != me)
        .filter(|p| {
            fs::read(format!("/proc/{p}/cmdline"))
                .is_ok_and(|c| String::from_utf8_lossy(&c).contains(token))
        })
        .collect()
}

/// Waits up to `secs` for them to go away and returns those that stayed.
pub async fn gone(token: &str, secs: u64) -> Vec<u32> {
    for _ in 0..secs * 10 {
        if alive(token).is_empty() {
            return vec![];
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    alive(token)
}

/// Whether any file below `dir` holds `token`.
pub fn holds(dir: &Path, token: &str) -> bool {
    fs::read_dir(dir).into_iter().flatten().flatten().any(|e| {
        let p = e.path();
        match e.file_type() {
            Ok(t) if t.is_dir() => holds(&p, token),
            Ok(t) if t.is_file() => {
                fs::read(&p).is_ok_and(|d| d.windows(token.len()).any(|w| w == token.as_bytes()))
            }
            _ => false,
        }
    })
}

// ---------------------------------------------------------------- randomness

/// SplitMix64: enough for tests, and the same on every machine.
pub struct Rng(pub u64);

/// `RW_ACCEPT_SEED` as a number, to give the tests with many small rounds other rounds.
pub fn shift() -> u64 {
    std::env::var("RW_ACCEPT_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

impl Rng {
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    pub fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
    pub fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[self.below(from.len())]
    }
}

/// Quotes for sh.
pub fn q(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}
