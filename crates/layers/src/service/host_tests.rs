//! A shell as the guest, which does what it is told and is compared with what the layers say.

use super::*;
use rw_core::{Exec, Files};
use tempfile::TempDir;
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;

struct Bench {
    temp: TempDir,
    layers: Layers,
    host: Host,
    from: BufReader<ChildStdout>,
    chain: Vec<LayerId>,
}

const LIST: &str = r#"find . -mindepth 1 | sort | while IFS= read -r f; do
  if [ -L "$f" ]; then echo "$f -> $(readlink "$f")"
  elif [ -d "$f" ]; then echo "$f/ $(stat -c %a "$f")"
  else echo "$f $(stat -c %a "$f") $(cat "$f")"; fi; done"#;

async fn bench(stay: impl FnOnce(&Path) -> Stay) -> Bench {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let project = base.join("it's a prôject");
    std::fs::create_dir_all(project.join("d/e")).unwrap();
    for (path, text) in [("a", "1"), ("b", "2"), ("d/c", "3"), ("d/e/f", "4")] {
        std::fs::write(project.join(path), text).unwrap();
    }
    let layers = Layers::open(&project, &base.join("data"), crate::Options::default()).unwrap();
    let stay = Stay {
        command: vec!["/bin/sh".into()],
        ..stay(&base)
    };
    let mut host = layers.host(&[], stay).await.unwrap();
    let from = BufReader::new(host.stdout.take().unwrap());
    Bench {
        temp,
        layers,
        host,
        from,
        chain: vec![],
    }
}

impl Bench {
    /// What the commands print.
    async fn tell(&mut self, commands: &str) -> String {
        let text = format!("{commands}\necho; echo =end=\n");
        self.host
            .stdin
            .as_mut()
            .unwrap()
            .write_all(text.as_bytes())
            .await
            .unwrap();
        let mut out = String::new();
        loop {
            let mut line = String::new();
            let n = self.from.read_line(&mut line).await.unwrap();
            assert!(
                n > 0,
                "it ended: {} {}",
                self.host.why(),
                self.errors().await
            );
            if line == "=end=\n" {
                return out.trim_end().into();
            }
            out += &line;
        }
    }

    async fn errors(&mut self) -> String {
        let mut text = String::new();
        if let Some(mut from) = self.host.stderr.take() {
            let _ = timeout(Duration::from_secs(1), from.read_to_string(&mut text)).await;
        }
        text
    }

    async fn keep(&mut self) -> Option<Vec<Change>> {
        let layer = self.layers.next_layer().unwrap();
        let (changes, missed) = self.host.keep(layer).await.unwrap()?;
        assert!(missed.is_empty(), "{missed:?}");
        self.chain.push(layer);
        Some(changes)
    }

    /// The files of the project at the end of the chain, as a command there sees them.
    async fn list(&self) -> String {
        let layer = 1_000_000 + self.layers.next_layer().unwrap();
        self.layers.begin(layer, &self.chain).await.unwrap();
        let (tx, _rx) = mpsc::channel(1);
        let command = Exec {
            command: LIST.into(),
            timeout_secs: 20,
            network: false,
        };
        let done = self
            .layers
            .exec(layer, command, tx, CancellationToken::new())
            .await;
        self.layers.abandon(layer).await.unwrap();
        crate::fsx::remove(&self.layers.inner.dir(layer)).unwrap();
        done.unwrap().output.trim_end().into()
    }
}

/// Small and always the same for one seed.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }

    fn path(&mut self) -> String {
        let names = ["a", "b", "d", "e", "x y"];
        let deep = 1 + self.roll(3);
        let parts: Vec<&str> = (0..deep).map(|_| names[self.roll(5) as usize]).collect();
        parts.join("/")
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn layers_show_what_the_program_sees_whatever_it_does() {
    for seed in 1..=3 {
        let mut b = bench(|_| Stay::default()).await;
        let mut dice = Dice(0x9E37_79B9_7F4A_7C15_u64.wrapping_mul(seed));
        let mut told = vec![];
        for round in 0..15 {
            let mut commands = String::new();
            for _ in 0..1 + dice.roll(4) {
                let (p, q, n) = (dice.path(), dice.path(), dice.roll(100));
                let line = match dice.roll(10) {
                    0..=2 => format!("mkdir -p \"$(dirname '{p}')\"; echo {n} > '{p}'"),
                    3 => format!("rm -rf '{p}'"),
                    4 => format!("rm -rf '{p}'; mkdir -p '{p}'"),
                    5 => format!("mv '{p}' '{q}'"),
                    6 => format!("ln -sfn '{q}' '{p}'"),
                    7 => format!(
                        "[ -L '{p}' ] || chmod {} '{p}'",
                        ["700", "755", "750"][dice.roll(3) as usize]
                    ),
                    8 => format!("[ -d '{p}' ] && rm -rf '{p}' && echo {n} > '{p}'"),
                    _ => format!("cp -r '{p}' '{q}'"),
                };
                commands += &format!("( {line} ) 2>/dev/null\n");
            }
            told.push(commands.clone());
            b.tell(&commands).await;
            let changes = b.keep().await;
            let (theirs, ours) = (b.tell(LIST).await, b.list().await);
            assert_eq!(
                theirs,
                ours,
                "seed {seed}, round {round}:\n{}",
                told.join("--\n")
            );
            if changes.is_some() {
                assert!(b.keep().await.is_none(), "nothing happened since");
            }
        }
        b.host.stop().await;
        assert!(!b.host.dir.exists());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn own_files_are_real_and_locked_ones_are_not_changed() {
    let mut b = bench(|base| {
        std::fs::create_dir_all(base.join("home/.claude/skills")).unwrap();
        std::fs::write(base.join("home/.claude/settings.json"), "{}").unwrap();
        std::fs::write(base.join("home/.claude.json"), "1").unwrap();
        Stay {
            own: vec![base.join("home/.claude"), base.join("home/.claude.json")],
            seen: vec![
                base.join("home/.claude/settings.json"),
                base.join("home/.claude/skills"),
            ],
            env: vec![("SECRET_KEY".into(), "it's 'secret'\n!".into())],
            network: true,
            ..Stay::default()
        }
    })
    .await;
    let home = b.temp.path().canonicalize().unwrap().join("home");
    let at = home.display();
    let said = b
        .tell(&format!(
            "echo token > {at}/.claude/new; echo 2 > {at}/.claude.json\n\
             (echo x > {at}/.claude/settings.json) 2>/dev/null || echo locked\n\
             (echo x > {at}/.claude/skills/s) 2>/dev/null || echo locked\n\
             (rm -f {at}/.claude/settings.json) 2>/dev/null || echo locked\n\
             echo \"$SECRET_KEY\"\n\
             tr '\\0' ' ' < /proc/1/cmdline | grep -c secret; [ -e ~/.ssh ] || echo no keys"
        ))
        .await;
    assert_eq!(said, "locked\nlocked\nlocked\nit's 'secret'\n!\n0\nno keys");
    let read = |p: &str| std::fs::read_to_string(home.join(p)).unwrap();
    assert_eq!(
        (read(".claude/new"), read(".claude.json")),
        ("token\n".into(), "2\n".into())
    );
    assert_eq!(read(".claude/settings.json"), "{}");
    assert!(b.keep().await.is_none(), "nothing of it is in a step");
    // Nor can anybody else on this machine see the key.
    for entry in std::fs::read_dir("/proc").unwrap().flatten() {
        let line = std::fs::read(entry.path().join("cmdline")).unwrap_or_default();
        assert!(!String::from_utf8_lossy(&line).contains("it's 'secret'"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_it_does_aside_is_for_itself_alone() {
    let mut b = bench(|base| {
        std::fs::create_dir_all(base.join("tool/deep")).unwrap();
        std::fs::create_dir_all(base.join("tool/fixed")).unwrap();
        std::fs::write(base.join("tool/deep/db"), "old").unwrap();
        std::fs::write(base.join("tool/key"), "key").unwrap();
        chmod(&base.join("tool"), 0o700).unwrap();
        Stay {
            aside: vec![base.join("tool")],
            seen: vec![base.join("tool/fixed")],
            ..Stay::default()
        }
    })
    .await;
    let tool = b.temp.path().canonicalize().unwrap().join("tool");
    let said = b
        .tell(&format!(
            "cd {}; stat -c %a .; cat deep/db; echo new > deep/db; cat deep/db; rm key; ls\n\
             mv deep elsewhere; ls elsewhere; (echo x > fixed/x) 2>/dev/null || echo locked",
            tool.display()
        ))
        .await;
    assert_eq!(said, "700\noldnew\ndeep\nfixed\ndb\nlocked");
    assert!(b.keep().await.is_none(), "nothing of it is in a step");
    b.host.stop().await;
    let read = |p: &str| std::fs::read_to_string(tool.join(p)).unwrap();
    assert_eq!((read("deep/db"), read("key")), ("old".into(), "key".into()));
    assert!(!tool.join("elsewhere").exists() && !b.host.dir.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guest_cannot_get_the_project_or_the_session_as_its_own() {
    let b = bench(|_| Stay::default()).await;
    let base = b.temp.path().canonicalize().unwrap();
    for own in [
        base.clone(),
        base.join("it's a prôject/d"),
        base.join("data"),
        "relative".into(),
        base.join("missing"),
    ] {
        for aside in [false, true] {
            let mut stay = Stay {
                command: vec!["true".into()],
                ..Stay::default()
            };
            match aside {
                true => stay.aside.push(own.clone()),
                false => stay.own.push(own.clone()),
            }
            assert!(b.layers.host(&[], stay).await.is_err(), "{}", own.display());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn it_works_on_a_step_and_its_end_loses_nothing() {
    let mut b = bench(|_| Stay::default()).await;
    b.tell("echo 5 > a; rm d/c").await;
    b.keep().await.unwrap();
    let stay = Stay {
        command: vec![
            "/bin/sh".into(),
            "-c".into(),
            "cat a; ls d; echo 6 > new; exit 4".into(),
        ],
        ..Stay::default()
    };
    let mut second = b.layers.host(&b.chain, stay).await.unwrap();
    let mut said = String::new();
    second
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut said)
        .await
        .unwrap();
    assert_eq!(said, "5\ne\n");
    second.running.ended.cancelled().await;
    assert_eq!(second.why(), "it ended with exit code 4");
    let layer = b.layers.next_layer().unwrap();
    let (changes, _) = second.keep(layer).await.unwrap().unwrap();
    assert_eq!(changes[0].path, Path::new("new"));
    second.stop().await;
    assert!(second.keep(layer + 1).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_project_waits_for_a_guest_at_work_and_ends_an_idle_one() {
    let mut b = bench(|_| Stay::default()).await;
    b.tell("echo 5 > a").await;
    b.keep().await.unwrap();
    let hold = b.host.hold().await;
    let refused = b.layers.apply(b.chain[0]).await.unwrap_err();
    assert!(refused.to_string().contains("still running"), "{refused}");
    assert!(!b.host.has_ended());
    b.tell("echo 6 > b").await;
    assert!(b.keep().await.is_some(), "it can be saved meanwhile");
    drop(hold);
    b.layers.apply(b.chain[0]).await.unwrap();
    assert!(b.host.has_ended());
}

#[tokio::test(flavor = "multi_thread")]
async fn unreadable_files_are_named() {
    let mut b = bench(|_| Stay::default()).await;
    b.tell("echo 1 > closed; chmod 000 closed; echo 2 > open; mkfifo pipe")
        .await;
    let (changes, missed) = b.host.keep(1).await.unwrap().unwrap();
    assert_eq!(missed, [PathBuf::from("closed")]);
    assert_eq!(changes.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_it_downloads_is_there_for_the_next_steps() {
    let mut b = bench(|_| Stay::default()).await;
    b.tell("mkdir -p ~/.cache/pkg; echo 1 > ~/.cache/pkg/x")
        .await;
    assert_eq!(
        b.keep().await,
        Some(vec![]),
        "a layer without changes to the project"
    );
    b.layers.begin(50, &b.chain).await.unwrap();
    let (tx, _rx) = mpsc::channel(1);
    let command = Exec {
        command: "cat ~/.cache/pkg/x".into(),
        timeout_secs: 20,
        network: false,
    };
    let done = b
        .layers
        .exec(50, command, tx, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(done.output, "1\n");
}

/// Prints how long things take. Not a test of anything.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn speed() {
    let mut b = bench(|_| Stay::default()).await;
    b.tell("for d in $(seq 100); do mkdir -p m/$d; for f in $(seq 200); do echo $f > m/$d/$f; done; done").await;
    let start = std::time::Instant::now();
    b.keep().await;
    println!("20000 new files: {:?}", start.elapsed());
    b.keep().await;
    for _ in 0..3 {
        b.tell("echo $(date +%N) > one").await;
        let start = std::time::Instant::now();
        b.keep().await.unwrap();
        println!("one file among them: {:?}", start.elapsed());
    }
    let start = std::time::Instant::now();
    b.keep().await;
    println!("nothing: {:?}", start.elapsed());
    let mut b = bench(|_| Stay::default()).await;
    for _ in 0..3 {
        b.tell("echo $(date +%N) > one").await;
        let start = std::time::Instant::now();
        b.keep().await.unwrap();
        println!("one file: {:?}", start.elapsed());
    }
    let start = std::time::Instant::now();
    let stay = Stay {
        command: vec!["true".into()],
        ..Stay::default()
    };
    let mut host = b.layers.host(&b.chain, stay).await.unwrap();
    let mut out = String::new();
    host.stdout
        .take()
        .unwrap()
        .read_to_string(&mut out)
        .await
        .unwrap();
    println!("from start to end of a program: {:?}", start.elapsed());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guest_sees_what_the_user_changed() {
    let mut b = bench(|_| Stay::default()).await;
    let project = b.temp.path().canonicalize().unwrap().join("it's a prôject");
    let (path, lines) = (project.join("d/c"), "1\n2\n3\n4\n5\n");
    std::fs::write(&path, lines).unwrap();
    b.layers.begin(1, &[]).await.unwrap();
    let agent = lines.replace('5', "five");
    b.layers.write(1, "d/c", agent.as_bytes()).await.unwrap();
    b.layers.commit(1).await.unwrap();
    std::fs::write(&path, lines.replace("1\n", "1\nmine\n")).unwrap();
    let both = agent.replace("1\n", "1\nmine\n");

    let command = vec!["/bin/sh".into()];
    let stay = Stay {
        command,
        ..Stay::default()
    };
    b.host = b.layers.host(&[1], stay).await.unwrap();
    b.from = BufReader::new(b.host.stdout.take().unwrap());
    b.chain = vec![1];
    assert_eq!(b.tell("cat d/c").await + "\n", both);
    assert!(b.keep().await.is_none(), "the user's edit is not its work");
    b.tell("echo x > new; sed -i s/3/three/ d/c").await;
    let changes = b.keep().await.unwrap();
    let names: Vec<_> = changes
        .iter()
        .map(|c| (c.path.to_str().unwrap(), c.added))
        .collect();
    assert_eq!(names, [("d/c", 1), ("new", 1)]);
    b.tell("echo y > new").await;
    assert_eq!(b.keep().await.unwrap().len(), 1);
    b.host.stop().await;
    let last = *b.chain.last().unwrap();
    let plan = b.layers.plan_apply(last).await.unwrap();
    assert_eq!(
        (plan.changes.len(), plan.conflicts.len()),
        (2, 0),
        "{plan:?}"
    );
    b.layers.apply(last).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        both.replace('3', "three")
    );
}

/// While a large file is copied, the guest puts a link to a folder of the user in place of one of its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_guest_that_swaps_folders_while_they_are_copied_gets_nothing_from_outside() {
    let mut b = bench(|_| Stay::default()).await;
    let base = b.temp.path().canonicalize().unwrap();
    let outside = base.join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("id"), "TOP SECRET").unwrap();
    b.tell("head -c 120000000 /dev/urandom > 0; mkdir s; echo x > s/id")
        .await;
    for wait in [5, 15, 30, 60, 100] {
        b.tell("touch 0; rm -rf s; mkdir s; echo x > s/id").await;
        let swap = format!(
            "(sleep 0.{wait:03}; mv s old$$; ln -s '{}' s) >/dev/null 2>&1 &",
            outside.display()
        );
        b.tell(&swap).await;
        let layer = b.layers.next_layer().unwrap();
        if let Ok(Some(_)) = b.host.keep(layer).await {
            b.chain.push(layer);
            let got = b.layers.read(layer, "s/id").await.ok().flatten();
            let got = got.unwrap_or_default();
            assert!(!got.starts_with(b"TOP"), "after {wait} ms");
        }
        b.tell("sleep 0.15; rm -rf s old*").await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn folders_nobody_may_read_are_told_even_when_nothing_else_changed() {
    let mut b = bench(|_| Stay::default()).await;
    b.tell("mkdir n; echo 1 > n/f; echo 2 > g").await;
    b.keep().await.unwrap();
    assert!(b.host.unread().is_empty());
    b.tell("chmod 000 .").await;
    let layer = b.layers.next_layer().unwrap();
    let kept = b.host.keep(layer).await;
    assert_eq!(b.host.unread(), [PathBuf::new()], "{kept:?}");
    // What was there before does not count as deleted.
    assert!(matches!(kept, Ok(None)), "{kept:?}");
    b.tell("chmod 755 \"$PWD\"; echo 3 > g").await;
    assert_eq!(b.keep().await.unwrap().len(), 1);
    assert!(b.host.unread().is_empty());
    b.tell("chmod 000 n").await;
    let layer = b.layers.next_layer().unwrap();
    let kept = b.host.keep(layer).await;
    assert_eq!(b.host.unread(), [PathBuf::from("n")], "{kept:?}");
    b.tell("chmod 755 n").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn secrets_in_a_folder_for_reading_are_hidden() {
    let mut b = bench(|base| {
        let docs = base.join("docs");
        std::fs::create_dir_all(docs.join("deep/.ssh")).unwrap();
        for file in [".env", "deep/.ssh/id_x", "deep/cert.p12", "plan"] {
            std::fs::write(docs.join(file), "content").unwrap();
        }
        Stay {
            seen: vec![docs],
            ..Stay::default()
        }
    })
    .await;
    let docs = b.temp.path().canonicalize().unwrap().join("docs");
    let look = format!(
        "cd '{}'; cat .env deep/.ssh/id_x deep/cert.p12 2>/dev/null; echo; cat plan",
        docs.display()
    );
    assert_eq!(b.tell(&look).await.trim(), "content");
}

/// Rewind was killed while a sandbox started, and the half that is left never ends.
#[test]
fn sandboxes_of_a_killed_rewind_are_ended_at_the_next_start() {
    use std::process::Command;
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let start = |dir: &str| {
        let dir = base.join(dir).join("services/1-host-0");
        std::fs::create_dir_all(&dir).unwrap();
        let mut command = Command::new("bwrap");
        command.args(["--ro-bind", "/", "/", "--bind"]);
        command.args([&dir, &dir]).args(["--", "sleep", "60"]);
        command.spawn().unwrap()
    };
    std::fs::create_dir(base.join("project")).unwrap();
    let (mut old, mut other) = (start("data"), start("data2"));
    std::thread::sleep(Duration::from_millis(300));
    let project = base.join("project");
    let _layers = Layers::open(&project, &base.join("data"), Default::default()).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(old.try_wait().unwrap().is_some(), "it still runs");
    assert!(other.try_wait().unwrap().is_none(), "that was not ours");
    other.kill().unwrap();
    other.wait().unwrap();
}

#[test]
fn a_copy_takes_links_as_links_and_waits_for_nothing() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let copy = |from: &str, to: &str| crate::fsx::copy(&base.join(from), &base.join(to));
    std::fs::write(base.join("file"), "text").unwrap();
    std::fs::set_permissions(base.join("file"), std::fs::Permissions::from_mode(0o741)).unwrap();
    crate::fsx::set_time(rustix::fs::CWD, base.join("file"), (1000, 5)).unwrap();
    std::fs::create_dir(base.join("dir")).unwrap();
    std::fs::write(base.join("dir/id"), "secret").unwrap();
    symlink("file", base.join("link")).unwrap();
    symlink("dir", base.join("way")).unwrap();
    rustix::fs::mknodat(
        rustix::fs::CWD,
        base.join("pipe"),
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::RWXU,
        0,
    )
    .unwrap();
    copy("file", "a").unwrap();
    let meta = base.join("a").metadata().unwrap();
    assert_eq!(std::fs::read(base.join("a")).unwrap(), b"text");
    assert_eq!(
        (meta.mode() & 0o7777, meta.mtime(), meta.mtime_nsec()),
        (0o741, 1000, 5)
    );
    copy("link", "b").unwrap();
    assert_eq!(base.join("b").read_link().unwrap(), Path::new("file"));
    for bad in ["pipe", "way/id", "dir", "nothing"] {
        assert!(copy(bad, "c").is_err(), "{bad}");
        assert!(!base.join("c").exists());
    }
}
