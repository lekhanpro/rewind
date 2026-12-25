use super::*;
use rw_core::ChangeKind::{self, *};
use std::{
    os::unix::fs::{PermissionsExt, symlink},
    time::Instant,
};
use tempfile::TempDir;

struct Bench {
    temp: TempDir,
    layers: Layers,
}

fn reopen(temp: &TempDir) -> Layers {
    let at = |s: &str| temp.path().join(s);
    let opts = Options {
        expose: vec![at("home/shown")],
    };
    Layers::open_as(
        &at("home/my project"),
        &at("data"),
        opts,
        &at("home"),
        vars(),
    )
    .unwrap()
}

/// Cargo points these at the real home when it runs the tests.
fn vars() -> Vec<(OsString, OsString)> {
    let mut vars: Vec<_> = env::vars_os()
        .filter(|(k, _)| k != "CARGO_HOME" && k != "RUSTUP_HOME")
        .collect();
    vars.push(("SOME_API_KEY".into(), "TOPSECRET".into()));
    vars
}

fn bench() -> Bench {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let project = home.join("my project");
    for dir in ["src/deep", "docs"] {
        fs::create_dir_all(project.join(dir)).unwrap();
    }
    for dir in ["shown/.aws", ".ssh", ".cargo"] {
        fs::create_dir_all(home.join(dir)).unwrap();
    }
    for (path, text) in [
        ("my project/a.txt", "one\ntwo\nthree\n"),
        ("my project/src/main.rs", "fn main() {}\n"),
        ("my project/src/deep/x", "x\n"),
        ("my project/docs/guide.md", "guide\n"),
        ("shown/open.txt", "hello"),
        ("shown/.env", "TOPSECRET"),
        ("shown/.aws/credentials", "TOPSECRET"),
        (".ssh/id_rsa", "TOPSECRET"),
        (".cargo/credentials.toml", "TOPSECRET"),
        (".netrc", "TOPSECRET"),
    ] {
        fs::write(home.join(path), text).unwrap();
    }
    let layers = reopen(&temp);
    Bench { temp, layers }
}

impl Drop for Bench {
    fn drop(&mut self) {
        // Some tests lock folders, which TempDir cannot remove.
        let _ = fsx::remove(&self.temp.path().join("data"));
    }
}

impl Bench {
    fn real(&self, path: &str) -> PathBuf {
        self.temp.path().join("home/my project").join(path)
    }
    fn real_text(&self, path: &str) -> Option<String> {
        fs::read_to_string(self.real(path)).ok()
    }
    async fn text(&self, layer: LayerId, path: &str) -> Option<String> {
        let data = self.layers.read(layer, path).await.unwrap()?;
        Some(String::from_utf8(data).unwrap())
    }
    async fn exec(
        &self,
        layer: LayerId,
        command: &str,
        timeout_secs: u64,
        network: bool,
    ) -> ExecResult {
        let (tx, mut rx) = mpsc::channel(64);
        tokio::spawn(async move { while rx.recv().await.is_some() {} });
        let cmd = Exec {
            command: command.into(),
            timeout_secs,
            network,
        };
        self.layers
            .exec(layer, cmd, tx, CancellationToken::new())
            .await
            .unwrap()
    }
    async fn sh(&self, layer: LayerId, command: &str) -> String {
        let r = self.exec(layer, command, 60, false).await;
        assert_eq!(r.code, Some(0), "{command}: {}", r.output);
        r.output
    }
    /// A whole layer made by one command.
    async fn step(&self, id: LayerId, parents: &[LayerId], command: &str) -> Vec<Change> {
        self.layers.begin(id, parents).await.unwrap();
        self.sh(id, command).await;
        self.layers.commit(id).await.unwrap()
    }
    /// Everything in the real project: path, mode and content.
    fn snapshot(&self) -> Vec<String> {
        fn go(dir: &Path, out: &mut Vec<String>) {
            for e in fs::read_dir(dir).unwrap() {
                let p = e.unwrap().path();
                let m = p.symlink_metadata().unwrap();
                let what = if m.is_symlink() {
                    format!("{:?}", p.read_link().unwrap())
                } else if m.is_dir() {
                    go(&p, out);
                    "dir".into()
                } else {
                    fs::read_to_string(&p).unwrap()
                };
                out.push(format!("{} {:o} {what}", p.display(), m.mode()));
            }
        }
        let mut out = vec![];
        go(&self.real(""), &mut out);
        out.sort();
        out
    }
}

fn brief(changes: &[Change]) -> Vec<(&str, ChangeKind, u32, u32)> {
    changes
        .iter()
        .map(|c| (c.path.to_str().unwrap(), c.kind, c.added, c.removed))
        .collect()
}

#[tokio::test]
async fn shell_changes_are_captured_and_the_project_is_untouched() {
    let b = bench();
    let before = b.snapshot();
    b.layers.begin(1, &[]).await.unwrap();
    b.sh(1, "sed -i s/two/2/ a.txt; echo hi > 'new ü file'; rm docs/guide.md; touch src/main.rs; mv src/deep src/moved").await;
    assert_eq!(
        b.text(1, "new ü file").await.as_deref(),
        Some("hi\n"),
        "readable while open"
    );
    let changes = b.layers.commit(1).await.unwrap();
    assert_eq!(
        brief(&changes),
        [
            ("a.txt", Modified, 1, 1),
            ("docs/guide.md", Deleted, 0, 1),
            ("new ü file", Added, 1, 0),
            ("src/deep/x", Deleted, 0, 1),
            ("src/moved/x", Added, 1, 0),
        ]
    );
    assert!(changes.iter().all(|c| c.by_shell));
    assert_eq!(b.text(1, "docs/guide.md").await, None);
    assert_eq!(b.text(1, "src/deep/x").await, None);
    let inside = b.real("a.txt");
    assert!(
        b.text(1, inside.to_str().unwrap())
            .await
            .unwrap()
            .contains('2')
    );
    assert_eq!(b.snapshot(), before);
    let diff = b.layers.diff(1, false).await.unwrap();
    assert!(diff.contains(
        "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@\n one\n-two\n+2\n"
    ));
    assert!(
        diff.contains("deleted file mode 100644\n--- a/docs/guide.md\n+++ /dev/null\n"),
        "{diff}"
    );
}

#[tokio::test]
async fn writes_and_who_made_them() {
    let b = bench();
    b.step(1, &[], "rm -r src; rm docs/guide.md").await;
    b.layers.begin(2, &[1]).await.unwrap();
    b.layers.write(2, "src/new/mod.rs", b"mod\n").await.unwrap();
    b.layers.write(2, "docs/guide.md", b"v2\n").await.unwrap();
    b.layers.write(2, "a.txt", b"mine\n").await.unwrap();
    b.sh(2, "test \"$(ls src)\" = new && echo more >> a.txt")
        .await;
    let changes = b.layers.commit(2).await.unwrap();
    let by: Vec<_> = changes
        .iter()
        .map(|c| (c.path.to_str().unwrap(), c.by_shell))
        .collect();
    assert_eq!(
        by,
        [
            ("a.txt", true),
            ("docs/guide.md", false),
            ("src/new/mod.rs", false)
        ]
    );
    // Written over a deleted folder, in the same layer and in a later one: the old files must not come back.
    b.layers.begin(3, &[]).await.unwrap();
    b.sh(3, "rm -r src").await;
    b.layers.write(3, "src/only", b"").await.unwrap();
    assert_eq!(b.sh(3, "ls src").await, "only\n");
    assert_eq!(b.text(3, "src/main.rs").await, None);
    b.layers.commit(3).await.unwrap();
    let whole = b.layers.diff(2, true).await.unwrap();
    assert!(
        whole.contains("--- a/src/main.rs\n+++ /dev/null"),
        "{whole}"
    );
    assert!(whole.contains("--- a/src/deep/x\n+++ /dev/null"));
}

#[tokio::test]
async fn paths_that_escape_are_refused() {
    let b = bench();
    b.layers.begin(1, &[]).await.unwrap();
    b.sh(
        1,
        "ln -s /etc out; ln -s ../../.. up; ln -s src in; ln -s loop loop; mkfifo pipe",
    )
    .await;
    for bad in [
        "../x",
        "src/../../x",
        "/etc/passwd",
        "out/passwd",
        "up/x",
        "loop",
    ] {
        assert!(b.layers.read(1, bad).await.is_err(), "read {bad}");
        assert!(b.layers.write(1, bad, b"").await.is_err(), "write {bad}");
    }
    assert!(b.layers.read(1, "pipe").await.is_err());
    assert!(b.layers.write(1, "a.txt/x", b"").await.is_err());
    assert!(b.text(1, "in/main.rs").await.is_some());
    b.layers.write(1, "in/main.rs", b"via link").await.unwrap();
    assert_eq!(b.sh(1, "cat src/main.rs").await, "via link");
    b.layers.commit(1).await.unwrap();
    let plan = b.layers.plan_apply(1).await.unwrap();
    let skipped: Vec<_> = plan.skipped.iter().map(|s| s.0.to_str().unwrap()).collect();
    assert_eq!(skipped, ["loop", "out", "pipe", "up"]);
    b.layers.apply(1).await.unwrap();
    assert!(!b.real("out").is_symlink() && b.real("in").is_symlink());
}

#[tokio::test]
async fn recreated_folder_chmod_and_links() {
    let b = bench();
    let changes = b
        .step(1, &[], "rm -r src && mkdir -p src/deep && echo n > src/deep/n; chmod +x a.txt; ln -s a.txt link; printf '\\0\\1' > bin")
        .await;
    assert_eq!(
        brief(&changes),
        [
            ("a.txt", Modified, 0, 0),
            ("bin", Added, 0, 0),
            ("link", Added, 1, 0),
            ("src/deep/n", Added, 1, 0),
            ("src/deep/x", Deleted, 0, 1),
            ("src/main.rs", Deleted, 0, 1),
        ]
    );
    let diff = b.layers.diff(1, true).await.unwrap();
    assert!(diff.contains("old mode 100644\nnew mode 100755\n"));
    assert!(diff.contains("new file mode 100644\nBinary file changed\n"));
    assert!(diff.contains("new file mode 120000\n"));
    // A touched but equal file and a new layer on top list nothing.
    assert_eq!(b.step(2, &[1], "touch a.txt; cat src/deep/n").await, []);
}

#[tokio::test]
async fn forks_and_rewinds_do_not_see_each_other() {
    let b = bench();
    b.step(1, &[], "echo base > f").await;
    b.step(2, &[1], "echo left >> f; echo l > l").await;
    b.step(3, &[1], "echo right >> f; rm a.txt").await;
    assert_eq!(b.text(2, "f").await.unwrap(), "base\nleft\n");
    assert_eq!(b.text(3, "f").await.unwrap(), "base\nright\n");
    assert_eq!(b.text(3, "l").await, None);
    assert_eq!(b.step(4, &[1], "cat f; test ! -e l").await, []);
    assert!(b.layers.begin(4, &[]).await.is_err(), "an id is used once");
    // A resumed session.
    let mut b = b;
    lock(&b.layers.inner.metas).clear();
    b.layers = reopen(&b.temp);
    assert_eq!(b.layers.next_layer().unwrap(), 5);
    assert_eq!(b.text(2, "f").await.unwrap(), "base\nleft\n");
    b.step(5, &[1, 2], "grep left f").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_layers_race() {
    let b = bench();
    b.layers.begin(1, &[]).await.unwrap();
    b.layers.begin(2, &[]).await.unwrap();
    let start = Instant::now();
    let work = "for i in $(seq 50); do echo $i > f$i; done; sleep 1; ls | wc -l";
    tokio::join!(b.sh(1, work), b.sh(2, work));
    assert!(start.elapsed() < Duration::from_millis(1900), "in parallel");
    let (x, y) = tokio::join!(b.layers.commit(1), b.layers.commit(2));
    assert_eq!((x.unwrap().len(), y.unwrap().len()), (50, 50));
}

#[tokio::test]
async fn long_chains_are_folded() {
    let b = bench();
    let mut chain = vec![];
    for i in 1..=130u32 {
        let extra = match i {
            20 => "rm -r src; ",
            40 => "mkdir src; echo again > src/a; ",
            60 => "rm -r src docs; mkdir docs; echo d > docs/d; ",
            _ => "",
        };
        let command = format!("{extra}echo {i} > f{}; echo {i} >> log", i % 7);
        b.step(i, &chain, &command).await;
        chain.push(i);
    }
    assert!(b.layers.inner.meta(130).unwrap().stack.len() <= 48);
    b.layers.begin(131, &chain).await.unwrap();
    assert_eq!(b.sh(131, "wc -l < log; ls docs").await, "130\nd\n");
    assert_eq!(b.sh(131, "cat f1; test ! -e src").await, "127\n");
    assert_eq!(b.text(130, "docs/guide.md").await, None);
    assert_eq!(b.text(130, "docs/d").await.unwrap(), "d\n");
    b.layers.commit(131).await.unwrap();
    b.layers.apply(131).await.unwrap();
    assert!(!b.real("src").exists() && !b.real("docs/guide.md").exists());
    assert_eq!(b.real_text("log").unwrap().lines().count(), 130);
    // The first layers are as they were, although later ones share their files.
    assert_eq!(b.text(2, "log").await.unwrap(), "1\n2\n");
}

#[tokio::test]
async fn timeout_cancel_and_background_children() {
    let b = bench();
    b.layers.begin(1, &[]).await.unwrap();
    let start = Instant::now();
    let r = b
        .exec(
            1,
            "echo started; trap '' TERM; (while :; do echo x >> ticks; sleep 0.05; done) & sleep 60",
            1,
            false,
        )
        .await;
    assert_eq!((r.code, r.timed_out), (None, true));
    assert_eq!(r.output, "started\n");
    assert!(start.elapsed() < Duration::from_secs(3));
    let size = |b: &Bench| {
        fs::metadata(b.layers.inner.dir(1).join("upper/ticks"))
            .unwrap()
            .len()
    };
    let ticks = size(&b);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(size(&b), ticks, "nothing is left running");

    // The same when the caller just stops waiting.
    let command = "while :; do echo x >> ticks; sleep 0.05; done";
    let dropped = tokio::time::timeout(Duration::from_millis(300), b.exec(1, command, 60, false));
    assert!(dropped.await.is_err());
    tokio::time::sleep(Duration::from_millis(100)).await;
    let ticks = size(&b);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(size(&b), ticks);

    let start = Instant::now();
    let out = b
        .sh(
            1,
            "sleep 60 & (setsid sleep 60 >/dev/null 2>&1 &) ; echo done",
        )
        .await;
    assert_eq!(out, "done\n");
    assert!(start.elapsed() < Duration::from_secs(2));

    let cancel = CancellationToken::new();
    let (tx, mut rx) = mpsc::channel(1);
    let cmd = Exec {
        command: "yes".into(),
        timeout_secs: 60,
        network: false,
    };
    let stop = cancel.clone();
    let start = Instant::now();
    let (r, _) = tokio::join!(b.layers.exec(1, cmd, tx, cancel), async {
        rx.recv().await;
        stop.cancel();
        // From here on nobody reads the channel, and that must not matter.
        tokio::time::sleep(Duration::from_millis(1)).await;
    });
    let r = r.unwrap();
    assert_eq!((r.code, r.timed_out), (None, false));
    assert!(start.elapsed() < Duration::from_secs(4));
    assert_eq!(b.exec(1, "exit 7", 5, false).await.code, Some(7));
    assert_eq!(b.sh(1, "echo out; echo err >&2").await.len(), 8);
}

#[tokio::test]
async fn secrets_and_network_are_out_of_reach() {
    let b = bench();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    b.layers.begin(1, &[]).await.unwrap();
    let home = b.temp.path().join("home");
    let out = b
        .sh(
            1,
            "ls -A ~; cat ~/shown/open.txt; cat ~/shown/.env; ls -A ~/shown/.aws; true",
        )
        .await;
    assert!(out.contains("hello"), "{out}");
    let out = b
        .sh(
            1,
            &format!(
                "grep -rs TOPSECRET {} ~ ; ls {} 2>&1; true",
                b.temp.path().display(),
                b.temp.path().join("data").display()
            ),
        )
        .await;
    assert!(
        !out.contains("TOPSECRET") && out.contains("No such file"),
        "{out}"
    );
    if let Some(real) = env::home_dir() {
        let r = b
            .exec(1, &format!("ls -A {}", real.display()), 5, false)
            .await;
        // The folder itself exists when the test runs below it.
        assert!(!r.output.contains(".config") && !r.output.contains(".ssh"));
    }
    let vars = b.sh(1, "env").await;
    assert!(vars.contains(&format!("HOME={}", home.canonicalize().unwrap().display())));
    assert!(!vars.contains("API_KEY") && !vars.contains("CARGO_MANIFEST_DIR"));
    let r = b
        .exec(1, "echo x > /etc/x || echo x > /usr/x", 5, false)
        .await;
    assert_ne!(r.code, Some(0));
    b.exec(1, "echo x > ~/shown/open.txt", 5, false).await;
    assert_eq!(
        fs::read_to_string(home.join("shown/open.txt")).unwrap(),
        "hello"
    );

    let connect = format!("exec 3<>/dev/tcp/127.0.0.1/{port}");
    assert_ne!(b.exec(1, &connect, 5, false).await.code, Some(0));
    assert_eq!(b.exec(1, &connect, 5, true).await.code, Some(0));
    let r = b
        .exec(
            1,
            "test -s /etc/resolv.conf && cat /etc/resolv.conf",
            5,
            true,
        )
        .await;
    assert_eq!(r.code, Some(0));
    assert_eq!(
        b.sh(1, "ps -e 2>/dev/null | grep -c systemd; true")
            .await
            .trim(),
        "0"
    );
}

#[tokio::test]
async fn unsafe_folders_are_refused() {
    let temp = tempfile::tempdir().unwrap();
    let at = |s: &str| temp.path().join(s);
    fs::create_dir_all(at("home/p")).unwrap();
    let open = |project: &Path, data: &Path, expose: &[PathBuf]| {
        let expose = expose.to_vec();
        Layers::open_as(project, data, Options { expose }, &at("home"), vars()).is_ok()
    };
    assert!(!open(&at("home"), &at("data"), &[]));
    assert!(!open(temp.path(), &at("data"), &[]));
    assert!(!open(&at("home/p"), &at("home/p/data"), &[]));
    assert!(!at("home/p/data").exists());
    assert!(!open(&at("home/p"), &at("data"), &[at("home")]));
    assert!(!open(Path::new("/usr/share"), &at("data"), &[]));
    assert!(open(&at("home/p"), &at("data"), &[]));
}

#[tokio::test]
async fn caches_stay_and_the_users_own_are_safe() {
    let b = bench();
    b.layers.begin(1, &[]).await.unwrap();
    b.sh(1, "echo c > ~/.cache/c").await;
    b.exec(1, "echo r > ~/.cargo/registry/r", 5, true).await;
    b.sh(1, "echo gone > ~/.cargo/registry/g").await;
    b.layers.begin(2, &[]).await.unwrap();
    assert_eq!(
        b.sh(2, "cat ~/.cache/c; ls ~/.cargo/registry").await,
        "c\nr\n"
    );
    assert!(!b.temp.path().join("home/.cargo/registry").exists());
}

#[tokio::test]
async fn ignored_files_are_kept_but_not_listed() {
    let b = bench();
    fs::write(b.real(".gitignore"), "/target\n*.log\n!keep.log\n").unwrap();
    fs::create_dir_all(b.real(".git/info")).unwrap();
    fs::write(b.real(".git/info/exclude"), "local\n").unwrap();
    let changes = b
        .step(1, &[], "mkdir target; echo x > target/x; echo x > a.log; echo x > keep.log; echo x > src/b.log; echo x > local; echo x > .git/HEAD; echo x > src/target; echo '*.tmp' > src/.gitignore; echo > src/t.tmp; echo > t.tmp")
        .await;
    let paths: Vec<_> = changes.iter().map(|c| c.path.to_str().unwrap()).collect();
    assert_eq!(paths, ["keep.log", "src/.gitignore", "src/target", "t.tmp"]);
    b.step(2, &[1], "cat target/x a.log .git/HEAD").await;
    b.layers.apply(2).await.unwrap();
    assert!(!b.real("target").exists() && b.real("keep.log").exists());
    assert!(!b.real(".git/HEAD").exists());
}

#[tokio::test]
async fn apply_and_unapply_round_trip() {
    let b = bench();
    symlink("docs", b.real("doclink")).unwrap();
    fs::create_dir(b.real("docs/empty")).unwrap();
    let before = b.snapshot();
    // Edits, a new tree, a folder that becomes a file, a file that becomes a folder, a link that becomes a folder.
    b.step(1, &[], "echo 4 >> a.txt; chmod 750 a.txt; mkdir -p n/m; echo n > 'n/m/ü x'; ln -s m/none n/dangling").await;
    b.step(2, &[1], "rm -r docs; echo file > docs; rm src/main.rs doclink; mkdir src/main.rs doclink; echo 1 > src/main.rs/part; echo 2 > doclink/y").await;
    let plan = b.layers.plan_apply(2).await.unwrap();
    assert_eq!((plan.conflicts.len(), plan.skipped.len()), (0, 0));
    let id = b.layers.apply(2).await.unwrap();
    assert_eq!(b.real_text("docs").unwrap(), "file\n");
    assert_eq!(b.real_text("src/main.rs/part").unwrap(), "1\n");
    assert_eq!(b.real_text("doclink/y").unwrap(), "2\n");
    assert_eq!(b.real_text("n/m/ü x").unwrap(), "n\n");
    assert_eq!(
        fs::metadata(b.real("a.txt")).unwrap().permissions().mode() & 0o777,
        0o750
    );
    assert_eq!(b.layers.plan_apply(2).await.unwrap().changes, []);
    // Going on after an apply is not a conflict with ourselves, and neither is applying an older step.
    b.step(3, &[1, 2], "echo 5 >> a.txt").await;
    let second = b.layers.apply(3).await.unwrap();
    assert!(b.layers.unapply(&id).await.is_err(), "a.txt is newer");
    b.layers.unapply(&second).await.unwrap();
    b.layers.unapply(&id).await.unwrap();
    assert_eq!(b.snapshot(), before);
    assert!(b.layers.unapply(&id).await.is_err());
    assert!(b.layers.unapply("../1").await.is_err());
    b.layers.apply(2).await.unwrap();
}

#[tokio::test]
async fn user_edits_are_never_overwritten() {
    let b = bench();
    b.step(
        1,
        &[],
        "echo agent > a.txt; rm -r src; echo new > new; echo same > docs/guide.md",
    )
    .await;
    fs::write(b.real("a.txt"), "user\n").unwrap();
    fs::write(b.real("new"), "user\n").unwrap();
    fs::write(b.real("src/extra"), "user\n").unwrap();
    fs::write(b.real("docs/guide.md"), "same\n").unwrap();
    let plan = b.layers.plan_apply(1).await.unwrap();
    let names: Vec<_> = plan.conflicts.iter().map(|p| p.to_str().unwrap()).collect();
    assert_eq!(names, ["a.txt", "new", "src/extra"]);
    let before = b.snapshot();
    assert!(b.layers.apply(1).await.is_err());
    assert_eq!(b.snapshot(), before);
    fs::write(b.real("a.txt"), "one\ntwo\nthree\n").unwrap();
    fs::remove_file(b.real("new")).unwrap();
    fs::remove_file(b.real("src/extra")).unwrap();
    let id = b.layers.apply(1).await.unwrap();
    assert!(!b.real("src").exists());
    fs::write(b.real("new"), "edited\n").unwrap();
    let error = b.layers.unapply(&id).await.unwrap_err().to_string();
    assert!(error.contains("new") && !error.contains("a.txt"), "{error}");
    assert_eq!(b.real_text("new").unwrap(), "edited\n");
}

#[tokio::test]
async fn an_edit_during_a_command_is_a_conflict() {
    let b = bench();
    b.layers.begin(1, &[]).await.unwrap();
    tokio::join!(b.sh(1, "echo agent > a.txt; sleep 0.6"), async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        fs::write(b.real("a.txt"), "user\n").unwrap();
    });
    b.layers.commit(1).await.unwrap();
    let plan = b.layers.plan_apply(1).await.unwrap();
    assert_eq!(plan.conflicts, [PathBuf::from("a.txt")]);
}

#[tokio::test]
async fn a_file_the_agent_put_back_is_left_to_the_user() {
    let b = bench();
    b.step(1, &[], "cp a.txt /tmp/a; cp a.txt b; echo x > a.txt")
        .await;
    b.step(2, &[1], "mv b a.txt").await;
    fs::write(b.real("a.txt"), "user\n").unwrap();
    let plan = b.layers.plan_apply(2).await.unwrap();
    assert_eq!((plan.changes.len(), plan.conflicts.len()), (0, 0));
    assert_eq!(plan.skipped[0].1, "only you changed it");
}

#[tokio::test]
async fn a_failed_apply_puts_everything_back() {
    let b = bench();
    fs::create_dir(b.real("zlocked")).unwrap();
    fs::write(b.real("zlocked/f"), "f\n").unwrap();
    b.step(
        1,
        &[],
        "echo x > a.txt; rm -r docs; mkdir new; echo n > new/n; echo x > zlocked/f",
    )
    .await;
    fs::set_permissions(b.real("zlocked"), PermissionsExt::from_mode(0o555)).unwrap();
    let before = b.snapshot();
    let error = b.layers.apply(1).await.unwrap_err();
    assert!(format!("{error:#}").contains("zlocked/f"), "{error:#}");
    assert_eq!(b.snapshot(), before);
    fs::set_permissions(b.real("zlocked"), PermissionsExt::from_mode(0o755)).unwrap();
    b.layers.apply(1).await.unwrap();
}

#[tokio::test]
async fn locked_folders_and_odd_names_do_not_break_a_layer() {
    let b = bench();
    let changes = b
        .step(1, &[], "chmod 000 src docs/guide.md; mkdir l; echo l > l/l; chmod 000 l; touch $'bad\\xff' $'new\\nline'")
        .await;
    let paths: Vec<_> = changes.iter().map(|c| c.path.to_str().unwrap()).collect();
    assert_eq!(paths, ["bad\u{fffd}", "docs/guide.md", "l/l", "new\nline"]);
    let plan = b.layers.plan_apply(1).await.unwrap();
    assert_eq!(plan.skipped[0].1, "the name is not valid UTF-8");
    b.step(2, &[1], "cat l/l").await;
    b.layers.begin(3, &[1]).await.unwrap();
    b.layers.abandon(3).await.unwrap();
    assert!(b.layers.write(3, "x", b"").await.is_err());
    b.layers.begin(3, &[1]).await.unwrap();
}

#[test]
fn doctor_is_happy_here() {
    let temp = tempfile::tempdir().unwrap();
    let report = doctor_in(temp.path());
    assert_eq!(report.len(), 3);
    assert!(report.iter().all(|(_, r)| r.is_ok()), "{report:?}");
}

/// Prints times; run with --nocapture. The limits only catch something that scales with the project.
#[tokio::test]
async fn speed_on_twenty_thousand_files() {
    let b = bench();
    for d in 0..200 {
        let dir = b.real(&format!("many/{d}"));
        fs::create_dir_all(&dir).unwrap();
        for f in 0..100 {
            fs::write(dir.join(f.to_string()), "content\n").unwrap();
        }
    }
    let mut chain = vec![];
    let mut times = vec![];
    for id in 1..=20 {
        let start = Instant::now();
        b.layers.begin(id, &chain).await.unwrap();
        let begun = start.elapsed();
        b.sh(id, &format!("echo x >> many/{id}/5")).await;
        let ran = start.elapsed();
        assert_eq!(b.layers.commit(id).await.unwrap().len(), 1);
        times.push((start.elapsed(), begun, ran - begun));
        chain.push(id);
    }
    times.sort();
    let (total, begin, exec) = times[10];
    println!("median: begin {begin:?}, exec {exec:?}, all with commit {total:?}");
    assert!(total < Duration::from_millis(500));
}
