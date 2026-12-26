//! The real program brings what the agent committed, against a server on this machine and with a real repository.

use rw_llm::fake::{Fake, Options, replay};
use rw_llm::scripted::Turn;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

struct World {
    tmp: tempfile::TempDir,
    project: PathBuf,
    server: Fake,
    _runtime: tokio::runtime::Runtime,
}

impl World {
    fn new(turns: Vec<Turn>) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let model = std::sync::Arc::new(replay(turns));
        let server = runtime.block_on(Fake::start(model, Options::default()));
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir(&home).unwrap();
        let user = "[user]\nname = Ann\nemail = ann@b.c\n[init]\ndefaultBranch = main\n";
        fs::write(home.join(".gitconfig"), user).unwrap();
        let project = tmp.path().canonicalize().unwrap().join("shop");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("a.txt"), "one\n").unwrap();
        let w = Self {
            tmp,
            project,
            server: server.unwrap(),
            _runtime: runtime,
        };
        for args in ["init -q", "add .", "commit -qm first"] {
            w.git(args);
        }
        w
    }

    fn command(&self, program: impl AsRef<Path>) -> Command {
        let mut c = Command::new(program.as_ref());
        c.current_dir(&self.project)
            .stdin(Stdio::null())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", self.tmp.path().join("home"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("OPENAI_BASE_URL", self.server.url())
            .env("TMPDIR", self.tmp.path());
        c
    }

    fn git(&self, args: &str) -> String {
        let o = self.command("git").args(args.split(' ')).output().unwrap();
        assert!(o.status.success(), "{args} {o:?}");
        String::from_utf8(o.stdout).unwrap().trim_end().into()
    }

    /// What it prints, and its log.
    fn run(&self, more: &[&str]) -> (String, String) {
        let mut c = self.command(env!("CARGO_BIN_EXE_rewind"));
        c.args(["run", "commit this", "--model", "local/scripted"]);
        let o = c.args(more).output().unwrap();
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        let (out, log) = (text(&o.stdout), text(&o.stderr));
        assert_eq!(o.status.code(), Some(0), "{log}");
        (out, log)
    }
}

fn bash(line: &str) -> Turn {
    Turn::default().call("bash", json!({ "command": line }))
}

#[test]
fn a_run_with_apply_brings_the_commits() {
    // The server begins again with each session.
    let world = |line: &str| World::new(vec![bash(line), Turn::say("Committed.")]);
    let w = world("echo two >> a.txt; git commit -qam 'Add two'; git tag v1");
    let (_, log) = w.run(&["--apply"]);
    assert_eq!(
        w.git("log --format=%s,%an"),
        "Add two,Ann\nfirst,Ann",
        "{log}"
    );
    assert_eq!(
        (w.git("status --porcelain"), w.git("tag")),
        ("".into(), "".into())
    );
    for line in [
        "1 commit for main:",
        " Add two  (1 file)",
        "brought 1 commit to main",
        "not brought: tag v1; to take it open it with: rewind --session ",
        "applied 1 file to your folder",
    ] {
        assert!(log.contains(line), "{line:?} is not in {log}");
    }
    assert!(!log.contains("git's own data"), "{log}");

    // A branch of its own is only named.
    let w = world("echo two >> a.txt; git switch -qc feature; git commit -qam 'Add two'");
    let (_, log) = w.run(&["--apply"]);
    assert!(
        log.contains("new branch feature with 1 commit:")
            && log.contains("not brought: branch feature"),
        "{log}"
    );
    assert_eq!(w.git("branch"), "* main");
    assert_eq!(w.git("status --porcelain"), " M a.txt");

    // Without the flag nothing comes, and a program can read what there is.
    let w = world("echo three > b.txt; git add .; git commit -qm 'Add three'");
    let (out, _) = w.run(&["--json"]);
    assert_eq!(w.git("log --format=%s"), "first");
    let last: Value = serde_json::from_str(out.lines().last().unwrap()).unwrap();
    assert_eq!(
        last["commits"]["commits"][0]["message"], "Add three",
        "{last}"
    );
    assert!(last["brought"].is_null() && last["applied"].is_null());
}
