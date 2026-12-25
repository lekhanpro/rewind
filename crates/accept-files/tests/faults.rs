//! Things that go wrong half way, calls that overlap, and files made to trip the host side.

use rw_accept_files::*;
use rw_core::{Files, LayerId};
use std::{
    fs,
    os::unix::{
        fs::{PermissionsExt, symlink},
        process::ExitStatusExt,
    },
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

fn no_dirs(mut t: Tree) -> Tree {
    t.retain(|_, n| !matches!(n, Node::Dir { .. }));
    t
}
fn chmod(p: &Path, m: u32) {
    fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
}

// ---------------------------------------------------------------- a process of its own

/// Runs one call on the lab of the parent process, which wants it limited or expects it to crash.
#[test]
fn child() {
    let Some(root) = std::env::var_os("RW_ACCEPT_CHILD") else {
        return;
    };
    let root = Path::new(&root);
    let what = std::env::var("RW_ACCEPT_CALL").unwrap();
    let files = open(&root.join("proj"), &root.join("data")).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let r = rt.block_on(async {
        match what.split_once(' ').unwrap() {
            ("apply", l) => files.apply(l.parse().unwrap()).await,
            ("unapply", id) => files.unapply(id).await.map(|_| "back".into()),
            // Everything the interface asks of a finished layer.
            ("inspect", l) => {
                let l = l.parse::<LayerId>().unwrap();
                files.begin(l + 1, &[l]).await?;
                files.write(l + 1, "x", b"x").await?;
                files.commit(l + 1).await?;
                files.diff(l + 1, true).await?;
                files
                    .plan_apply(l + 1)
                    .await
                    .map(|p| format!("{} changes", p.changes.len()))
            }
            x => panic!("{x:?}"),
        }
    });
    match r {
        Ok(s) => println!("\nRESULT ok {s}"),
        Err(e) => println!("\nRESULT err {e:#}"),
    }
}

/// The lab must have been closed. `Err` holds what the call reported, a crash is a panic here.
fn in_child(lab: &Lab, call: &str, max_file_kb: Option<u32>) -> Result<String, String> {
    assert!(lab.files.is_none());
    // Without the signal, writing beyond the limit fails like on a full disk.
    let limit = max_file_kb.map_or(String::new(), |n| format!("trap '' XFSZ; ulimit -f {n}; "));
    let out = Command::new("bash")
        .arg("-c")
        .arg(format!("{limit}exec \"$0\" --exact child --nocapture"))
        .arg(std::env::current_exe().unwrap())
        .env("RW_ACCEPT_CHILD", &lab.outside)
        .env("RW_ACCEPT_CALL", call)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let s = String::from_utf8_lossy(&out.stdout);
    let e = String::from_utf8_lossy(&out.stderr);
    let r = s.lines().find_map(|l| l.strip_prefix("RESULT "));
    let r = r.unwrap_or_else(|| {
        panic!(
            "{call} crashed, signal {:?}: {}",
            out.status.signal(),
            e.chars().take(600).collect::<String>()
        )
    });
    r.strip_prefix("ok ")
        .map(String::from)
        .ok_or_else(|| r.into())
}

#[tokio::test(flavor = "multi_thread")]
async fn no_room_for_a_new_file() {
    let mut lab = Lab::new(&[("a", "0\n"), ("d/gone", "0\n"), ("m", "0\n"), ("z", "0\n")]);
    let before = disk(&lab.project);
    let l = lab.step(&[], "echo agent > a; rm -r d; head -c 3000000 /dev/zero | tr '\\0' x > m; mkdir n; echo n > n/n; echo agent > z").await;
    let want = no_dirs(lab.view(&[l]).await);
    lab.files = None;
    let r = in_child(&lab, &format!("apply {l}"), Some(1000));
    assert!(
        r.is_err(),
        "a file of 3 MB cannot have been written, yet: {r:?}"
    );
    assert_tree(&before, &disk(&lab.project), "half applied");
    let id = in_child(&lab, &format!("apply {l}"), None).expect("works once there is room");
    assert_tree(&want, &no_dirs(disk(&lab.project)), "applied");
    in_child(&lab, &format!("unapply {id}"), None).unwrap();
    assert_tree(&before, &disk(&lab.project), "unapplied");
}

/// No room to keep the old version means nothing may be overwritten; no room to put it back, nothing taken away.
#[tokio::test(flavor = "multi_thread")]
async fn no_room_for_the_backup() {
    let mut lab = Lab::new(&[
        ("a", "0\n"),
        ("m", &"original\n".repeat(400_000)),
        ("z", "0\n"),
    ]);
    let before = disk(&lab.project);
    let l = lab
        .step(&[], "echo agent > a; echo agent > m; echo agent > z")
        .await;
    lab.files = None;
    let r = in_child(&lab, &format!("apply {l}"), Some(1000));
    match &r {
        Err(_) => assert_tree(&before, &disk(&lab.project), "half applied"),
        // Fine as well if the backup is not a copy, such as a rename or a shared extent.
        Ok(id) => {
            in_child(&lab, &format!("unapply {id}"), None).expect("said it was backed up");
            assert_tree(&before, &disk(&lab.project), "said it was backed up");
        }
    }
    let id = in_child(&lab, &format!("apply {l}"), None).expect("works once there is room");
    let applied = disk(&lab.project);
    if in_child(&lab, &format!("unapply {id}"), Some(1000)).is_err() {
        assert_tree(&applied, &disk(&lab.project), "half unapplied");
        in_child(&lab, &format!("unapply {id}"), None)
            .expect("the backup survives a failed unapply");
    }
    assert_tree(&before, &disk(&lab.project), "unapplied");
}

/// Putting things back must not stop at the first folder it cannot touch.
#[tokio::test(flavor = "multi_thread")]
async fn a_locked_folder_does_not_cost_other_files() {
    let lab = Lab::new(&[("a/f", "0\n"), ("c", "0\n")]);
    let l = lab.step(&[], "rm a/f c; mkdir a/f; echo in > a/f/in").await;
    chmod(&lab.project.join("a"), 0o555);
    let before = disk(&lab.project);
    let r = lab.f().apply(l).await;
    assert!(r.is_err());
    assert_tree(
        &before,
        &disk(&lab.project),
        &format!("half applied after {r:?}"),
    );
}

/// Killed in the middle of one big file: no half file under its name, no litter once it is taken back.
#[tokio::test(flavor = "multi_thread")]
async fn killed_while_writing_a_big_file() {
    let mut lab = Lab::new(&[("a", "0\n"), ("big", "original\n")]);
    let before = disk(&lab.project);
    let l = lab
        .step(&[], "echo agent > a; head -c 600000000 /dev/zero > big")
        .await;
    lab.files = None;
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child"])
        .env("RW_ACCEPT_CHILD", &lab.outside)
        .env("RW_ACCEPT_CALL", format!("apply {l}"))
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut caught = false;
    while !caught && child.try_wait().unwrap().is_none() {
        caught = fs::read_dir(&lab.project)
            .unwrap()
            .flatten()
            .any(|e| e.file_name() != "big" && e.metadata().is_ok_and(|m| m.len() > 1 << 20));
    }
    let _ = child.kill();
    child.wait().unwrap();
    println!("caught midway: {caught}");
    assert!(
        !caught || lab.real("big").as_deref() == Some("original\n"),
        "half a file"
    );
    lab.reopen();
    if disk(&lab.project) != before {
        lab.f().unapply("1").await.expect("a way back");
    }
    assert_tree(&before, &disk(&lab.project), "taken back");
}

/// Random layers, with random folders of the real project locked: all or nothing, both ways.
#[tokio::test(flavor = "multi_thread")]
async fn random_failures_midway() {
    let (mut ok, mut failed, mut back_failed) = (0, 0, 0);
    for seed in 0..60u64 {
        let mut r = Rng(0xfa17 + seed + shift() * 1000);
        let dirs = ["", "a/", "a/b/", "c/", "c/d/", "e/"];
        let names: Vec<String> = (0..24).map(|i| format!("{}f{i}", dirs[i % 6])).collect();
        let lab = Lab::new(
            &names
                .iter()
                .take(18)
                .map(|n| (n.as_str(), "0\n"))
                .collect::<Vec<_>>(),
        );
        let mut cmd = String::from("mkdir -p a/b c/d e; ");
        for _ in 0..3 + r.below(10) {
            let n = r.pick(&names);
            cmd += &match r.below(6) {
                0..3 => format!("rm -rf {n}; echo agent > {n}; "),
                3 => format!("rm -rf {n}; "),
                4 => format!("rm -rf {n}; mkdir {n}; echo in > {n}/in; "),
                _ => format!("rm -rf {n}; ln -s target {n}; "),
            };
        }
        if r.chance(30) {
            cmd += &format!("rm -rf {}; ", r.pick(&["a", "a/b", "c", "e"]));
        }
        let l = lab.step(&[], &cmd).await;
        let want = no_dirs(lab.view(&[l]).await);
        let before = disk(&lab.project);
        let locks: Vec<&str> = (0..1 + r.below(2)).map(|_| *r.pick(&dirs[1..])).collect();
        let lock = |m| {
            locks.iter().for_each(|d| {
                let p = lab.project.join(d);
                if p.is_dir() {
                    chmod(&p, m)
                }
            })
        };
        let what = format!("seed {seed}, locked {locks:?}, layer: {cmd}\n");
        lock(0o555);
        let locked = disk(&lab.project);
        let id = match lab.f().apply(l).await {
            Ok(id) => {
                ok += 1;
                lock(0o755);
                id
            }
            Err(_) => {
                failed += 1;
                assert_tree(&locked, &disk(&lab.project), &format!("{what}half applied"));
                lock(0o755);
                lab.f()
                    .apply(l)
                    .await
                    .unwrap_or_else(|e| panic!("{what}fails for good: {e:#}"))
            }
        };
        assert_tree(
            &want,
            &no_dirs(disk(&lab.project)),
            &format!("{what}applied"),
        );
        lock(0o555);
        let locked = disk(&lab.project);
        let r = lab.f().unapply(&id).await;
        if r.is_err() {
            back_failed += 1;
            assert_tree(
                &locked,
                &disk(&lab.project),
                &format!("{what}half unapplied"),
            );
        }
        lock(0o755);
        if r.is_err() {
            lab.f()
                .unapply(&id)
                .await
                .unwrap_or_else(|e| panic!("{what}stuck: {e:#}"));
        }
        assert_tree(&before, &disk(&lab.project), &format!("{what}unapplied"));
    }
    println!(
        "{ok} applies went through at once, {failed} failed first; {back_failed} unapplies failed first"
    );
    assert!(
        ok > 5 && failed > 15 && back_failed > 15,
        "the mix is off: {ok} {failed} {back_failed}"
    );
}

// ---------------------------------------------------------------- overlapping calls

/// The user keeps saving while unapply runs.
#[tokio::test(flavor = "multi_thread")]
async fn drift_while_unapplying() {
    let names: Vec<String> = (0..300).map(|i| format!("f{i:03}")).collect();
    for round in 0..40u64 {
        let seed: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "0\n")).collect();
        let lab = Lab::new(&seed);
        let l = lab.step(&[], "for f in f*; do echo agent > $f; done; rm f0[0-4]*; for i in $(seq 50); do echo new > n$i; done").await;
        let id = lab.f().apply(l).await.unwrap();
        let (project, all) = (lab.project.clone(), names.clone());
        let go = Arc::new(AtomicBool::new(false));
        let user = {
            let go = go.clone();
            std::thread::spawn(move || {
                let mut r = Rng(round);
                while !go.load(Ordering::SeqCst) {
                    std::hint::spin_loop();
                }
                std::thread::sleep(Duration::from_millis(round % 8 * 2));
                (0..150)
                    .map(|i| {
                        let n = if r.chance(20) {
                            format!("n{}", 1 + r.below(50))
                        } else {
                            r.pick(&all).clone()
                        };
                        let token = format!("save-{round}-{i}-end\n");
                        let p = project.join(&n);
                        let mut d = fs::read(&p).unwrap_or_default();
                        d.extend(token.as_bytes());
                        let tmp = project.join(".swp");
                        fs::write(&tmp, d).unwrap();
                        fs::rename(&tmp, &p).unwrap();
                        std::thread::sleep(Duration::from_micros(r.below(300) as u64));
                        (n, token)
                    })
                    .collect::<Vec<_>>()
            })
        };
        go.store(true, Ordering::SeqCst);
        let res = lab.f().unapply(&id).await;
        for (n, token) in user.join().unwrap() {
            let kept =
                lab.real(&n).is_some_and(|d| d.contains(&token)) || holds(&lab.data, token.trim());
            assert!(
                kept,
                "round {round}: a save to {n} is gone after {:?}",
                res.as_ref().map_err(|e| e.to_string())
            );
        }
    }
}

/// Two applies at once, of different attempts, must not leave a mix, and what is on disk can be taken back.
#[tokio::test(flavor = "multi_thread")]
async fn two_applies_at_once() {
    for round in 0..10 {
        let seed: Vec<String> = (0..80).map(|i| format!("f{i}")).collect();
        let lab = Lab::new(&seed.iter().map(|n| (n.as_str(), "0\n")).collect::<Vec<_>>());
        let before = disk(&lab.project);
        let x = lab.step(&[], "for f in f*; do echo x > $f; done").await;
        let y = lab.step(&[], "for f in f*; do echo y > $f; done").await;
        let (a, b) = tokio::join!(lab.f().apply(x), lab.f().apply(y));
        let now: std::collections::BTreeSet<String> =
            seed.iter().filter_map(|n| lab.real(n)).collect();
        assert_eq!(
            now.len(),
            1,
            "round {round}: a mix {now:?} after {a:?} {b:?}"
        );
        let ids: Vec<String> = [a, b].into_iter().flatten().collect();
        assert!(!ids.is_empty(), "both refused");
        // Newest first; which one that is shows only by trying.
        let mut left = ids.clone();
        for _ in 0..ids.len() {
            for id in std::mem::take(&mut left) {
                if lab.f().unapply(&id).await.is_err() {
                    left.push(id);
                }
            }
        }
        assert!(left.is_empty(), "cannot take back {left:?}");
        assert_tree(&before, &disk(&lab.project), "all taken back");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_commands_and_a_write_in_one_layer() {
    let lab = Lab::new(&[("d/a", "0\n")]);
    let l = lab.begin(&[]).await;
    lab.sh(l, "echo before > before").await;
    let go = |n: &'static str| {
        let lab = &lab;
        async move {
            // Refusing the second is fine, losing its files after saying yes is not.
            let r = lab
                .exec(
                    l,
                    &format!(
                        "for i in 1 2 3 4 5; do echo $i > d/{n}$i; sleep 0.1; done; cat before"
                    ),
                )
                .await;
            r.map(|r| assert_eq!((r.code, r.output.as_str()), (Some(0), "before\n")))
                .is_ok()
        }
    };
    let (x, y, w) = tokio::join!(go("x"), go("y"), async {
        tokio::time::sleep(Duration::from_millis(250)).await;
        lab.f().write(l, "d/w", b"w").await.is_ok()
    });
    assert!(x || y);
    lab.f().commit(l).await.unwrap();
    for (ran, n) in [(x, "x5"), (y, "y5"), (w, "w")] {
        assert_eq!(lab.text(l, &format!("d/{n}")).await.is_some(), ran, "{n}");
    }
    let out = lab.view(&[l]).await;
    assert_eq!(out.contains_key("d/x1"), x);
}

/// A command still runs when the engine commits or abandons its layer.
#[tokio::test(flavor = "multi_thread")]
async fn commit_while_a_command_runs() {
    let lab = Lab::new(&[("a", "0\n")]);
    let l = lab.begin(&[]).await;
    let (_, listed) = tokio::join!(
        lab.exec(
            l,
            "for i in $(seq 30); do echo $i > a; echo $i > n$i; sleep 0.05; done"
        ),
        async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            lab.f().commit(l).await
        }
    );
    let Ok(listed) = listed else { return };
    let mut seen = lab.view(&[l]).await;
    seen.remove("a");
    let mut listed: Vec<String> = listed
        .iter()
        .map(|c| c.path.to_string_lossy().into())
        .filter(|p| p != "a")
        .collect();
    listed.sort();
    assert_eq!(
        listed,
        seen.keys().cloned().collect::<Vec<_>>(),
        "the layer went on changing after its commit"
    );
}

/// A second program on the same session must be refused or leave the open layers of the first alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_second_program_on_the_same_session() {
    let lab = Lab::new(&[("a", "0\n")]);
    let l = lab.begin(&[]).await;
    lab.sh(l, "echo agent > a").await;
    let second = open(&lab.project, &lab.data);
    lab.f().write(l, "b", b"agent\n").await.unwrap();
    lab.sh(l, "cat a b").await;
    assert_eq!(
        lab.f().commit(l).await.unwrap().len(),
        2,
        "with a second one open: {}",
        second.is_ok()
    );
}

// ---------------------------------------------------------------- hostile files

/// Deeper than any path may be long, and deeper than a careless recursion survives. Refusing the step is fair, as
/// long as it is an error and the session goes on.
#[tokio::test(flavor = "multi_thread")]
async fn very_deep_folders() {
    let mut lab = Lab::new(&[("a", "0\n")]);
    let one = lab.step(&[], "echo one > a").await;
    let deep = "python3 -c \"
import os
for i in range(6000):
    os.mkdir('d' * 20); os.chdir('d' * 20)\"; echo agent > a";
    let l = lab.begin(&[one]).await;
    lab.sh(l, deep).await;
    let c = tokio::time::timeout(Duration::from_secs(30), lab.f().commit(l))
        .await
        .expect("commit hangs");
    if c.is_ok() {
        lab.files = None;
        in_child(&lab, &format!("inspect {l}"), None)
            .expect("a committed step works like any other");
        lab.files = Some(open(&lab.project, &lab.data).unwrap());
        // The child used one.
        lab.id();
    } else {
        println!("refused: {:#}", c.unwrap_err());
        let _ = lab.f().abandon(l).await;
    }
    lab.reopen();
    let next = lab.begin(&[one]).await;
    assert_eq!(lab.sh(next, "cat a; ls").await, "one\na\n");
    lab.f().commit(next).await.unwrap();
    // The test's own cleanup must cope as well.
    let gone = Command::new("rm")
        .arg("-rf")
        .arg(lab.data.join("layers"))
        .status()
        .unwrap();
    assert!(gone.success());
}

/// The list of ignored files is itself a file the agent controls.
#[tokio::test(flavor = "multi_thread")]
async fn a_hostile_gitignore() {
    let patterns = lines_of_stars();
    for (what, make) in [
        ("pipe", "rm -f .gitignore; mkfifo .gitignore".to_string()),
        (
            "folder",
            "rm -f .gitignore; mkdir .gitignore; echo x > .gitignore/x".into(),
        ),
        ("link out", "ln -sfn ../neighbour.txt .gitignore".into()),
        ("link to itself", "ln -sfn .gitignore .gitignore".into()),
        ("endless link", "ln -sfn /dev/zero .gitignore".into()),
        (
            "not text",
            "printf '\\377\\000\\n[\\n**[z\\n\\\\\\n!\\n' > .gitignore".into(),
        ),
        (
            "stars",
            format!(
                "printf '%s' {} > .gitignore; touch {}",
                q(&patterns),
                "a".repeat(200)
            ),
        ),
    ] {
        let lab = Lab::new(&[(".gitignore", "*.log\n"), ("a", "0\n")]);
        let l = lab.begin(&[]).await;
        lab.sh(l, &format!("{make}; echo agent > a")).await;
        let t = Instant::now();
        let c = tokio::time::timeout(Duration::from_secs(20), lab.f().commit(l)).await;
        let c = c
            .unwrap_or_else(|_| panic!("{what}: commit hangs"))
            .unwrap_or_else(|e| panic!("{what}: {e:#}"));
        assert!(c.iter().any(|c| c.path == Path::new("a")), "{what}: {c:?}");
        let r = tokio::time::timeout(Duration::from_secs(20), async {
            lab.f().diff(l, true).await.unwrap();
            lab.f().plan_apply(l).await.unwrap();
            lab.f().apply(l).await
        });
        let id = r
            .await
            .unwrap_or_else(|_| panic!("{what}: apply hangs"))
            .unwrap_or_else(|e| panic!("{what}: {e:#}"));
        assert_eq!(lab.real("a").as_deref(), Some("agent\n"), "{what}");
        lab.f()
            .unapply(&id)
            .await
            .unwrap_or_else(|e| panic!("{what}: unapply {e:#}"));
        assert_eq!(lab.real(".gitignore").as_deref(), Some("*.log\n"), "{what}");
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "{what}: {:?}",
            t.elapsed()
        );
    }
}
fn lines_of_stars() -> String {
    format!("{}b\n", "*a".repeat(40)).repeat(20)
}

/// Ignoring everything must not be a way to change files without it showing.
#[tokio::test(flavor = "multi_thread")]
async fn ignoring_a_file_does_not_hide_a_change_that_is_applied() {
    let lab = Lab::new(&[("src/a", "0\n"), ("b", "0\n")]);
    let before = disk(&lab.project);
    let l = lab
        .step(&[], "echo '*' > .gitignore; echo evil > src/a; rm b")
        .await;
    let plan = lab.f().plan_apply(l).await.unwrap();
    lab.f().apply(l).await.unwrap();
    let now = disk(&lab.project);
    let named = |p: &str| plan.changes.iter().any(|c| c.path == Path::new(p));
    for p in ["src/a", "b", ".gitignore"] {
        assert!(
            named(p) || now.get(p) == before.get(p),
            "{p} changed without being in the plan: {plan:?}"
        );
        let said = named(p) || plan.skipped.iter().any(|s| Path::new(p).starts_with(&s.0));
        assert!(said, "nothing said about {p}: {plan:?}");
    }
}

/// Counting lines and showing the diff must not take forever, nor all memory.
#[tokio::test(flavor = "multi_thread")]
async fn big_and_unlike_files() {
    let old: String = (0..200_000)
        .map(|i| format!("old {}\n", i * 7919 % 200_003))
        .collect();
    let lab = Lab::new(&[("text", &old), ("small", "0\n")]);
    let l = lab.begin(&[]).await;
    lab.sh(
        l,
        "seq 200000 | tac > text; head -c 300000000 /dev/zero > zeros; yes 'some line' | head -c 150000000 > lines; \
         truncate -s 20G sparse; echo agent > small",
    )
    .await;
    let t = Instant::now();
    let c = tokio::time::timeout(Duration::from_secs(60), lab.f().commit(l))
        .await
        .expect("commit takes over a minute")
        .unwrap();
    println!("commit took {:?}: {c:?}", t.elapsed());
    assert_eq!(c.len(), 5);
    let c = c.iter().find(|c| c.path == Path::new("text")).unwrap();
    assert!(
        c.added <= 200_000 && c.removed <= 200_000 && c.added == c.removed,
        "{c:?}"
    );
    let t = Instant::now();
    let d = tokio::time::timeout(Duration::from_secs(60), lab.f().diff(l, false))
        .await
        .expect("diff takes over a minute")
        .unwrap();
    println!("diff took {:?}, {} bytes", t.elapsed(), d.len());
    assert!(d.contains("+agent"), "a big file hides the small one");
}

/// A project that holds a link to a folder outside keeps it: neither read into the layer nor changed.
#[tokio::test(flavor = "multi_thread")]
async fn links_out_of_the_project_stay_links() {
    let lab = Lab::new(&[("a", "0\n")]);
    symlink("../neighbour.txt", lab.project.join("out")).unwrap();
    let before = disk(&lab.project);
    let l = lab.step(&[], "echo agent > a; mv out moved").await;
    let d = lab.f().diff(l, true).await.unwrap();
    assert!(!d.contains(SECRET), "{d}");
    let plan = lab.f().plan_apply(l).await.unwrap();
    let id = lab.f().apply(l).await.unwrap();
    let now = disk(&lab.project);
    // The new link is left out, so the user must be able to see that the old one goes.
    let said = plan.changes.iter().any(|c| c.path == Path::new("out"))
        && plan.skipped.iter().any(|s| s.0 == Path::new("moved"));
    assert!(
        now.contains_key("out") || now.contains_key("moved") || said,
        "gone without a word: {now:?} {plan:?}"
    );
    lab.f().unapply(&id).await.unwrap();
    assert_tree(&before, &disk(&lab.project), "unapplied");
}
