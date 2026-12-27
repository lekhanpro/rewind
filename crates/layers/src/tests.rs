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
        ..Options::default()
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
pub fn vars() -> Vec<(OsString, OsString)> {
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
    /// The same for what takes minutes on a slow disk.
    async fn slow(&self, layer: LayerId, command: &str) {
        let r = self.exec(layer, command, 600, false).await;
        assert_eq!(r.code, Some(0), "{command}: {}", r.output);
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
        let opts = Options {
            expose,
            ..Options::default()
        };
        Layers::open_as(project, data, opts, &at("home"), vars()).is_ok()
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
async fn kept_outputs_go_where_their_step_goes() {
    let b = bench();
    let before = b.snapshot();
    b.layers.begin(1, &[]).await.unwrap();
    let keep = async |layer, name: &str, data: &[u8]| b.layers.keep(layer, name, data).await;
    // Also before any command has run.
    let path = keep(1, "output-1.txt", b"all of it\n").await.unwrap();
    let path = path.unwrap();
    assert_eq!(path, "/tmp/rewind/output-1.txt");
    assert_eq!(b.sh(1, &format!("cat {path}")).await, "all of it\n");
    assert_eq!(b.layers.commit(1).await.unwrap(), []);
    assert!(keep(1, "output-2.txt", b"x").await.is_err(), "it is closed");
    b.layers.begin(2, &[1]).await.unwrap();
    b.layers.begin(3, &[]).await.unwrap();
    let read = async |layer, path: &str| b.layers.kept(layer, path).await;
    assert_eq!(read(2, &path).await.unwrap().unwrap(), b"all of it\n");
    assert_eq!(read(3, &path).await.unwrap(), None);
    // What a command does to it counts, and no link leads out.
    b.sh(2, "rm /tmp/rewind/output-1.txt; ln -s /etc/passwd /tmp/rewind/l; ln -s ../../../../../etc/passwd /tmp/rewind/m")
        .await;
    assert_eq!(read(2, &path).await.unwrap(), None);
    for bad in [
        "/tmp/rewind/l",
        "/tmp/rewind/m",
        "/tmp/rewind",
        "/tmp/rewind/../x",
        "/tmp/x",
        "/etc/passwd",
        "a.txt",
    ] {
        assert!(read(2, bad).await.is_err(), "{bad}");
    }
    for bad in ["", "../x", ".x", "a/b"] {
        assert!(keep(2, bad, b"x").await.is_err(), "{bad}");
    }
    // Nor is anything written through one.
    b.sh(3, "ln -s \"$PWD\" /tmp/rewind").await;
    assert!(keep(3, "a.txt", b"x").await.is_err());
    assert_eq!(b.layers.commit(2).await.unwrap(), []);
    let plan = b.layers.plan_apply(2).await.unwrap();
    assert!(plan.changes.is_empty() && plan.skipped.is_empty());
    assert_eq!(b.snapshot(), before);
}

#[tokio::test]
async fn old_outputs_are_removed_when_they_take_too_much() {
    let mut b = bench();
    let data = vec![b'x'; outputs::MOST as usize / 4];
    let mut parents = vec![];
    for id in 1..=60 {
        b.layers.begin(id, &parents).await.unwrap();
        let name = format!("output-{id}.txt");
        let path = b.layers.keep(id, &name, &data).await.unwrap();
        assert_eq!(path.is_some(), id <= 4, "there is a limit for all");
        if id <= 4 {
            let file = b
                .temp
                .path()
                .join(format!("data/layers/{id}/cache/tmp/upper/rewind/{name}"));
            let time = UNIX_EPOCH + Duration::from_secs(id as u64);
            File::options()
                .write(true)
                .open(file)
                .unwrap()
                .set_modified(time)
                .unwrap();
        } else {
            b.sh(id, "true").await;
        }
        b.layers.commit(id).await.unwrap();
        parents.push(id);
    }
    // More than that can only come from more than one program at once.
    let extra = b.temp.path().join("data/layers/60/cache/tmp/upper/rewind");
    fs::create_dir_all(&extra).unwrap();
    fs::write(extra.join("output-60.txt"), &data).unwrap();
    let there = async |b: &Bench, id: LayerId| {
        let path = format!("/tmp/rewind/output-{id}.txt");
        b.layers.kept(4, &path).await.unwrap().is_some()
    };
    assert!(there(&b, 1).await);
    // The first one finds the lock taken, so it leaves everything alone.
    b.layers = reopen(&b.temp);
    assert!(there(&b, 1).await);
    b.layers = reopen(&b.temp);
    for (id, want) in [(1, false), (2, false), (3, false), (4, true)] {
        assert_eq!(there(&b, id).await, want, "{id}");
    }
    // And there is room again.
    b.layers.begin(61, &parents).await.unwrap();
    assert!(
        b.layers
            .keep(61, "output-61.txt", &data)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn caches_follow_the_steps_and_lanes_cannot_touch_each_other() {
    let b = bench();
    b.step(
        1,
        &[],
        "echo c > ~/.cache/c; echo r > ~/.cargo/registry/r; echo x > ~/.cache/x",
    )
    .await;
    b.layers.begin(2, &[1]).await.unwrap();
    b.layers.begin(3, &[1]).await.unwrap();
    b.sh(
        2,
        "echo broken > ~/.cache/c; rm -r ~/.cache/x ~/.cargo/registry/r",
    )
    .await;
    let see = "cat ~/.cache/c; ls ~/.cache ~/.cargo/registry | xargs";
    let home = b.temp.path().join("home").canonicalize().unwrap();
    let list = format!("{0}/.cache: c x {0}/.cargo/registry: r\n", home.display());
    assert_eq!(b.sh(3, see).await, format!("c\n{list}"));
    b.layers.commit(2).await.unwrap();
    b.layers.commit(3).await.unwrap();
    b.step(
        4,
        &[1, 2],
        "test $(cat ~/.cache/c) = broken && test ! -e ~/.cache/x",
    )
    .await;
    b.step(5, &[1, 3], "test $(cat ~/.cache/c) = c").await;
    b.step(6, &[], "test ! -e ~/.cache/c").await;
    assert_eq!(b.layers.diff(5, true).await.unwrap(), "");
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
async fn a_walk_sees_the_files_of_its_layer() {
    let b = bench();
    fs::write(b.real(".gitignore"), "/target\n").unwrap();
    b.step(1, &[], "mkdir -p target node_modules/x n; echo 1 > target/x; echo 1 > node_modules/x/i.js; rm a.txt; echo new > n/z; ln -s z n/link")
        .await;
    let walk = async |layer, most: usize| {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
        let log = seen.clone();
        let each = move |f: &Found| {
            let mut log = log.lock().unwrap();
            let text = String::from_utf8(f.read().unwrap()).unwrap();
            assert_eq!(f.size(), text.len() as u64);
            log.push((f.path.to_string_lossy().into_owned(), text));
            log.len() < most
        };
        let all = b.layers.walk(layer, PATIENCE, each).await.unwrap();
        (all, seen.lock().unwrap().clone())
    };
    let (all, now) = walk(Some(1), 99).await;
    let names: Vec<_> = now.iter().map(|f| f.0.as_str()).collect();
    assert!(all && names.is_sorted(), "{names:?}");
    assert!(now.contains(&("n/z".into(), "new\n".into())), "{now:?}");
    for not in ["a.txt", "target/x", "node_modules/x/i.js", "n/link"] {
        assert!(!names.contains(&not), "{names:?}");
    }
    let (_, before) = walk(None, 99).await;
    assert!(before.iter().any(|f| f.0 == "a.txt") && !before.iter().any(|f| f.0 == "n/z"));
    let (all, one) = walk(None, 1).await;
    assert!(!all && one.len() == 1);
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

// ---------------------------------------------------------------- applies and the steps before them

/// SplitMix64.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        ((z ^ (z >> 31)) % n as u64) as usize
    }
}

/// Everything a command sees in a new layer on `chain`: kind, mode, content and names, sorted.
async fn seen(b: &Bench, id: &mut LayerId, chain: &[LayerId]) -> String {
    *id += 1;
    b.layers.begin(*id, chain).await.unwrap();
    let look = "find . -mindepth 1 -printf '%p %y %m %l\\n' | sort; find . -type f -print0 | sort -z | xargs -0r sha256sum";
    let out = b.sh(*id, look).await;
    b.layers.abandon(*id).await.unwrap();
    out
}

/// The same from outside, by the code that reads layers without the kernel.
fn tree(view: &View) -> BTreeMap<PathBuf, Print> {
    fn go(view: &View, rel: &Path, out: &mut BTreeMap<PathBuf, Print>) {
        let node = view.node(rel).unwrap();
        for name in view::names(node.dirs()).unwrap() {
            let rel = rel.join(name);
            let node = view.node(&rel).unwrap();
            if !matches!(node, Node::Missing) {
                out.insert(rel.clone(), print(&node));
                if node.is_dir() {
                    go(view, &rel, out);
                }
            }
        }
    }
    let mut out = BTreeMap::new();
    go(view, Path::new(""), &mut out);
    out
}

/// Random trees of steps with random applies and takings back in between. No step may ever look different.
async fn steps_never_change(seed: u64) {
    let mut b = bench();
    // Then there is no systemd scope to make for each of the hundreds of commands.
    let memory = 0;
    with(
        &mut b,
        Limits {
            memory,
            ..Limits::default()
        },
    );
    symlink("docs", b.real("doclink")).unwrap();
    fs::create_dir(b.real("docs/empty")).unwrap();
    let mut r = Rng(seed);
    let paths = [
        "a.txt",
        "src",
        "src/main.rs",
        "src/deep",
        "src/deep/x",
        "src/deep/y",
        "docs",
        "docs/guide.md",
        "docs/empty/z",
        "doclink",
        "n",
        "n/m",
        "n/m/k",
    ];
    // Ids for looking are far above those of the steps.
    let mut look = 10_000;
    // Each step with its chain and what it showed at first.
    let mut steps: Vec<(Vec<LayerId>, String, BTreeMap<PathBuf, Print>)> = vec![];
    let start = seen(&b, &mut look, &[]).await;
    steps.push((vec![], start, tree(&b.layers.inner.base())));
    let mut applied: Vec<(String, Vec<String>)> = vec![];
    let mut log = vec![];
    for round in 1..=30u32 {
        let from = r.below(steps.len());
        let chain = steps[from].0.clone();
        let mut script = String::new();
        for k in 0..1 + r.below(4) {
            let p = paths[r.below(paths.len())];
            // Parents that are files or links are replaced by folders.
            let room = format!(
                "d=$(dirname {p}); while ! mkdir -p $d 2>/dev/null; do rm -f n n/m docs src src/deep; done; "
            );
            script += &match r.below(7) {
                6 => format!(
                    "{room} rm -rf {p}; ln -s {} {p}; ",
                    ["src", "docs", "a.txt"][r.below(3)]
                ),
                0..3 => format!("{room} rm -rf {p}; echo {round}.{k} > {p}; "),
                3 => format!("rm -rf {p}; "),
                4 => format!("{room} rm -rf {p}; mkdir {p}; echo {round}.{k} > {p}/in; "),
                _ => format!(
                    "{room} rm -rf {p}; echo {round} > {p}; chmod 7{}0 {p}; ",
                    r.below(8)
                ),
            };
        }
        log.push(format!("step {round} on {chain:?}: {script}"));
        // Removing something below a link that leads in a circle fails, and that is fine.
        script += "true";
        b.step(round, &chain, &script).await;
        let mut chain = chain;
        chain.push(round);
        let view = seen(&b, &mut look, &chain).await;
        steps.push((chain, view, tree(&b.layers.inner.view(round).unwrap())));
        if r.below(3) > 0 {
            let id = 1 + r.below(round as usize) as u32;
            let before = b.snapshot();
            let plan = b.layers.plan_apply(id).await.unwrap();
            log.push(format!("apply {id}"));
            assert_eq!(
                plan.conflicts,
                Vec::<PathBuf>::new(),
                "seed {seed}\n{}",
                log.join("\n")
            );
            let n = b
                .layers
                .apply(id)
                .await
                .unwrap_or_else(|e| panic!("seed {seed}: {e:#}\n{}", log.join("\n")));
            applied.push((n, before));
            // Links that lead nowhere in the project or in a circle are left out.
            if !plan.skipped.is_empty() {
                continue;
            }
            // The files are now those of the step.
            assert_eq!(b.layers.plan_apply(id).await.unwrap().changes, []);
        }
        while !applied.is_empty() && r.below(3) == 0 {
            let (n, before) = applied.pop().unwrap();
            log.push(format!("unapply {n}"));
            b.layers.unapply(&n).await.unwrap();
            assert_eq!(b.snapshot(), before, "seed {seed}\n{}", log.join("\n"));
        }
        for (chain, first, outside) in &steps {
            let now = match chain.last() {
                Some(id) => tree(&b.layers.inner.view(*id).unwrap()),
                None => tree(&b.layers.inner.base()),
            };
            assert_eq!(now, *outside, "seed {seed}, {chain:?}\n{}", log.join("\n"));
            // Mounting takes longer.
            if r.below(6) == 0 {
                let now = seen(&b, &mut look, chain).await;
                assert_eq!(now, *first, "seed {seed}, {chain:?}\n{}", log.join("\n"));
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn steps_stay_the_same_whatever_is_applied() {
    let first = env::var("RW_SEED").ok().and_then(|s| s.parse().ok());
    let count = env::var("RW_SEEDS").ok().and_then(|s| s.parse().ok());
    let first: u64 = first.unwrap_or(1);
    for chunk in (first..first + count.unwrap_or(12))
        .collect::<Vec<_>>()
        .chunks(6)
    {
        let runs: Vec<_> = chunk
            .iter()
            .map(|s| tokio::spawn(steps_never_change(*s)))
            .collect();
        for run in runs {
            run.await.unwrap();
        }
    }
}

#[tokio::test]
async fn after_an_apply_only_later_edits_are_conflicts() {
    let b = bench();
    b.step(1, &[], "echo one > a.txt; echo one > only-one")
        .await;
    b.step(2, &[], "echo two > docs/guide.md").await;
    b.layers.apply(1).await.unwrap();
    // The other attempt never heard of these files, so they go back to what it saw.
    let plan = b.layers.plan_apply(2).await.unwrap();
    assert_eq!((plan.conflicts.len(), plan.changes.len()), (0, 3));
    fs::write(b.real("a.txt"), "user\n").unwrap();
    let plan = b.layers.plan_apply(2).await.unwrap();
    assert_eq!(plan.conflicts, [PathBuf::from("a.txt")]);
    fs::write(b.real("a.txt"), "one\n").unwrap();
    let id = b.layers.apply(2).await.unwrap();
    assert_eq!(b.real_text("a.txt").unwrap(), "one\ntwo\nthree\n");
    assert!(!b.real("only-one").exists());
    // Taken back, then edited: that is the user's business, whichever step is applied.
    b.layers.unapply(&id).await.unwrap();
    b.layers.unapply("1").await.unwrap();
    fs::write(b.real("a.txt"), "user\n").unwrap();
    let plan = b.layers.plan_apply(2).await.unwrap();
    assert_eq!((plan.conflicts.len(), plan.changes.len()), (0, 1));
    b.step(3, &[2], "echo three > a.txt").await;
    let plan = b.layers.plan_apply(3).await.unwrap();
    assert_eq!(plan.conflicts, [PathBuf::from("a.txt")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_apply_while_a_command_runs() {
    let b = bench();
    b.step(1, &[], "echo x > a.txt").await;
    b.layers.begin(2, &[]).await.unwrap();
    let (_, error) = tokio::join!(b.sh(2, "sleep 4; cat a.txt"), async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        // Other work goes on meanwhile.
        b.layers.read(1, "a.txt").await.unwrap();
        b.layers.apply(1).await.unwrap_err().to_string()
    });
    assert!(error.contains("still running"), "{error}");
    b.layers.apply(1).await.unwrap();
}

// ---------------------------------------------------------------- an apply that was cut off

#[tokio::test]
async fn an_interrupted_apply_is_found_and_put_back() {
    let mut b = bench();
    let before = b.snapshot();
    b.step(
        1,
        &[],
        "echo x > a.txt; rm -r docs; echo n > new; mkdir d; echo d > d/d; echo m > src/main.rs",
    )
    .await;
    let id = b.layers.apply(1).await.unwrap();
    assert_eq!(b.layers.interrupted().await.unwrap(), []);
    // As if the power had gone in the middle, once on the way there and once on the way back.
    for state in ["Started", "Undoing"] {
        let path = b.temp.path().join("data/backups/1/manifest.json");
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, text.replace("\"Applied\"", &format!("\"{state}\""))).unwrap();
        fs::write(b.real("a.txt"), "one\ntwo\nthree\n").unwrap();
        let _ = fs::remove_file(b.real("new"));
        let tag = &fsx::hash(
            b.layers
                .inner
                .data
                .join("backups")
                .as_os_str()
                .as_encoded_bytes(),
        )[..8];
        fs::write(b.real(&format!(".rewind-{tag}-1-0.new")), "hal").unwrap();
        b.layers = reopen(&b.temp);
        assert_eq!(b.layers.interrupted().await.unwrap(), [(id.clone(), 5)]);
        let error = b.layers.apply(1).await.unwrap_err();
        assert!(format!("{error:#}").contains("restore"), "{error:#}");
        assert_eq!(b.text(1, "docs/guide.md").await, None);
        b.layers.restore(&id).await.unwrap();
        assert_eq!(b.snapshot(), before);
        assert_eq!(b.layers.interrupted().await.unwrap(), []);
        assert!(b.layers.restore(&id).await.is_err());
        if state == "Started" {
            let next = b.layers.apply(1).await.unwrap();
            // Reuse the first one for the second turn.
            b.layers.unapply(&next).await.unwrap();
            fs::write(&path, &text).unwrap();
            for (p, t) in [("src/main.rs", "m\n"), ("a.txt", "x\n")] {
                fs::write(b.real(p), t).unwrap();
            }
        }
    }
}

#[tokio::test]
async fn restore_keeps_what_the_user_saved_since() {
    let b = bench();
    b.step(1, &[], "echo x > a.txt; echo x > docs/guide.md")
        .await;
    b.layers.apply(1).await.unwrap();
    let path = b.temp.path().join("data/backups/1/manifest.json");
    let text = fs::read_to_string(&path).unwrap();
    fs::write(&path, text.replace("Applied", "Started")).unwrap();
    fs::write(b.real("a.txt"), "user\n").unwrap();
    b.layers.restore("1").await.unwrap();
    assert_eq!(b.real_text("a.txt").unwrap(), "user\n");
    assert_eq!(b.real_text("docs/guide.md").unwrap(), "guide\n");
}

#[tokio::test]
async fn an_apply_cut_off_in_another_session_is_noticed() {
    let b = bench();
    b.step(1, &[], "echo x > a.txt").await;
    let other = |name: &str| {
        let at = |s: &str| b.temp.path().join(s);
        let (project, home) = (at("home/my project"), at("home"));
        Layers::open_as(&project, &at(name), Options::default(), &home, vars()).unwrap()
    };
    let new = other("data2");
    new.begin(1, &[]).await.unwrap();
    new.write(1, "docs/guide.md", b"new\n").await.unwrap();
    new.commit(1).await.unwrap();
    // Both may apply, one after the other.
    let id = b.layers.apply(1).await.unwrap();
    let theirs = new.apply(1).await.unwrap();
    new.unapply(&theirs).await.unwrap();
    let note = b.layers.inner.turns.note.clone().unwrap();
    assert!(!note.exists() && note.starts_with(b.temp.path().canonicalize().unwrap()));
    // As if the power had gone in the middle.
    let turn = b.layers.inner.turns.take(false).unwrap();
    let error = new.apply(1).await.unwrap_err().to_string();
    assert!(error.contains("right now"), "{error}");
    let path = b.temp.path().join("data/backups/1/manifest.json");
    let text = fs::read_to_string(&path).unwrap();
    fs::write(&path, text.replace("Applied", "Started")).unwrap();
    drop(turn);
    // It counts for a session that opens later, too.
    for session in [&new, &other("data3")] {
        let error = session.inner.turns.check().unwrap_err().to_string();
        assert!(error.contains("rewind restore"), "{error}");
    }
    assert!(new.plan_apply(1).await.is_err());
    assert!(new.apply(1).await.is_err());
    assert_eq!(b.real_text("docs/guide.md").unwrap(), "guide\n");
    b.layers.restore(&id).await.unwrap();
    assert!(!note.exists());
    assert_eq!(b.real_text("a.txt").unwrap(), "one\ntwo\nthree\n");
    new.apply(1).await.unwrap();
    // The note of a session that is long gone means nothing.
    fs::write(&note, "/nowhere/data").unwrap();
    new.unapply("2").await.unwrap();
    assert!(!note.exists());
}

// ---------------------------------------------------------------- folders and times

#[tokio::test]
async fn empty_folders_are_applied_and_permissions_of_folders_are_named() {
    let b = bench();
    for dir in ["old/er", "left", "keep"] {
        fs::create_dir_all(b.real(dir)).unwrap();
    }
    let before = b.snapshot();
    let own = fs::metadata(b.real("src")).unwrap().mode() & 0o777;
    b.step(
        1,
        &[],
        "umask 022; rm -r old left; mkdir -p new/er other tight; echo f > other/f; chmod 700 src; touch keep/x; rm keep/x; chmod 555 tight",
    )
    .await;
    b.step(2, &[1], "mkdir late; rmdir late").await;
    // The user removes a folder that the agent only passed through.
    fs::remove_dir(b.real("keep")).unwrap();
    let plan = b.layers.plan_apply(2).await.unwrap();
    let shown: Vec<_> = plan
        .changes
        .iter()
        .map(|c| (c.path.to_str().unwrap(), c.kind))
        .collect();
    let want = [
        ("left/", Deleted),
        ("new/er/", Added),
        ("old/er/", Deleted),
        ("other/f", Added),
        ("tight/", Added),
    ];
    assert_eq!(shown, want);
    let left: Vec<_> = plan
        .skipped
        .iter()
        .map(|(p, why)| format!("{}: {why}", p.display()))
        .collect();
    let why = "permissions of folders are not copied";
    assert_eq!(
        left,
        [
            format!("src: {why}: 700 for the agent, {own:o} here"),
            format!("tight: {why}: 555 for the agent, 755 here")
        ]
    );
    assert_eq!(plan.conflicts.len(), 0);
    let id = b.layers.apply(2).await.unwrap();
    assert!(b.real("new/er").is_dir() && b.real("tight").is_dir());
    assert!(!b.real("old").exists() && !b.real("left").exists() && !b.real("keep").exists());
    assert_eq!(b.layers.plan_apply(2).await.unwrap().changes, []);
    // The past stays as it was, and another attempt brings it back.
    let mut look = 100;
    let start = seen(&b, &mut look, &[]).await;
    assert!(
        start.contains("./old/er d") && !start.contains("./new"),
        "{start}"
    );
    b.step(3, &[], "echo 3 > a.txt").await;
    let other = b.layers.apply(3).await.unwrap();
    assert!(b.real("old/er").is_dir() && !b.real("new").exists());
    b.layers.unapply(&other).await.unwrap();
    b.layers.unapply(&id).await.unwrap();
    fs::create_dir(b.real("keep")).unwrap();
    assert_eq!(b.snapshot(), before);
}

#[tokio::test]
async fn times_tell_build_tools_the_truth() {
    let b = bench();
    let time = |p: &str| fs::metadata(b.real(p)).unwrap().modified().unwrap();
    let long_ago = SystemTime::now() - Duration::from_secs(86_400);
    for p in ["a.txt", "src/main.rs", "src/deep/x", "docs/guide.md"] {
        let file = File::open(b.real(p)).unwrap();
        // The guide is the older one of the two that change.
        let older = Duration::from_secs(if p.starts_with("docs") { 60 } else { 0 });
        file.set_modified(long_ago - older).unwrap();
    }
    // `z.src` is the source of `a.out`, which comes first by name and must not look older.
    b.step(
        1,
        &[],
        "echo s > z.src; sleep 0.02; echo o > a.out; echo x > a.txt; echo x > docs/guide.md; chmod 755 src/main.rs; touch src/deep/x",
    )
    .await;
    let start = SystemTime::now() - Duration::from_millis(20);
    let id = b.layers.apply(1).await.unwrap();
    assert!(time("z.src") < time("a.out"));
    assert!(time("z.src") > start, "content that is new here looks new");
    assert!(time("a.txt") > start && time("a.out") <= SystemTime::now());
    let mode = fs::metadata(b.real("src/main.rs")).unwrap().mode();
    assert_eq!(mode & 0o777, 0o755);
    assert_eq!(time("src/main.rs"), long_ago, "only the mode changed");
    assert_eq!(time("src/deep/x"), long_ago, "nothing changed");
    // Something may have been built from the agent's version, so what comes back must look new, too.
    let start = SystemTime::now() - Duration::from_millis(20);
    b.layers.unapply(&id).await.unwrap();
    assert!(time("docs/guide.md") > start && time("docs/guide.md") < time("a.txt"));
    assert_eq!(time("src/main.rs"), long_ago);
}

#[tokio::test]
async fn secret_places_cannot_be_exposed() {
    let b = bench();
    let home = b.temp.path().join("home");
    for f in [
        ".gnupg/x",
        ".local/share/keyrings/login.keyring",
        ".aws/sso/cache/token",
        ".claude/.credentials.json",
        ".claude/skills/pdf/run.py",
        "work/deploy.kdbx",
        "work/run.py",
    ] {
        fs::create_dir_all(home.join(f).parent().unwrap()).unwrap();
        fs::write(home.join(f), "TOPSECRET").unwrap();
    }
    symlink(home.join(".ssh"), home.join("innocent")).unwrap();
    let open = |path: PathBuf| {
        let opts = Options {
            expose: vec![path],
            ..Options::default()
        };
        let data = b.temp.path().join("data2");
        Layers::open_as(&b.real(""), &data, opts, &home, vars())
    };
    for bad in [
        ".ssh",
        ".ssh/id_rsa",
        ".netrc",
        ".gnupg",
        ".local/share/keyrings",
        ".aws/sso/cache",
        ".claude",
        ".claude/.credentials.json",
        "shown/.env",
        "work/deploy.kdbx",
        "innocent",
    ] {
        let Err(error) = open(home.join(bad)) else {
            panic!("{bad} was exposed");
        };
        let error = format!("{error:#}");
        assert!(
            error.contains("keys or passwords") && error.contains(bad),
            "{error}"
        );
    }
    let Err(error) = open("/proc/self".into()) else {
        panic!("/proc was exposed");
    };
    assert!(format!("{error:#}").contains("running programs"), "{error}");
    for good in [".claude/skills/pdf", "work", "shown"] {
        open(home.join(good)).unwrap();
    }
}

#[tokio::test]
async fn the_keys_of_rewind_cannot_be_exposed() {
    let b = bench();
    let home = b.temp.path().join("home");
    for f in [
        ".config/rewind/skills/pdf/run.py",
        ".config/nvim/init.lua",
        "dots/rewind/keys.json",
        "dots/vimrc",
        "moved/rewind/config.toml",
    ] {
        fs::create_dir_all(home.join(f).parent().unwrap()).unwrap();
        fs::write(home.join(f), "x").unwrap();
    }
    let open = |path: &str, config: Option<&str>| {
        let opts = Options {
            expose: vec![home.join(path)],
            ..Options::default()
        };
        let mut vars = vars();
        vars.retain(|(k, _)| k != "XDG_CONFIG_HOME");
        vars.extend(config.map(|c| ("XDG_CONFIG_HOME".into(), home.join(c).into())));
        let data = b.temp.path().join("data2");
        let opened = Layers::open_as(&b.real(""), &data, opts, &home, vars);
        opened.map(drop).map_err(|e| format!("{e:#}"))
    };
    let refused = |path: &str, config: Option<&str>| {
        let error = open(path, config).unwrap_err();
        assert!(error.contains("keys and logins of Rewind"), "{error}");
    };
    // Even before there are any.
    refused(".config", None);
    refused(".config/rewind", None);
    open("dots", None).unwrap();
    // The real file is somewhere else.
    symlink(
        home.join("dots/rewind/keys.json"),
        home.join(".config/rewind/keys.json"),
    )
    .unwrap();
    refused("dots", None);
    refused("dots/rewind", None);
    refused(".config/rewind/keys.json", None);
    refused("moved", Some("moved"));
    for good in [
        ".config/rewind/skills/pdf",
        ".config/nvim",
        "dots/vimrc",
        "moved",
    ] {
        open(good, None).unwrap();
    }
}

/// The folder that is worked in is shown whole, so it must not be the one with the keys either.
#[tokio::test]
async fn a_project_that_holds_the_keys_of_rewind_is_not_opened() {
    let b = bench();
    let home = b.temp.path().join("home");
    for f in [
        ".config/rewind/skills/pdf/run.py",
        ".config/nvim/init.lua",
        "dots/rewind/keys.json",
        "dots/nvim/init.lua",
        "app/.config/rewind/keys.json",
    ] {
        fs::create_dir_all(home.join(f).parent().unwrap()).unwrap();
        fs::write(home.join(f), "x").unwrap();
    }
    let data = b.temp.path().join("data3");
    let open = |path: &str, config: Option<&str>| {
        let mut vars = vars();
        vars.retain(|(k, _)| k != "XDG_CONFIG_HOME");
        vars.extend(config.map(|c| ("XDG_CONFIG_HOME".into(), home.join(c).into())));
        let opts = Options::default();
        let opened = Layers::open_as(&home.join(path), &data, opts, &home, vars);
        opened.map(drop).map_err(|e| format!("{e:#}"))
    };
    let refused = |path: &str, config: Option<&str>| {
        let error = open(path, config).expect_err(path);
        assert!(error.contains("Rewind has its keys"), "{error}");
        assert!(!data.exists(), "nothing is left behind");
    };
    // Even before there are any, as they can come while the session is open.
    refused(".config", None);
    refused(".config/rewind", None);
    refused("app", Some("app/.config"));
    symlink(home.join("dots/rewind"), home.join("linked")).unwrap();
    fs::create_dir_all(home.join("other")).unwrap();
    symlink(home.join("dots/rewind"), home.join("other/rewind")).unwrap();
    refused("dots", Some("other"));
    refused("linked", Some("other"));
    // One file alone can be a link, too.
    symlink(
        home.join("dots/rewind/keys.json"),
        home.join(".config/rewind/keys.json"),
    )
    .unwrap();
    refused("dots", None);
    for good in [
        ".config/rewind/skills/pdf",
        ".config/nvim",
        "dots/nvim",
        "app",
    ] {
        open(good, None).unwrap();
    }
}

// ---------------------------------------------------------------- limits

fn with(b: &mut Bench, limits: Limits) {
    let opts = Options {
        limits,
        ..Options::default()
    };
    let at = |s: &str| b.temp.path().join(s);
    b.layers = Layers::open_as(
        &at("home/my project"),
        &at("data"),
        opts,
        &at("home"),
        vars(),
    )
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn limits_hold() {
    let mut b = bench();
    let limits = Limits {
        processes: 60,
        memory: 400 << 20,
        disk: 300 << 20,
    };
    with(&mut b, limits);
    b.layers.begin(1, &[]).await.unwrap();
    let out = b.exec(1, "ulimit -u; for i in $(seq 200); do sleep 2 & done; echo \"$1 $0\" '$HOME' ${HOME:+set}", 20, false).await;
    assert!(out.output.starts_with("60\n"), "{}", out.output);
    assert!(out.output.contains("Resource temporarily unavailable"));
    // Not zeros: those take no memory before somebody writes to them.
    let hog =
        "python3 -c 'x = bytearray(b\"7\") * (900 << 20); print(\"got\", \"it\")'; echo after $?";
    let out = b.exec(1, hog, 20, false).await;
    assert!(
        !out.output.contains("got it") && out.output.contains("after"),
        "{}",
        out.output
    );
    let out = b
        .exec(
            1,
            "head -c 900M /dev/zero > /var/tmp/x; echo after $?",
            20,
            false,
        )
        .await;
    assert_eq!(out.code, Some(0));
    assert!(out.output.contains("No space left"), "{}", out.output);
    let out = b
        .exec(1, "head -c 100M /dev/zero > ok; echo fine", 20, false)
        .await;
    assert_eq!(out.output, "fine\n");
    let start = Instant::now();
    let fill = "for i in $(seq 200); do head -c 50M /dev/urandom > f$i; done; echo never";
    let out = b.exec(1, fill, 60, false).await;
    assert_eq!((out.code, out.timed_out), (None, false), "{}", out.output);
    assert!(out.output.contains("disk space") && !out.output.contains("never"));
    assert!(start.elapsed() < Duration::from_secs(20));
    b.layers.abandon(1).await.unwrap();
}

#[test]
fn memory_limits_without_systemd_hold_per_process() {
    let limits = Limits {
        memory: 200 << 20,
        ..Limits::default()
    };
    let script = limits.script(false) + "python3 -c 'x = bytearray(500 << 20)'";
    let out = std::process::Command::new("bash")
        .args(["-c", &script])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stderr).contains("MemoryError"));
    assert!(Limits::default().memory > 1 << 30);
}

// ---------------------------------------------------------------- what the user does meanwhile

#[tokio::test(flavor = "multi_thread")]
async fn a_file_deleted_during_the_command_that_changes_it_is_a_conflict() {
    let b = bench();
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(args)
            .current_dir(b.real(""))
            .output()
            .unwrap();
        assert!(ok.status.success(), "{ok:?}");
    };
    fs::write(b.real("loose"), "loose\n").unwrap();
    git(&["init", "-q"]);
    git(&["add", "a.txt"]);
    b.layers.begin(1, &[]).await.unwrap();
    // One changed in place, which leaves a mark, and one replaced, which git knows of.
    tokio::join!(
        b.sh(
            1,
            "echo more >> loose; sed -i s/two/2/ a.txt; echo n > new; sleep 1"
        ),
        async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            fs::remove_file(b.real("a.txt")).unwrap();
            fs::remove_file(b.real("loose")).unwrap();
        }
    );
    b.layers.commit(1).await.unwrap();
    let plan = b.layers.plan_apply(1).await.unwrap();
    assert_eq!(plan.conflicts, [PathBuf::from("a.txt"), "loose".into()]);
}

#[tokio::test]
async fn files_git_tracks_are_not_ignored() {
    for (version, format) in [("2", "sha1"), ("4", "sha1"), ("3", "sha256")] {
        let b = bench();
        fs::write(b.real(".gitignore"), "gen/\n*.log\n").unwrap();
        fs::create_dir_all(b.real("gen/sub")).unwrap();
        for p in ["gen/a", "gen/sub/kept", "kept.log", "gen/loose", "i"] {
            fs::write(b.real(p), "0\n").unwrap();
        }
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(b.real(""))
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        };
        git(&["init", "-q", &format!("--object-format={format}")]);
        git(&["config", "index.version", version]);
        git(&["add", "-f", "gen/a", "gen/sub/kept", "kept.log", "docs"]);
        // Needs the longer entries of version 3.
        git(&["add", "-N", "i"]);
        git(&["update-index", "--index-version", version]);
        let changes = b
            .step(
                1,
                &[],
                "echo 1 | tee gen/a gen/sub/kept kept.log gen/loose gen/new other.log > /dev/null",
            )
            .await;
        let paths: Vec<_> = changes.iter().map(|c| c.path.to_str().unwrap()).collect();
        assert_eq!(
            paths,
            ["gen/a", "gen/sub/kept", "kept.log"],
            "version {version}"
        );
        b.layers.apply(1).await.unwrap();
        assert_eq!(b.real_text("gen/loose").unwrap(), "0\n");
        assert_eq!(b.real_text("gen/sub/kept").unwrap(), "1\n");
    }
}

// ---------------------------------------------------------------- the reviewer's findings

/// Without a command that must win a race: the link is already there when the path is opened.
#[test]
fn nothing_is_opened_through_a_link() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::create_dir(root.join("real")).unwrap();
    fs::write(root.join("real/f"), "secret").unwrap();
    symlink("real", root.join("link")).unwrap();
    assert!(fsx::open(&root.join("real/f")).is_ok());
    for bad in ["link/f", "link"] {
        assert!(fsx::open(&root.join(bad)).is_err(), "{bad}");
        assert!(fsx::list(&root.join(bad)).is_err(), "{bad}");
    }
    assert!(stat(&root.join("link/f")).is_err());
    assert!(stat(&root.join("link")).unwrap().unwrap().is_symlink());
    assert_eq!(
        fsx::read_link(&root.join("link")).unwrap(),
        Path::new("real")
    );
}

#[tokio::test]
async fn very_deep_folders_do_no_harm() {
    let mut b = bench();
    b.layers.begin(1, &[]).await.unwrap();
    let deep = "echo x > a.txt; python3 -c \"
import os, errno
for i in range(3000):
    try:
        os.mkdir('some-folder'); os.chdir('some-folder')
    except OSError as e:
        # Some systems, such as Ubuntu with AppArmor, allow no path that long.
        if e.errno != errno.ENAMETOOLONG or i < 300: raise
        break
open('end', 'w')
os.chmod('.', 0)\"";
    b.slow(1, deep).await;
    b.layers.abandon(1).await.unwrap();
    // Only one program at a time cleans up, so the first must be gone.
    b.layers = bench().layers.clone();
    b.layers = reopen(&b.temp);
    assert!(!b.temp.path().join("data/layers/1").exists());
    // And committed.
    b.layers.begin(1, &[]).await.unwrap();
    b.slow(1, deep).await;
    assert_eq!(b.layers.commit(1).await.unwrap().len(), 1);
    b.layers = reopen(&b.temp);
    let plan = b.layers.plan_apply(1).await.unwrap();
    assert!(plan.skipped.iter().any(|s| s.1 == "nested too deep"));
    let mut chain = vec![1];
    for id in 2..60 {
        b.layers.begin(id, &chain).await.unwrap();
        b.layers.commit(id).await.unwrap();
        chain.push(id);
    }
    b.layers.apply(59).await.unwrap();
    assert_eq!(b.real_text("a.txt").unwrap(), "x\n");
}

#[tokio::test]
async fn the_env_of_the_host_is_hidden_even_in_proc() {
    let b = bench();
    b.layers.begin(1, &[]).await.unwrap();
    let out = b
        .sh(
            1,
            "cat /proc/[0-9]*/environ | tr '\\0' '\\n'; cat /proc/keys 2>&1; true",
        )
        .await;
    assert!(
        !out.contains("API_KEY") && !out.contains("CARGO_MANIFEST") && !out.contains("keyring"),
        "{out}"
    );
}

/// The way for kernels before 6.12: no Unix sockets but connected pairs, and the key ring closed as well.
#[test]
fn confinement_with_and_without_landlock() {
    use std::os::unix::{net::UnixListener, process::CommandExt};
    let name = format!("rewind-test-{}", std::process::id());
    let address = {
        use std::os::linux::net::SocketAddrExt;
        std::os::unix::net::SocketAddr::from_abstract_name(&name).unwrap()
    };
    let _listener = UnixListener::bind_addr(&address).unwrap();
    let script = format!(
        "
import socket, ctypes
def t(f):
    try: f(); return 'yes'
    except OSError as e: return e.errno
print(t(lambda: socket.socket(socket.AF_UNIX).connect('\\0{name}')), t(socket.socketpair), t(socket.socket))
c = ctypes.CDLL(None, use_errno=True)
print(c.syscall(250 if __import__('platform').machine() == 'x86_64' else 219, 0, -3, 0), ctypes.get_errno(), c.syscall(425, 1, 0), ctypes.get_errno())"
    );
    let run = |confine: Confine| {
        let mut c = std::process::Command::new("python3");
        c.args(["-c", &script]);
        // SAFETY: `enter` only makes system calls.
        unsafe { c.pre_exec(move || confine.enter()) };
        String::from_utf8(c.output().unwrap().stdout).unwrap()
    };
    // EPERM from Landlock, EAFNOSUPPORT from the filter. io_uring: EFAULT when allowed, EPERM when not.
    let with = run(Confine::new(true));
    assert!(with.starts_with("1 yes yes\n-1 1 -1 14"), "{with}");
    let without = run(Confine::with(true, None));
    assert!(without.starts_with("97 yes yes\n-1 1 -1 1"), "{without}");
}

#[tokio::test]
async fn secrets_are_found_by_kind_and_at_any_depth() {
    let temp = tempfile::tempdir().unwrap();
    let at = |s: &str| temp.path().join(s);
    let hidden = [
        "x/.env.local",
        "x/prod.env",
        "x/tls.pem",
        "x/tls.key",
        "x/id_work",
        "x/id_rsa_old",
        "x/a/b/c/d/e/f/.env",
        "x/a/b/c/d/e/f/g/.ssh/config",
        "x/store.p12",
        "x/credentials",
    ];
    let shown = [
        "x/.env.example",
        "x/ca.pem",
        "x/id_rsa.pub",
        "x/id_map.py",
        "x/plain",
        "x/aws/credentials/index.js",
    ];
    fs::create_dir_all(at("home/p")).unwrap();
    for (list, text) in [(&hidden[..], "PRIVATE KEY TOPSECRET"), (&shown[..], "OPEN")] {
        for p in list {
            let p = at("home").join(p);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        }
    }
    let opts = Options {
        expose: vec![at("home/x")],
        ..Options::default()
    };
    let layers = Layers::open_as(&at("home/p"), &at("data"), opts, &at("home"), vars()).unwrap();
    let b = Bench { temp, layers };
    b.layers.begin(1, &[]).await.unwrap();
    let out = b
        .sh(1, "grep -rl OPEN ~/x | wc -l; grep -rs TOPSECRET ~/x; true")
        .await;
    assert_eq!(out.trim(), shown.len().to_string());
    // One that goes away later must not stop every command.
    fs::remove_file(b.temp.path().join("home/x/tls.pem")).unwrap();
    b.sh(1, "true").await;
}

#[tokio::test]
async fn skipped_names_can_be_sent_as_json() {
    let b = bench();
    fs::write(b.real(".gitignore"), "ign*\n").unwrap();
    b.step(
        1,
        &[],
        // Not with mkfifo and ln, as those of some systems take no such names.
        "python3 -c \"
import os
open(b'ign\\xff', 'w'); os.mkfifo(b'p\\xfe'); open(b'f\\xfd', 'w'); os.symlink('/etc', b'l\\xfc')\"",
    )
    .await;
    let plan = b.layers.plan_apply(1).await.unwrap();
    assert_eq!(plan.skipped.len(), 4, "{:?}", plan.skipped);
    serde_json::to_string(&plan).unwrap();
}

#[tokio::test]
async fn a_diff_ends_its_lines_whatever_the_file_does() {
    let b = bench();
    b.step(1, &[], "printf 'one\\rx\\r' > a.txt; printf 'z' > b")
        .await;
    let diff = b.layers.diff(1, false).await.unwrap();
    let want = "-one\n-two\n-three\n+one\rx\r\n\\ No newline at end of file\ndiff --git a/b b/b\n";
    assert!(diff.contains(want), "{diff:?}");
    assert!(diff.ends_with("+z\n\\ No newline at end of file\n"));
}

/// A service that prints a file whenever it gets its name.
async fn reader(b: &Bench, at: Option<LayerId>) -> (Service, impl AsyncFnMut(&str) -> String) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let show = r#"while read -r f; do echo "$(cat "$f" 2>&1 | tr '\n' '|')"; done"#;
    let mut s = b.layers.serve(at, show, Limits::default()).await.unwrap();
    let mut stdin = s.stdin.take().unwrap();
    let mut lines = BufReader::new(s.stdout.take().unwrap()).lines();
    let ask = async move |path: &str| {
        let line = format!("{path}\n");
        stdin.write_all(line.as_bytes()).await.unwrap();
        lines.next_line().await.unwrap().unwrap()
    };
    (s, ask)
}

fn moves(moved: Option<Vec<Moved>>) -> Vec<String> {
    let line = |m: Moved| {
        let data = m.data.map(|d| String::from_utf8(d).unwrap());
        format!("{:?} {} {data:?}", m.kind, m.path.display())
    };
    moved.unwrap().into_iter().map(line).collect()
}

#[tokio::test]
async fn a_service_follows_the_steps() {
    let b = bench();
    let first = "echo 1 > a.txt; rm -r src/deep; ln -s docs/guide.md link; mkdir -p 'n w'; echo x > 'n w/é'";
    b.step(1, &[], first).await;
    b.step(
        2,
        &[1],
        "rm a.txt 'n w/é'; mkdir a.txt; echo in > a.txt/in; rm link",
    )
    .await;
    b.step(3, &[], "rm -r docs; echo file > docs").await;
    let (s, mut ask) = reader(&b, Some(1)).await;
    assert_eq!(ask("a.txt").await, "1|");
    assert_eq!(moves(s.go(Some(1)).await.unwrap()), [""; 0]);

    let two = moves(s.go(Some(2)).await.unwrap());
    let want = [
        "Deleted a.txt None",
        "Deleted link None",
        "Deleted n w/é None",
        "Added a.txt/in Some(\"in\\n\")",
    ];
    assert_eq!(two, want);
    assert_eq!(ask("a.txt/in").await, "in|");
    assert!(ask("n w/é").await.contains("No such file"));

    s.go(None).await.unwrap().unwrap();
    assert_eq!(ask("a.txt").await, "one|two|three|");
    assert_eq!(ask("src/deep/x").await, "x|");
    assert!(ask("link").await.contains("No such file"));

    let three = moves(s.go(Some(3)).await.unwrap());
    let want = ["Deleted docs/guide.md None", "Added docs Some(\"file\\n\")"];
    assert_eq!(three, want);
    assert_eq!(ask("docs").await, "file|");

    s.go(Some(1)).await.unwrap().unwrap();
    assert_eq!(ask("docs/guide.md").await, "guide|");
    assert_eq!(ask("link").await, "guide|");
    assert_eq!(ask("n w/é").await, "x|");
    assert_eq!(ask("a.txt").await, "1|");
    assert!(ask("src/deep/x").await.contains("No such file"));

    // An open layer, again and again.
    b.layers.begin(4, &[1]).await.unwrap();
    for text in ["p", "q"] {
        b.layers.write(4, "a.txt", text.as_bytes()).await.unwrap();
        let moved = moves(s.go(Some(4)).await.unwrap());
        assert_eq!(moved, [format!("Modified a.txt Some({text:?})")]);
        assert_eq!(ask("a.txt").await, text);
    }
    assert_eq!(moves(s.go(Some(4)).await.unwrap()), [""; 0]);
    assert_eq!(b.real_text("a.txt").unwrap(), "one\ntwo\nthree\n");
    s.stop().await;
}

#[tokio::test]
async fn a_service_sees_what_the_user_changes() {
    let b = bench();
    b.step(1, &[], "echo agent > a.txt").await;
    let (s, mut ask) = reader(&b, Some(1)).await;
    ask("docs/guide.md").await;
    fs::write(b.real("new"), "new").unwrap();
    fs::write(b.real("guide"), "mine").unwrap();
    fs::rename(b.real("guide"), b.real("docs/guide.md")).unwrap();
    fs::remove_file(b.real("src/main.rs")).unwrap();
    fs::write(b.real("a.txt"), "hidden by the agent").unwrap();
    let mut moved = moves(s.go(Some(1)).await.unwrap());
    moved.sort();
    let want = [
        "Added new Some(\"new\")",
        "Deleted src/main.rs None",
        "Modified docs/guide.md Some(\"mine\")",
    ];
    assert_eq!(moved, want);
    assert_eq!(ask("docs/guide.md").await, "mine");
    assert_eq!(ask("new").await, "new");
    assert!(ask("src/main.rs").await.contains("No such file"));
    assert_eq!(ask("a.txt").await, "agent|");
    assert_eq!(moves(s.go(Some(1)).await.unwrap()), [""; 0]);
}

#[tokio::test]
async fn a_service_leaves_nothing_behind() {
    let b = bench();
    b.step(1, &[], "echo 1 > a.txt").await;
    let alive = |mark: &str| {
        let out = std::process::Command::new("pgrep")
            .args(["-f", mark])
            .output();
        !out.unwrap().stdout.is_empty()
    };
    let services = b.temp.path().join("data/services");
    let left = || fs::read_dir(&services).unwrap().count();
    let gone = async |mark: &str| {
        for _ in 0..100 {
            if !alive(mark) && left() == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{mark} lives on, {} folders", left());
    };
    let start = async |secs: &str| {
        let command = format!("(setsid sleep {secs} &) ; echo out > made; sleep {secs}");
        let s = b
            .layers
            .serve(Some(1), &command, Limits::default())
            .await
            .unwrap();
        for _ in 0..200 {
            if alive(&format!("^sleep {secs}")) {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("did not start");
    };
    start("98761").await.stop().await;
    assert_eq!(left(), 0);
    gone("^sleep 98761").await;
    drop(start("98762").await);
    gone("^sleep 98762").await;

    // An apply comes first, and the next service sees the same step.
    let s = start("98763").await;
    b.layers.apply(1).await.unwrap();
    assert!(s.has_ended() && s.why().is_empty() && !alive("^sleep 98763"));
    assert!(s.go(None).await.is_err());
    let (_s, mut ask) = reader(&b, None).await;
    assert_eq!(ask("a.txt").await, "one|two|three|");
    assert_eq!(b.real_text("made"), None);

    // It says how it ended by itself, also when it did at once.
    let s = b
        .layers
        .serve(None, "exit 3", Limits::default())
        .await
        .unwrap();
    s.ended().await;
    assert!(s.why().contains("exit code 3"), "{}", s.why());
}

#[tokio::test]
async fn a_service_gives_up_on_huge_changes() {
    let b = bench();
    b.step(
        1,
        &[],
        "mkdir many target; for i in $(seq 500); do echo $i > many/$i; done",
    )
    .await;
    let (s, _) = reader(&b, None).await;
    assert!(s.go(Some(1)).await.unwrap().is_none());
    assert!(s.go(None).await.is_err());
    let (s, mut ask) = reader(&b, Some(1)).await;
    assert_eq!(ask("many/7").await, "7|");
    // Build output is no change.
    let build = "for i in $(seq 500); do echo $i > target/$i; done; touch target/CACHEDIR.TAG; echo 2 > a.txt";
    b.step(2, &[1], build).await;
    assert_eq!(moves(s.go(Some(2)).await.unwrap()).len(), 1);
}

#[tokio::test]
async fn looking_on_does_not_count_as_reading() {
    let b = bench();
    b.layers.begin(1, &[]).await.unwrap();
    b.layers.read(1, "a.txt").await.unwrap();
    fs::write(b.real("a.txt"), "the user was here").unwrap();
    let data = b.layers.peek(Some(1), Path::new("a.txt")).await.unwrap();
    assert_eq!(data.unwrap(), b"the user was here");
    b.layers.write(1, "a.txt", b"agent").await.unwrap();
    b.layers.commit(1).await.unwrap();
    let plan = b.layers.plan_apply(1).await.unwrap();
    assert_eq!(plan.conflicts, [Path::new("a.txt")]);
}

// ---------------------------------------------------------------- edits of the user in files of the agent

const LINES: &str = "one\ntwo\nthree\nfour\nfive\nsix\n";

fn edited(from: &str, to: &str) -> String {
    let new = LINES.replace(from, to);
    assert_ne!(new, LINES);
    new
}

#[tokio::test]
async fn edits_in_other_places_are_merged() {
    let b = bench();
    fs::write(b.real("a.txt"), LINES).unwrap();
    b.step(1, &[], "sed -i s/five/5/ a.txt; echo new > new.txt")
        .await;
    let mine = edited("one\n", "one\nmine\n");
    fs::write(b.real("a.txt"), &mine).unwrap();
    let plan = b.layers.plan_apply(1).await.unwrap();
    assert_eq!(plan.conflicts, Vec::<PathBuf>::new());
    assert_eq!(
        brief(&plan.changes),
        [("a.txt", Modified, 1, 1), ("new.txt", Added, 1, 0)]
    );
    assert_eq!(plan.skipped, [("a.txt".into(), yours::STAYS.to_string())]);
    // What will be copied, and not that the user's line goes.
    let diff = b.layers.diff(1, true).await.unwrap();
    assert!(diff.contains("+5") && !diff.contains("-mine"), "{diff}");
    let id = b.layers.apply(1).await.unwrap();
    assert_eq!(b.real_text("a.txt").unwrap(), mine.replace("five", "5"));
    // The agent does not know of the line, so it is still the user's when the next step is applied.
    b.layers.begin(2, &[1]).await.unwrap();
    assert_eq!(b.text(2, "a.txt").await.unwrap(), mine.replace("five", "5"));
    b.sh(2, "sed -i s/six/6/ a.txt").await;
    let changes = b.layers.commit(2).await.unwrap();
    assert_eq!(brief(&changes), [("a.txt", Modified, 1, 1)]);
    let next = b.layers.apply(2).await.unwrap();
    let both = mine.replace("five", "5").replace("six", "6");
    assert_eq!(b.real_text("a.txt").unwrap(), both);
    // Also when the older step is applied again, or one that never heard of it.
    b.layers.apply(1).await.unwrap();
    assert_eq!(b.real_text("a.txt").unwrap(), mine.replace("five", "5"));
    b.layers.unapply("3").await.unwrap();
    b.layers.unapply(&next).await.unwrap();
    b.layers.unapply(&id).await.unwrap();
    assert_eq!(b.real_text("a.txt").unwrap(), mine);
}

#[tokio::test]
async fn the_agent_sees_what_the_user_changed() {
    let mut b = bench();
    fs::write(b.real("a.txt"), LINES).unwrap();
    fs::create_dir_all(b.real("d/e")).unwrap();
    fs::write(b.real("d/e/f"), LINES).unwrap();
    b.step(1, &[], "sed -i s/five/5/ a.txt d/e/f").await;
    let mine = edited("one\n", "one\nmine\n");
    fs::write(b.real("a.txt"), &mine).unwrap();
    fs::write(b.real("d/e/f"), &mine).unwrap();
    let both = mine.replace("five", "5");
    b.layers.begin(2, &[1]).await.unwrap();
    assert_eq!(b.sh(2, "cat d/e/f").await, both);
    assert_eq!(b.text(2, "a.txt").await.unwrap(), both);
    b.sh(2, "echo x > other").await;
    // Those edits are not the work of this step.
    let changes = b.layers.commit(2).await.unwrap();
    assert_eq!(brief(&changes), [("other", Added, 1, 0)]);
    assert!(!b.layers.diff(2, false).await.unwrap().contains("mine"));
    // The step before does not change.
    assert!(!b.text(1, "a.txt").await.unwrap().contains("mine"));
    b.layers = reopen(&b.temp);
    let plan = b.layers.plan_apply(2).await.unwrap();
    assert_eq!((plan.conflicts.len(), plan.changes.len()), (0, 3));
    // A second edit, and the first taken back.
    fs::write(b.real("a.txt"), edited("three", "drei")).unwrap();
    b.layers.begin(3, &[1, 2]).await.unwrap();
    let want = edited("three", "drei").replace("five", "5");
    assert_eq!(b.text(3, "a.txt").await.unwrap(), want);
    b.layers
        .write(3, "a.txt", want.replace("six", "6").as_bytes())
        .await
        .unwrap();
    let changes = b.layers.commit(3).await.unwrap();
    assert_eq!(brief(&changes), [("a.txt", Modified, 1, 1)]);
    b.layers.apply(3).await.unwrap();
    assert_eq!(b.real_text("a.txt").unwrap(), want.replace("six", "6"));
    assert_eq!(b.real_text("d/e/f").unwrap(), both);
}

#[tokio::test]
async fn an_edit_that_the_agent_writes_over_unseen_is_a_conflict() {
    let b = bench();
    fs::write(b.real("a.txt"), LINES).unwrap();
    b.step(1, &[], "sed -i s/five/5/ a.txt").await;
    b.layers.apply(1).await.unwrap();
    let mine = edited("one\n", "one\nmine\n").replace("five", "5");
    fs::write(b.real("a.txt"), &mine).unwrap();
    // It is in the copy, but the command does not look.
    b.step(2, &[1], "echo all new > a.txt").await;
    assert_eq!(
        b.layers.plan_apply(2).await.unwrap().conflicts,
        [PathBuf::from("a.txt")]
    );
    // Whoever has read it may change it.
    b.layers.begin(3, &[1]).await.unwrap();
    assert_eq!(b.text(3, "a.txt").await.unwrap(), mine);
    b.layers
        .write(3, "a.txt", mine.replace("mine", "yours").as_bytes())
        .await
        .unwrap();
    b.layers.commit(3).await.unwrap();
    b.layers.apply(3).await.unwrap();
    assert!(b.real_text("a.txt").unwrap().contains("yours"));
}

#[tokio::test]
async fn a_conflict_is_over_once_the_agent_has_both() {
    let b = bench();
    fs::write(b.real("a.txt"), LINES).unwrap();
    b.step(1, &[], "sed -i s/three/agent/ a.txt").await;
    fs::write(b.real("a.txt"), edited("three", "mine")).unwrap();
    assert_eq!(
        b.layers.plan_apply(1).await.unwrap().conflicts,
        [PathBuf::from("a.txt")]
    );
    b.layers.begin(2, &[1]).await.unwrap();
    // It cannot go together, so the agent keeps its version.
    assert!(b.text(2, "a.txt").await.unwrap().contains("agent"));
    let both = edited("three", "mine\nagent");
    b.layers.write(2, "a.txt", both.as_bytes()).await.unwrap();
    b.layers.commit(2).await.unwrap();
    let plan = b.layers.plan_apply(2).await.unwrap();
    assert_eq!((plan.conflicts.len(), plan.changes.len()), (0, 1));
    b.layers.apply(2).await.unwrap();
    assert_eq!(b.real_text("a.txt").unwrap(), both);
    // The old step never heard of the user's line, so it would take it away.
    assert_eq!(
        b.layers.plan_apply(1).await.unwrap().conflicts,
        [PathBuf::from("a.txt")]
    );
}

/// Steps, edits and applies in random order. Whatever happens, a line the user wrote goes only when the user takes it out.
#[tokio::test]
async fn no_line_of_the_user_is_ever_lost() {
    let (mut merged, mut refused) = (0, 0);
    for seed in 0..60 {
        let b = bench();
        let start: Vec<String> = (0..12).map(|n| format!("l{n}")).collect();
        let join = |l: &[String]| l.iter().map(|l| format!("{l}\n")).collect::<String>();
        fs::write(b.real("a.txt"), join(&start)).unwrap();
        let mut r = Rng(seed);
        let mut chain = vec![];
        let mut mine: BTreeSet<String> = BTreeSet::new();
        let mut log = vec![];
        for round in 1..=12u32 {
            b.layers.begin(round, &chain).await.unwrap();
            let seen = b.text(round, "a.txt").await.unwrap();
            let mut lines: Vec<String> = seen.lines().map(String::from).collect();
            for k in 0..r.below(3) {
                let at = r.below(lines.len() + 1);
                // The agent leaves alone what it can see to be the user's.
                match r.below(3) {
                    0 if at < lines.len() && !lines[at].starts_with('u') => drop(lines.remove(at)),
                    _ => lines.insert(at, format!("a{round}.{k}")),
                }
            }
            b.layers
                .write(round, "a.txt", join(&lines).as_bytes())
                .await
                .unwrap();
            log.push(format!("agent {round}: {lines:?}"));
            if r.below(3) == 0 {
                user(&b, &mut r, &mut mine, round, &mut log);
            }
            b.layers.commit(round).await.unwrap();
            chain.push(round);
            if r.below(2) == 0 {
                user(&b, &mut r, &mut mine, round + 100, &mut log);
            }
            if r.below(2) == 0 {
                let at = chain[r.below(chain.len())];
                let before = b.real_text("a.txt").unwrap();
                match b.layers.apply(at).await {
                    Ok(id) => {
                        let now = b.real_text("a.txt").unwrap();
                        log.push(format!("applied {at}: {now:?}"));
                        for line in &mine {
                            assert!(
                                now.lines().any(|l| l == line),
                                "seed {seed} lost {line}\n{}",
                                log.join("\n")
                            );
                        }
                        merged += usize::from(!mine.is_empty());
                        if r.below(3) == 0 {
                            b.layers.unapply(&id).await.unwrap();
                            assert_eq!(b.real_text("a.txt").unwrap(), before);
                            log.push("taken back".into());
                        }
                    }
                    Err(_) => {
                        refused += 1;
                        assert_eq!(b.real_text("a.txt").unwrap(), before);
                    }
                }
            }
        }
    }
    assert!(merged > 60 && refused > 20, "{merged} {refused}");
}

fn user(b: &Bench, r: &mut Rng, mine: &mut BTreeSet<String>, n: u32, log: &mut Vec<String>) {
    let text = b.real_text("a.txt").unwrap();
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let at = r.below(lines.len() + 1);
    if r.below(4) == 0 && at < lines.len() {
        mine.remove(&lines.remove(at));
    } else {
        let line = format!("u{n}");
        mine.insert(line.clone());
        lines.insert(at, line);
    }
    log.push(format!("user: {lines:?}"));
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    fs::write(b.real("a.txt"), text).unwrap();
}

// ---------------------------------------------------------------- full disks and damaged notes

#[tokio::test(flavor = "multi_thread")]
async fn a_step_that_fills_the_disk_leaves_nothing_behind() {
    let mut b = bench();
    let disk = 30 << 20;
    with(
        &mut b,
        Limits {
            disk,
            ..Limits::default()
        },
    );
    b.step(1, &[], "echo good > good.txt").await;
    b.layers.begin(2, &[1]).await.unwrap();
    // Over before anybody looks.
    let out = b
        .exec(2, "head -c 60M /dev/zero > big; echo done", 20, false)
        .await;
    assert!(out.code.is_none(), "{out:?}");
    assert!(
        out.output.contains("most of it big") && out.output.contains("thrown away"),
        "{out:?}"
    );
    let error = b.layers.commit(2).await.unwrap_err().to_string();
    assert!(error.contains("filled the disk"), "{error}");
    b.layers.abandon(2).await.unwrap();
    assert!(!b.temp.path().join("data/layers/2").exists());
    b.step(3, &[1], "echo more > more.txt").await;
    b.layers.apply(3).await.unwrap();
    assert_eq!(b.real_text("good.txt").unwrap(), "good\n");
}

#[tokio::test]
async fn a_damaged_note_costs_no_files() {
    let mut b = bench();
    b.step(1, &[], "echo x > a.txt; mkdir d; echo n > d/n")
        .await;
    b.step(2, &[1], "echo y > b.txt").await;
    b.step(3, &[1, 2], "echo z >> a.txt").await;
    let note = |n: u32| b.temp.path().join(format!("data/layers/{n}/meta.json"));
    let notes = [note(1), note(3)];
    for path in &notes {
        fs::write(path, "").unwrap();
    }
    b.layers = reopen(&b.temp);
    // Nobody stands on the last one, so what is below it is not known before somebody says it.
    let error = b.layers.plan_apply(3).await.unwrap_err().to_string();
    assert!(
        error.contains("damaged") && error.contains("go back"),
        "{error}"
    );
    b.layers.begin(4, &[1, 2, 3]).await.unwrap();
    assert_eq!(b.sh(4, "cat a.txt d/n b.txt").await, "x\nz\nn\ny\n");
    b.layers.abandon(4).await.unwrap();
    let plan = b.layers.plan_apply(3).await.unwrap();
    assert_eq!(
        (plan.conflicts.len(), plan.changes.len()),
        (0, 3),
        "{plan:?}"
    );
    fs::write(b.real("a.txt"), "user\n").unwrap();
    assert_eq!(
        b.layers.plan_apply(3).await.unwrap().conflicts,
        [PathBuf::from("a.txt")]
    );
}

// ---------------------------------------------------------------- what a command finds

fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@t",
            "-c",
            "protocol.file.allow=always",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?} {out:?}");
}

/// A session in `project`, both below `temp`.
fn session(temp: &TempDir, project: &str) -> Bench2 {
    let at = |s: &str| temp.path().join(s);
    let data = at(&format!("data-{}", project.replace('/', "-")));
    let opts = Options::default();
    let layers = Layers::open_as(&at(project), &data, opts, &at("home"), vars()).unwrap();
    Bench2(layers)
}

struct Bench2(Layers);

impl Bench2 {
    async fn sh(&self, layer: LayerId, command: &str) -> String {
        let (out, _) = mpsc::channel(1);
        let cmd = Exec {
            command: command.into(),
            timeout_secs: 30,
            network: false,
        };
        let done = self.0.exec(layer, cmd, out, CancellationToken::new()).await;
        let done = done.unwrap();
        assert_eq!(done.code, Some(0), "{command}: {}", done.output);
        done.output
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn git_works_where_the_repository_is_elsewhere() {
    let temp = tempfile::tempdir().unwrap();
    let at = |s: &str| temp.path().join(s);
    for dir in ["home", "main/pkg/src", "main/other"] {
        fs::create_dir_all(at(dir)).unwrap();
    }
    for file in ["main/top.txt", "main/pkg/src/a.txt", "main/other/it's.txt"] {
        fs::write(at(file), "one\n").unwrap();
    }
    git(&at("main"), &["init", "-q", "-b", "main"]);
    git(&at("main"), &["add", "."]);
    git(&at("main"), &["commit", "-qm", "first"]);
    git(
        &at("main"),
        &["worktree", "add", "-q", "../wt", "-b", "feat"],
    );
    fs::create_dir(at("super")).unwrap();
    git(&at("super"), &["init", "-q"]);
    let url = at("main").display().to_string();
    git(&at("super"), &["submodule", "--quiet", "add", &url, "sub"]);
    fs::write(
        at("home/.gitconfig"),
        "[user]\nname = Ann \\\"A\\\" B\nemail = a@b.c\n[core]\npager = nope\n",
    )
    .unwrap();

    for (project, file) in [
        ("wt", "top.txt"),
        ("super/sub", "top.txt"),
        ("main/pkg", "src/a.txt"),
    ] {
        let s = session(&temp, project);
        s.0.begin(1, &[]).await.unwrap();
        assert_eq!(s.sh(1, "git status --porcelain").await, "", "{project}");
        let look = format!(
            "echo two >> {file}; git diff -- {file} | tail -1; git status --porcelain; git log --format=%s"
        );
        let out = s.sh(1, &look).await;
        assert!(
            out.starts_with("+two\n M ") && out.ends_with("first\n"),
            "{project}: {out}"
        );
        assert!(
            s.sh(1, &format!("git blame {file}"))
                .await
                .contains("Not Committed")
        );
        // It has the user's name, and what it commits stays in its copy, from step to step.
        let commit = "git commit -qam second && git log -1 --format='%an %ae'";
        assert_eq!(s.sh(1, commit).await, "Ann \"A\" B a@b.c\n", "{project}");
        let changes = s.0.commit(1).await.unwrap();
        assert_eq!(changes.len(), 1, "{project}: {changes:?}");
        s.0.begin(2, &[1]).await.unwrap();
        let out = s.sh(2, "git log --format=%s; git status --porcelain").await;
        assert_eq!(out, "second\nfirst\n", "{project}");
        s.0.begin(3, &[]).await.unwrap();
        assert_eq!(s.sh(3, "git log --format=%s").await, "first\n");
        // The rest of the repository is not shown.
        if project == "main/pkg" {
            assert_eq!(s.sh(3, "ls -A ..").await, ".git\npkg\n");
        }
        git(&at(project), &["diff", "--quiet"]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_cannot_name_any_folder_as_its_repository() {
    let temp = tempfile::tempdir().unwrap();
    let at = |s: &str| temp.path().join(s);
    for dir in ["home/private/objects", "p"] {
        fs::create_dir_all(at(dir)).unwrap();
    }
    fs::write(at("home/private/HEAD"), "TOPSECRET").unwrap();
    fs::write(at("home/private/config"), "worktree = /elsewhere\n").unwrap();
    let private = at("home/private").display().to_string();
    fs::write(at("p/.git"), format!("gitdir: {private}\n")).unwrap();
    let s = session(&temp, "p");
    s.0.begin(1, &[]).await.unwrap();
    assert_eq!(
        s.sh(1, &format!("ls {private} 2>&1 | grep -c 'No such'"))
            .await,
        "1\n"
    );
    // Nor does one in the home folder count for what is in there.
    fs::create_dir_all(at("home/work")).unwrap();
    git(&at("home"), &["init", "-q"]);
    let s = session(&temp, "home/work");
    assert!(s.0.inner.sandbox.git.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_behind_a_link_is_there_by_both_names() {
    let temp = tempfile::tempdir().unwrap();
    let at = |s: &str| temp.path().canonicalize().unwrap().join(s);
    fs::create_dir_all(at("real/sub")).unwrap();
    fs::create_dir(at("home")).unwrap();
    fs::write(at("real/sub/f"), "text\n").unwrap();
    symlink("real", at("link")).unwrap();
    symlink(at("real/sub"), at("home/short")).unwrap();
    for given in ["link/sub", "home/short", "real/sub"] {
        let given = at(given);
        let mut vars = vars();
        vars.retain(|v| v.0 != "PWD");
        // Once by the path itself, and once only by the folder the shell is in.
        for project in [given.clone(), at("real/sub")] {
            vars.push(("PWD".into(), given.clone().into()));
            let data = tempfile::tempdir().unwrap();
            let layers = Layers::open_as(
                &project,
                data.path(),
                Options::default(),
                &at("home"),
                vars.clone(),
            );
            let s = Bench2(layers.unwrap());
            s.0.begin(1, &[]).await.unwrap();
            let file = given.join("f").display().to_string();
            assert_eq!(
                s.sh(1, &format!("cat {file}; echo more >> {file}; cat f"))
                    .await,
                "text\ntext\nmore\n"
            );
            let read = s.0.read(1, &file).await.unwrap().unwrap();
            assert_eq!(read, b"text\nmore\n");
            assert_eq!(s.0.commit(1).await.unwrap().len(), 1);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn programs_behind_links_are_shown_or_named() {
    let temp = tempfile::tempdir().unwrap();
    let at = |s: &str| temp.path().join(s);
    let program = |path: &str| {
        fs::create_dir_all(at(path).parent().unwrap()).unwrap();
        fs::write(at(path), "#!/bin/sh\necho it works\n").unwrap();
        fs::set_permissions(at(path), PermissionsExt::from_mode(0o755)).unwrap();
    };
    for path in [
        "home/.local/opt/node/lib/npm/cli",
        "home/.local/opt/node/bin/node",
        "home/Projects/mine/target/tool",
        "home/apps/rare/bin/rare",
        "p/x",
    ] {
        program(path);
    }
    fs::write(at("home/Projects/mine/target/notes"), "private").unwrap();
    symlink("../lib/npm/cli", at("home/.local/opt/node/bin/npm")).unwrap();
    fs::create_dir_all(at("home/.local/bin")).unwrap();
    for (name, to) in [
        ("node", "../opt/node/bin/node"),
        ("npm", "../opt/node/bin/npm"),
        ("tool", "../../Projects/mine/target/tool"),
        ("gone", "../nowhere"),
    ] {
        symlink(to, at("home/.local/bin").join(name)).unwrap();
    }
    let mut vars = vars();
    let path = format!(
        "{0}/.local/bin:{0}/apps/rare/bin:/usr/bin:/bin",
        at("home").display()
    );
    vars.retain(|v| v.0 != "PATH");
    vars.push(("PATH".into(), path.into()));
    let layers = Layers::open_as(&at("p"), &at("data"), Options::default(), &at("home"), vars);
    let s = Bench2(layers.unwrap());
    s.0.begin(1, &[]).await.unwrap();
    assert_eq!(s.sh(1, "node; npm; tool").await, "it works\n".repeat(3));
    let notes = at("home/Projects/mine/target");
    assert_eq!(s.sh(1, &format!("ls {}", notes.display())).await, "tool\n");
    let (out, _) = mpsc::channel(1);
    let cmd = Exec {
        command: "rare --version".into(),
        timeout_secs: 9,
        network: false,
    };
    let done =
        s.0.exec(1, cmd, out, CancellationToken::new())
            .await
            .unwrap();
    assert_eq!(done.code, Some(127));
    let want = format!("expose = [\"{}\"]", at("home/apps/rare").display());
    assert!(done.output.contains(&want), "{}", done.output);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_temporary_folder_goes_along_with_the_steps() {
    let b = bench();
    b.step(
        1,
        &[],
        "echo one > /tmp/note; mkdir /tmp/d; stat -c %a /tmp > mode",
    )
    .await;
    assert_eq!(b.text(1, "mode").await.unwrap(), "1777\n");
    b.step(2, &[1], "cat /tmp/note > seen; echo two > /tmp/note")
        .await;
    b.step(3, &[1], "cat /tmp/note > seen").await;
    assert_eq!(b.text(2, "seen").await.unwrap(), "one\n");
    assert_eq!(b.text(3, "seen").await.unwrap(), "one\n");
    b.step(4, &[1, 2], "cat /tmp/note > seen").await;
    assert_eq!(b.text(4, "seen").await.unwrap(), "two\n");
    b.layers.begin(5, &[]).await.unwrap();
    assert_eq!(b.sh(5, "ls /tmp | grep note || echo none").await, "none\n");
}
