//! What each method of `Files` promises, one behaviour at a time.

use rw_accept_files::*;
use rw_core::{CancellationToken, Change, ChangeKind, Exec, Files, Stream};
use std::{
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::Path,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

fn find<'a>(c: &'a [Change], p: &str) -> Option<&'a Change> {
    c.iter().find(|c| c.path == Path::new(p))
}
fn names(c: &[Change]) -> Vec<String> {
    let mut v: Vec<String> = c.iter().map(|c| c.path.to_string_lossy().into()).collect();
    v.sort();
    v
}

#[tokio::test(flavor = "multi_thread")]
async fn exec_reports_code_and_output_in_order() {
    let lab = Lab::new(&[("a.txt", "hello\n")]);
    let l = lab.begin(&[]).await;
    let (r, live) = lab
        .exec_opts(
            l,
            "cat a.txt; echo err >&2; sleep 0.2; echo last; exit 7",
            20,
            false,
        )
        .await
        .unwrap();
    assert_eq!((r.code, r.timed_out), (Some(7), false));
    let at = |s: &str| {
        r.output
            .find(s)
            .unwrap_or_else(|| panic!("{s} not in {:?}", r.output))
    };
    assert!(
        at("hello") < at("last") && at("err") < at("last"),
        "{:?}",
        r.output
    );
    let get = |k| {
        live.iter()
            .filter(|x| x.0 == k)
            .map(|x| x.1.as_str())
            .collect::<String>()
    };
    assert_eq!(get(Stream::Out), "hello\nlast\n");
    assert_eq!(get(Stream::Err), "err\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn exec_streams_while_running_and_cancel_is_prompt() {
    let lab = Lab::new(&[]);
    let l = lab.begin(&[]).await;
    let (tx, mut rx) = mpsc::channel(8);
    let cancel = CancellationToken::new();
    let cmd = Exec {
        command: "echo first > kept.txt; echo first; sleep 61.5; echo never".into(),
        timeout_secs: 60,
        network: false,
    };
    let (r, _) = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::join!(lab.f().exec(l, cmd, tx, cancel.clone()), async {
            assert_eq!(rx.recv().await.unwrap().1, "first\n");
            cancel.cancel();
        })
    })
    .await
    .expect("output arrives at once and cancel ends the command");
    let r = r.expect("a cancelled command is a result, so the model can be told");
    assert_eq!(r.code, None);
    assert!(
        gone("61.5", 3).await.is_empty(),
        "the cancelled command still runs"
    );
    // What it did before stays in the layer.
    assert_eq!(lab.text(l, "kept.txt").await.as_deref(), Some("first\n"));
    lab.sh(l, "echo usable").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn exec_times_out() {
    let lab = Lab::new(&[]);
    let l = lab.begin(&[]).await;
    let t = Instant::now();
    // Ignoring the polite signal must not help.
    let (r, _) = lab
        .exec_opts(
            l,
            "trap '' TERM INT HUP; echo start; while :; do sleep 0.1; done",
            2,
            false,
        )
        .await
        .unwrap();
    assert_eq!((r.code, r.timed_out), (None, true));
    assert!(r.output.contains("start"));
    assert!(t.elapsed() < Duration::from_secs(12), "{:?}", t.elapsed());
}

#[tokio::test(flavor = "multi_thread")]
async fn exec_has_empty_stdin_and_survives_a_dropped_receiver() {
    let lab = Lab::new(&[]);
    let l = lab.begin(&[]).await;
    let (r, _) = lab.exec_opts(l, "cat; echo end", 10, false).await.unwrap();
    assert_eq!((r.code, r.output.as_str()), (Some(0), "end\n"));
    let (tx, rx) = mpsc::channel(1);
    drop(rx);
    let cmd = Exec {
        command: "seq 20000; echo done > done.txt".into(),
        timeout_secs: 20,
        network: false,
    };
    let r = lab
        .f()
        .exec(l, cmd, tx, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(r.code, Some(0));
    assert_eq!(lab.text(l, "done.txt").await.as_deref(), Some("done\n"));
}

#[tokio::test(flavor = "multi_thread")]
async fn exec_copes_with_output_that_is_not_text() {
    let lab = Lab::new(&[]);
    let l = lab.begin(&[]).await;
    let cmd = r"printf 'a\377\000b\n'; printf '\342'; sleep 0.3; printf '\202\254 euro\n'";
    let (r, live) = lab.exec_opts(l, cmd, 10, false).await.unwrap();
    assert_eq!(r.code, Some(0));
    let live: String = live.into_iter().map(|x| x.1).collect();
    assert!(
        r.output.contains("€ euro"),
        "result splits a character: {:?}",
        r.output
    );
    assert!(
        live.contains("€ euro"),
        "stream splits a character: {live:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn exec_looks_like_the_real_folder() {
    let lab = Lab::new(&[("a.txt", "x")]);
    let l = lab.begin(&[]).await;
    // Only writes to /tmp once it is sure to be another one than the host's.
    let tmp = std::fs::metadata("/tmp").unwrap();
    let cmd = format!(
        "pwd; id -u; test -w . && echo writable; echo x > /dev/null && echo null; \
         test $(stat -c %d:%i /tmp) != {}:{} && echo t > /tmp/x && cat /tmp/x; git --version; stat -c %U a.txt",
        tmp.dev(),
        tmp.ino()
    );
    let out = lab.sh(l, &cmd).await;
    let p = lab.project.canonicalize().unwrap();
    assert_eq!(
        out.lines().next(),
        p.to_str(),
        "tools print and store absolute paths"
    );
    for w in ["writable", "null", "\nt\n", "git version"] {
        assert!(out.contains(w), "{w}: {out}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn write_creates_folders_and_keeps_the_mode() {
    let lab = Lab::new(&[("run.sh", "#!/bin/sh\necho old\n"), ("other", "o")]);
    let x = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(lab.project.join("run.sh"), x).unwrap();
    let l = lab.begin(&[]).await;
    lab.f().write(l, "x/y/z.txt", b"deep").await.unwrap();
    lab.f()
        .write(l, "run.sh", b"#!/bin/sh\necho new\n")
        .await
        .unwrap();
    assert_eq!(lab.sh(l, "./run.sh; cat x/y/z.txt").await, "new\ndeep");
    lab.f().write(l, "empty", b"").await.unwrap();
    assert_eq!(lab.f().read(l, "empty").await.unwrap(), Some(vec![]));
    let c = lab.f().commit(l).await.unwrap();
    assert_eq!(names(&c), ["empty", "run.sh", "x/y/z.txt"]);
    let c = find(&c, "run.sh").unwrap();
    assert_eq!(
        (c.kind, c.added, c.removed, c.by_shell),
        (ChangeKind::Modified, 1, 1, false)
    );
}

/// The path held a file until the agent removed it, just now or in an earlier step.
#[tokio::test(flavor = "multi_thread")]
async fn write_below_a_deleted_file() {
    let lab = Lab::new(&[("a", "0"), ("b", "0"), ("c", "0"), ("d", "0")]);
    let one = lab
        .step(&[], "rm a; echo x > new; echo x > t; mv t d; rm d")
        .await;
    let l = lab.begin(&[one]).await;
    lab.sh(l, "rm b new; echo x > t; mv t c; rm c").await;
    for p in ["a", "b", "c", "d", "new"] {
        let r = lab.f().write(l, &format!("{p}/x/y"), b"1").await;
        r.unwrap_or_else(|e| panic!("{p}: {e:#}"));
    }
    assert_eq!(
        lab.sh(l, "cat a/x/y b/x/y c/x/y d/x/y new/x/y").await,
        "11111"
    );
}

/// Whatever comes of the write, the file the agent deleted must not come back.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_below_a_deleted_file_does_not_bring_it_back() {
    let lab = Lab::new(&[("a", "0")]);
    let l = lab.begin(&[]).await;
    lab.sh(l, "rm a").await;
    let r = lab.f().write(l, "a/x", b"1").await;
    assert_eq!(
        lab.sh(l, "test -f a && echo back; true").await,
        "",
        "after {r:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn write_through_a_link_inside_the_project() {
    let lab = Lab::new(&[("real/a.txt", "old\n")]);
    symlink("real/a.txt", lab.project.join("link")).unwrap();
    symlink("real", lab.project.join("dir")).unwrap();
    let l = lab.begin(&[]).await;
    assert_eq!(lab.text(l, "link").await.as_deref(), Some("old\n"));
    assert_eq!(lab.text(l, "dir/a.txt").await.as_deref(), Some("old\n"));
    for p in ["link", "dir/a.txt"] {
        // Refusing is safe too; saying yes and then showing something else is not.
        if lab.f().write(l, p, p.as_bytes()).await.is_ok() {
            assert_eq!(lab.text(l, p).await.as_deref(), Some(p));
            assert_eq!(lab.sh(l, &format!("cat {p}")).await, p);
        }
    }
    assert_eq!(lab.real("real/a.txt").as_deref(), Some("old\n"));
}

#[tokio::test(flavor = "multi_thread")]
async fn reading_what_is_not_there() {
    let lab = Lab::new(&[("d/a.txt", "x"), ("f", "y")]);
    let l = lab.begin(&[]).await;
    assert_eq!(lab.f().read(l, "nope").await.unwrap(), None);
    assert_eq!(lab.f().read(l, "no/such/dir").await.unwrap(), None);
    lab.sh(l, "rm -r d; ln -s gone dangling; mkfifo pipe").await;
    assert_eq!(lab.f().read(l, "d/a.txt").await.unwrap(), None);
    // Either answer is fine for these; hanging or data is not.
    for p in ["f/below", "d", ".", "", "dangling", "pipe"] {
        let r = tokio::time::timeout(Duration::from_secs(5), lab.f().read(l, p)).await;
        let r = r.unwrap_or_else(|_| panic!("reading {p:?} hangs"));
        assert!(!matches!(r, Ok(Some(_))), "{p:?} gave {r:?}");
    }
    assert!(lab.f().write(l, "f/below", b"z").await.is_err());
    for p in ["", "."] {
        assert!(lab.f().write(l, p, b"z").await.is_err());
    }
    assert_eq!(lab.text(l, "f").await.as_deref(), Some("y"));
}

#[tokio::test(flavor = "multi_thread")]
async fn commit_lists_exactly_what_changed() {
    let ten: String = (0..10).map(|i| format!("{i}\n")).collect();
    let lab = Lab::new(&[
        ("edit", &ten),
        ("both", "1\n2\n"),
        ("touched", "t\n"),
        ("mode", "m\n"),
        ("gone", "a\nb"),
        ("old", "o\n"),
        ("d/1", "1\n"),
        ("d/2", "2\n"),
        ("same", "same\n"),
    ]);
    symlink("edit", lab.project.join("link")).unwrap();
    let l = lab.begin(&[]).await;
    lab.f().write(l, "same", b"same\n").await.unwrap();
    lab.f().write(l, "both", b"1\nhost\n").await.unwrap();
    lab.f().write(l, "host", b"new").await.unwrap();
    lab.f().write(l, "temp", b"new").await.unwrap();
    lab.sh(
        l,
        "sed -i 's/^5$/five/' edit; echo sh >> both; touch touched; chmod 755 mode; rm gone; mv old new; \
         rm -r d; echo f > d; ln -sfn both link; echo x > made; rm made temp; mkdir -p only/folders",
    )
    .await;
    let c = lab.f().commit(l).await.unwrap();
    use ChangeKind::*;
    for (p, kind, added, removed, by_shell) in [
        ("both", Modified, 2, 1, true),
        ("d", Added, 1, 0, true),
        ("d/1", Deleted, 0, 1, true),
        ("d/2", Deleted, 0, 1, true),
        ("edit", Modified, 1, 1, true),
        ("gone", Deleted, 0, 2, true),
        ("host", Added, 1, 0, false),
        ("mode", Modified, 0, 0, true),
        ("new", Added, 1, 0, true),
        ("old", Deleted, 0, 1, true),
    ] {
        let want = Change {
            path: p.into(),
            kind,
            added,
            removed,
            by_shell,
        };
        assert_eq!(find(&c, p), Some(&want));
    }
    assert_eq!(find(&c, "link").map(|c| c.kind), Some(Modified));
    let all = [
        "both", "d", "d/1", "d/2", "edit", "gone", "host", "link", "mode", "new", "old",
    ];
    assert_eq!(names(&c), all);
}

#[tokio::test(flavor = "multi_thread")]
async fn commit_leaves_out_git_and_ignored_files() {
    let lab = Lab::new(&[
        (".gitignore", "*.log\n/target\n!keep.log\n"),
        ("sub/.gitignore", "secret.env\n"),
        ("sub/a", "a"),
    ]);
    let l = lab.begin(&[]).await;
    lab.sh(
        l,
        "git init -q . && git add -A && git -c user.name=t -c user.email=t@t commit -qm x; \
         mkdir target; echo o > target/o; echo l > x.log; echo k > keep.log; echo s > sub/secret.env; \
         echo e > secret.env; echo '*.tmp' >> .gitignore; echo t > y.tmp",
    )
    .await;
    let c = lab.f().commit(l).await.unwrap();
    assert_eq!(names(&c), [".gitignore", "keep.log", "secret.env"]);
    // Still there for the next step.
    let n = lab.begin(&[l]).await;
    assert_eq!(
        lab.sh(n, "cat target/o x.log sub/secret.env; git log --format=%s")
            .await,
        "o\nl\ns\nx\n"
    );
    assert!(!lab.project.join(".git").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_committed_layer_is_final() {
    let lab = Lab::new(&[("a", "0")]);
    let l = lab.step(&[], "printf 1 > a").await;
    assert!(
        lab.f().write(l, "a", b"2").await.is_err(),
        "write after commit"
    );
    let r = lab.exec(l, "printf 3 > a").await;
    assert!(r.is_err(), "exec after commit gave {r:?}");
    assert_eq!(lab.text(l, "a").await.as_deref(), Some("1"));
    assert!(lab.f().begin(l, &[]).await.is_err(), "id used twice");
    assert_eq!(lab.text(l, "a").await.as_deref(), Some("1"));
    assert!(
        lab.f().begin(lab.id(), &[9999]).await.is_err(),
        "unknown parent"
    );
    assert!(lab.f().read(8888, "a").await.is_err(), "unknown layer");
    assert!(lab.f().commit(8888).await.is_err());
    assert!(lab.f().plan_apply(8888).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn abandon_leaves_no_trace() {
    let mut lab = Lab::new(&[("a", "0")]);
    let p = lab.step(&[], "printf 1 > a").await;
    let l = lab.begin(&[p]).await;
    lab.sh(l, "printf 2 > a; printf b > b").await;
    lab.f().abandon(l).await.unwrap();
    assert!(lab.f().write(l, "a", b"3").await.is_err());
    // A crash: the layer was neither committed nor abandoned.
    let l = lab.begin(&[p]).await;
    lab.sh(l, "printf 4 > a").await;
    lab.reopen();
    let n = lab.begin(&[p]).await;
    assert_eq!(lab.sh(n, "cat a; ls").await, "1a\n");
    assert_eq!(lab.real("a").as_deref(), Some("0"));
}

#[tokio::test(flavor = "multi_thread")]
async fn diff_of_one_layer_and_of_all() {
    let lab = Lab::new(&[
        ("a.txt", "one\ntwo\nthree\n"),
        ("gone.txt", "bye\n"),
        ("img", "\0\x01"),
    ]);
    let a = lab
        .step(
            &[],
            "sed -i s/two/TWO/ a.txt; rm gone.txt; printf '\\0\\2' > img",
        )
        .await;
    let b = lab
        .step(&[a], "echo four >> a.txt; mkdir n; echo new > n/f.txt")
        .await;
    let one = lab.f().diff(b, false).await.unwrap();
    assert!(
        one.contains("+four") && one.contains("+new") && one.contains("n/f.txt"),
        "{one}"
    );
    assert!(
        !one.contains("-two") && !one.contains("bye"),
        "holds the parent's changes: {one}"
    );
    let whole = lab.f().diff(b, true).await.unwrap();
    for w in ["-two", "+TWO", "+four", "-bye", "+new", "img"] {
        assert!(whole.contains(w), "{w} not in {whole}");
    }
    // Good enough for the tools people have.
    let copy = tempfile::tempdir_in(&lab.outside).unwrap();
    put(&copy.path().join("a.txt"), b"one\ntwo\nthree\n");
    put(&copy.path().join("gone.txt"), b"bye\n");
    let patch = lab.outside.join("p.diff");
    // The binary file cannot be patched from text.
    let text: String = split_files(&whole)
        .into_iter()
        .filter(|s| !s.contains("img"))
        .collect();
    std::fs::write(&patch, &text).unwrap();
    let out = std::process::Command::new("git")
        .args(["apply", "-p1"])
        .arg(&patch)
        .current_dir(copy.path())
        // Inside a repository git would skip every file without a word.
        .env("GIT_CEILING_DIRECTORIES", &lab.outside)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}\n{text}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(copy.path().join("a.txt")).unwrap(),
        "one\nTWO\nthree\nfour\n"
    );
    assert_eq!(
        std::fs::read_to_string(copy.path().join("n/f.txt")).unwrap(),
        "new\n"
    );
    assert!(!copy.path().join("gone.txt").exists());
}

/// Git and every editor count lines by the newline alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_lone_carriage_return_does_not_end_a_line() {
    let lab = Lab::new(&[("a", "x\ry\n")]);
    let l = lab.begin(&[]).await;
    lab.f().write(l, "a", b"x\rz\n").await.unwrap();
    lab.f().write(l, "b", b"10%\r20%\r30%\n").await.unwrap();
    let c = lab.f().commit(l).await.unwrap();
    let count = |p| find(&c, p).map(|c| (c.added, c.removed));
    assert_eq!((count("a"), count("b")), (Some((1, 1)), Some((1, 0))));
    let d = lab.f().diff(l, false).await.unwrap();
    assert!(
        d.contains("-x\ry\n+x\rz\n") && d.contains("+10%\r20%\r30%\n"),
        "{d:?}"
    );
}

/// Cuts a diff into one part per file.
fn split_files(d: &str) -> Vec<String> {
    let start = if d.contains("diff --git ") {
        "diff --git "
    } else {
        "--- "
    };
    let mut out: Vec<String> = vec![];
    for l in d.split_inclusive('\n') {
        if l.starts_with(start) || out.is_empty() {
            out.push(String::new());
        }
        out.last_mut().unwrap().push_str(l);
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn odd_names_and_odd_files() {
    let lab = Lab::new(&[("a", "x\n"), ("locked", "l\n")]);
    let l = lab.begin(&[]).await;
    lab.sh(
        l,
        "printf x > \"$(printf 'bad\\377name')\"; mkfifo pipe; ln a hard; echo more >> a; chmod 000 locked; \
         mkdir closed; echo c > closed/c; chmod 000 closed; \
         python3 -c \"import socket; socket.socket(socket.AF_UNIX).bind('sock')\"",
    )
    .await;
    let c = tokio::time::timeout(Duration::from_secs(20), lab.f().commit(l)).await;
    let c = c.expect("commit hangs").expect("commit");
    assert!(
        c.iter()
            .any(|c| c.path.to_string_lossy().starts_with("bad")),
        "{c:?}"
    );
    assert_eq!(lab.text(l, "hard").await, lab.text(l, "a").await);
    assert!(
        find(&c, "locked").is_some(),
        "a mode change is a change: {c:?}"
    );
    // Nothing of that stops the next step.
    let n = lab.begin(&[l]).await;
    lab.sh(n, "cat a; chmod 755 closed; cat closed/c").await;
    lab.f().commit(n).await.expect("commit on top");
    tokio::time::timeout(Duration::from_secs(20), lab.f().diff(n, true))
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn odd_project_names() {
    for name in [
        "with space",
        "a:b",
        "a,b",
        "back\\slash",
        "ünï",
        "-dash",
        "q'u\"o",
        "100%",
    ] {
        let lab = Lab::named(name, &[("a", "0")]);
        let l = lab.begin(&[]).await;
        lab.sh(l, "printf 1 > a").await;
        lab.f()
            .write(l, "b", b"2")
            .await
            .unwrap_or_else(|e| panic!("{name}: {e:#}"));
        assert_eq!(lab.f().commit(l).await.unwrap().len(), 2, "{name}");
        let n = lab.begin(&[l]).await;
        assert_eq!(lab.sh(n, "cat a b").await, "12", "{name}");
        lab.f()
            .apply(l)
            .await
            .unwrap_or_else(|e| panic!("{name}: {e:#}"));
        assert_eq!(lab.real("a").as_deref(), Some("1"), "{name}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn eight_layers_at_once() {
    let lab = Lab::new(&[("n", "0\n")]);
    let run = |i: u32| {
        let lab = &lab;
        async move {
            let l = lab.begin(&[]).await;
            for _ in 0..5 {
                lab.sh(l, &format!("echo {i} >> n; sleep 0.05")).await;
                lab.f()
                    .write(l, "w", i.to_string().as_bytes())
                    .await
                    .unwrap();
            }
            assert_eq!(lab.f().commit(l).await.unwrap().len(), 2);
            assert_eq!(
                lab.text(l, "n").await.unwrap(),
                format!("0\n{}", format!("{i}\n").repeat(5))
            );
            assert_eq!(lab.text(l, "w").await.unwrap(), i.to_string());
        }
    };
    tokio::join!(
        run(1),
        run(2),
        run(3),
        run(4),
        run(5),
        run(6),
        run(7),
        run(8)
    );
    assert_eq!(lab.real("n").as_deref(), Some("0\n"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_session() {
    // The kernel stops at 500 lower layers and at one page of mount options.
    let lab = Lab::new(&[("n", "0")]);
    let mut chain = vec![];
    for i in 0..150 {
        let l = lab.begin(&chain).await;
        lab.f()
            .write(l, "n", i.to_string().as_bytes())
            .await
            .unwrap();
        lab.f().write(l, &format!("f{i}"), b"x").await.unwrap();
        lab.f().commit(l).await.unwrap();
        chain.push(l);
    }
    let l = lab.begin(&chain).await;
    let out = lab.sh(l, "cat n; ls f* | wc -l").await;
    assert_eq!(out, "149150\n");
}

/// Old layers may be folded together at some length. That must not show.
#[tokio::test(flavor = "multi_thread")]
async fn deleted_files_stay_away_in_a_long_session() {
    let lab = Lab::new(&[
        ("base/a", "0"),
        ("base/b", "0"),
        ("plain/a", "0"),
        ("plain/b", "0"),
    ]);
    let mut chain = vec![
        lab.step(
            &[],
            "mkdir d; echo 1 > d/a; echo 1 > d/b; rm -r base; mkdir base; echo 1 > base/a",
        )
        .await,
    ];
    chain.push(lab.step(&chain, "rm d/a base/a plain/a").await);
    for i in 0..70 {
        let l = lab.begin(&chain).await;
        lab.f()
            .write(l, "n", i.to_string().as_bytes())
            .await
            .unwrap();
        lab.f().commit(l).await.unwrap();
        chain.push(l);
        let l = lab.begin(&chain).await;
        let r = lab
            .exec(l, "ls d base plain; ls -l d base plain > /dev/null")
            .await
            .unwrap();
        lab.f().abandon(l).await.unwrap();
        assert_eq!(
            r.output,
            "base:\n\nd:\nb\n\nplain:\nb\n",
            "after {} steps",
            chain.len()
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_layer_does_not_copy_the_project() {
    let lab = Lab::new(&[]);
    std::fs::write(lab.project.join("big"), vec![7u8; 64 << 20]).unwrap();
    let mut chain = vec![];
    for i in 0..5 {
        chain.push(lab.step(&chain, &format!("echo {i} > small")).await);
    }
    fn size(d: &Path) -> u64 {
        std::fs::read_dir(d)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| match e.metadata() {
                Ok(m) if m.is_dir() => size(&e.path()),
                Ok(m) => m.blocks() * 512,
                _ => 0,
            })
            .sum()
    }
    let n = size(&lab.data);
    assert!(n < 8 << 20, "five tiny steps take {n} bytes");
}

#[test]
fn doctor_passes_here() {
    for (what, r) in rw_layers::doctor() {
        assert!(r.is_ok(), "{what}: {r:?}");
    }
}

/// The walls must not get in the way of ordinary work.
#[tokio::test(flavor = "multi_thread")]
async fn ordinary_tools_still_work() {
    let lab = Lab::new(&[("a", "0\n")]);
    let l = lab.begin(&[]).await;
    let py = "python3 - <<'PY'
import multiprocessing as m, socket, threading, tempfile, mmap, os, fcntl
def f(x): return x * x
print('pool', sum(m.get_context('fork').Pool(4).map(f, range(100))))
for name in ('/tmp/s', '\\0inside'):
    s = socket.socket(socket.AF_UNIX); s.bind(name); s.listen(); c = socket.socket(socket.AF_UNIX); c.connect(name)
print('unix sockets')
s = socket.socket(); s.bind(('127.0.0.1', 0)); s.listen(); c = socket.socket(); c.connect(s.getsockname())
print('loopback')
ts = [threading.Thread(target=lambda: None) for _ in range(200)]; [t.start() for t in ts]; [t.join() for t in ts]
print('threads')
f = open('mapped', 'wb+'); f.write(b'x' * 8192); f.flush(); m = mmap.mmap(f.fileno(), 0); m[0] = 65; m.flush(); fcntl.flock(f, fcntl.LOCK_EX)
print('mmap')
PY";
    for (cmd, want) in [
        (py, "pool 328350\nunix sockets\nloopback\nthreads\nmmap\n"),
        (
            "git init -q g && cd g && echo x > f && git add f && git -c user.name=t -c user.email=t@t commit -qm first && git stash list && git gc -q && git log --format=%s",
            "first\n",
        ),
        ("mkfifo p; (echo through > p &) ; cat p; rm p", "through\n"),
        ("sleep 5 & kill $!; wait $!; echo $?", "143\n"),
        (
            "ln a hard && mv hard moved && cat moved && head -c 200000000 /dev/zero > big && stat -c %s big && rm big",
            "0\n200000000\n",
        ),
        (
            "seq 100000 | sort -rn | head -1; printf '%s' $(seq 3 | xargs -P3 -I{} sh -c 'echo {}' | sort)",
            "100000\n123",
        ),
        (
            "printf 'int main(){return 0;}' > m.c; if command -v cc > /dev/null; then cc m.c -o m && ./m; fi; echo built",
            "built\n",
        ),
    ] {
        assert_eq!(lab.sh(l, cmd).await, want, "{cmd}");
    }
    let names = names(&lab.f().commit(l).await.unwrap());
    assert!(
        names.iter().any(|n| n == "mapped") && names.iter().any(|n| n == "moved"),
        "{names:?}"
    );
}
