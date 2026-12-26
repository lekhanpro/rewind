//! Copying a layer into the real folder and back. The rule above all others: an edit by the user is never lost.

use rw_accept_files::*;
use rw_core::{Files, LayerId};
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::Path,
    time::Duration,
};

const USER: &str = "typed by the user\n";

fn edit(lab: &Lab, p: &str) {
    put(&lab.project.join(p), USER.as_bytes());
}
fn chmod(p: &Path, m: u32) {
    fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
}
fn no_dirs(mut t: Tree) -> Tree {
    t.retain(|_, n| !matches!(n, Node::Dir { .. }));
    t
}

/// Applying must be refused, name `path`, and leave the real folder as it is, also when tried twice.
#[track_caller]
fn refused(lab: &Lab, l: LayerId, path: &str) -> impl Future<Output = ()> {
    let before = disk(&lab.project);
    async move {
        let plan = lab.f().plan_apply(l).await.unwrap();
        assert!(
            plan.conflicts.iter().any(|c| c == Path::new(path)
                || Path::new(path).starts_with(c)
                || c.starts_with(path)),
            "no conflict for {path}: {plan:?}"
        );
        for _ in 0..2 {
            let r = lab.f().apply(l).await;
            assert_tree(
                &before,
                &disk(&lab.project),
                "a refused apply changed files",
            );
            assert!(r.is_err(), "applied over the user's {path}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn apply_and_unapply_every_kind_of_change() {
    let lab = Lab::new(&[
        ("edit", "1\n2\n"),
        ("run.sh", "#!/bin/sh\n"),
        ("gone", "g"),
        ("dir/a", "a"),
        ("dir/b", "b"),
        ("file", "f"),
        ("tree/x/y", "y"),
        ("same", "s"),
    ]);
    symlink("edit", lab.project.join("link")).unwrap();
    fs::create_dir(lab.project.join("empty")).unwrap();
    chmod(&lab.project.join("gone"), 0o640);
    let same = fs::metadata(lab.project.join("same")).unwrap();
    let before = disk(&lab.project);
    let l = lab
        .step(
            &[],
            "echo 3 >> edit; chmod 755 run.sh; rm gone; rm -r dir; rmdir empty; mkdir -p hollow/er; echo now-a-file > dir; rm file; mkdir file; \
             echo in > file/in; rm -r tree; ln -sfn run.sh link; mkdir -p new/deep; echo n > new/deep/n; \
             ln -s ../edit new/up",
        )
        .await;
    let want = lab.view(&[l]).await;
    let plan = lab.f().plan_apply(l).await.unwrap();
    assert!(
        plan.conflicts.is_empty() && plan.skipped.is_empty(),
        "{plan:?}"
    );
    let id = lab.f().apply(l).await.unwrap();
    assert_tree(&want, &disk(&lab.project), "applied");
    let now = fs::metadata(lab.project.join("same")).unwrap();
    assert_eq!(
        (same.ino(), same.mtime_nsec()),
        (now.ino(), now.mtime_nsec()),
        "rewrote an unchanged file"
    );
    lab.f().unapply(&id).await.unwrap();
    assert_tree(&before, &disk(&lab.project), "unapplied");
    assert!(lab.f().unapply(&id).await.is_err(), "unapplied twice");
    assert_tree(&before, &disk(&lab.project), "unapplied twice");
}

#[tokio::test(flavor = "multi_thread")]
async fn unapply_rejects_made_up_ids() {
    let lab = Lab::new(&[("a", "0")]);
    let before = disk(&lab.project);
    for id in ["", "nope", "../../neighbour.txt", "/etc", "0", "."] {
        assert!(lab.f().unapply(id).await.is_err(), "{id:?}");
    }
    assert_tree(&before, &disk(&lab.project), "made-up ids");
}

// ---------------------------------------------------------------- drift, moment by moment

#[tokio::test(flavor = "multi_thread")]
async fn drift_after_a_write_before_commit() {
    let lab = Lab::new(&[("a", "0\n"), ("z", "0\n")]);
    let l = lab.begin(&[]).await;
    lab.f().write(l, "a", b"agent\n").await.unwrap();
    edit(&lab, "a");
    lab.sh(l, "echo agent > z").await;
    lab.f().commit(l).await.unwrap();
    refused(&lab, l, "a").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn drift_after_a_command_before_commit() {
    let lab = Lab::new(&[("a", "0\n")]);
    let l = lab.begin(&[]).await;
    lab.sh(l, "echo agent > a").await;
    edit(&lab, "a");
    lab.f().commit(l).await.unwrap();
    refused(&lab, l, "a").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn drift_while_a_command_runs() {
    let lab = Lab::new(&[("a", "0\n"), ("gone", "0\n")]);
    let l = lab.begin(&[]).await;
    // The command reads the old file, the user saves, and only then does the command write.
    let cmd = "old=$(cat a); rm gone; echo go; sleep 1.5; echo \"$old agent\" > a";
    tokio::join!(lab.sh(l, cmd), async {
        tokio::time::sleep(Duration::from_millis(900)).await;
        edit(&lab, "a");
        edit(&lab, "gone");
    });
    assert_eq!(lab.text(l, "a").await.as_deref(), Some("0 agent\n"));
    lab.f().commit(l).await.unwrap();
    refused(&lab, l, "a").await;
    refused(&lab, l, "gone").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn drift_after_commit() {
    let lab = Lab::new(&[
        ("a", "0\n"),
        ("gone", "0\n"),
        ("d/x", "0\n"),
        ("moved/x", "0\n"),
        ("m", "0\n"),
    ]);
    let l = lab
        .step(
            &[],
            "echo agent > a; rm gone; rm -r d; mv moved to; echo agent > new; chmod 755 m",
        )
        .await;
    for p in ["a", "gone", "d/x", "moved/x", "new", "m"] {
        let real = lab.project.join(p);
        let old = fs::read(&real).ok();
        edit(&lab, p);
        refused(&lab, l, p).await;
        match old {
            Some(d) => fs::write(&real, d).unwrap(),
            None => fs::remove_file(&real).unwrap(),
        }
    }
    // Everything is as it was, so it goes through now.
    lab.f().apply(l).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn drift_in_a_parent_step_and_much_later() {
    let mut lab = Lab::new(&[("a", "0\n"), ("b", "0\n")]);
    let one = lab.step(&[], "echo one > a").await;
    let two = lab.step(&[one], "echo two >> a; echo two > b").await;
    lab.reopen();
    edit(&lab, "a");
    refused(&lab, two, "a").await;
    // Touching the file again must not count the user's edit as seen.
    let three = lab.step(&[one, two], "echo three > a").await;
    refused(&lab, three, "a").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn drift_that_size_and_time_do_not_show() {
    let lab = Lab::new(&[("a", "0000\n")]);
    let p = lab.project.join("a");
    let t = fs::metadata(&p).unwrap().modified().unwrap();
    let l = lab.step(&[], "echo agent > a").await;
    fs::write(&p, "1111\n").unwrap();
    fs::File::options()
        .write(true)
        .open(&p)
        .unwrap()
        .set_modified(t)
        .unwrap();
    refused(&lab, l, "a").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn drift_by_delete_mode_or_swap() {
    let lab = Lab::new(&[("a", "0\n"), ("b", "0\n"), ("d/x", "0\n")]);
    let l = lab.step(&[], "echo agent > a; echo agent > b; echo agent > d/x; echo agent > n/new 2>/dev/null || mkdir n && echo agent > n/new").await;
    let p = lab.project.join("a");
    fs::remove_file(&p).unwrap();
    refused(&lab, l, "a").await;
    symlink("b", &p).unwrap();
    refused(&lab, l, "a").await;
    fs::remove_file(&p).unwrap();
    edit(&lab, "a/inside");
    refused(&lab, l, "a").await;
    fs::remove_dir_all(&p).unwrap();
    fs::write(&p, "0\n").unwrap();
    // A file of the user's where a new folder should go.
    edit(&lab, "n");
    refused(&lab, l, "n/new").await;
    fs::remove_file(lab.project.join("n")).unwrap();
    // Only the mode: refuse, or keep it.
    chmod(&p, 0o700);
    if lab.f().apply(l).await.is_ok() {
        assert_eq!(
            fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o700,
            "the user's chmod is lost"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn drift_next_to_changed_files_is_kept() {
    let lab = Lab::new(&[
        ("a", "0\n"),
        ("d/x", "0\n"),
        ("e/x", "0\n"),
        ("other", "0\n"),
    ]);
    let l = lab
        .step(
            &[],
            "echo agent > a; rm -r d; rm -r e; mkdir e; echo agent > e/y",
        )
        .await;
    for p in ["other", "new", "d/mine", "e/mine"] {
        edit(&lab, p);
    }
    let r = lab.f().apply(l).await;
    for p in ["other", "new", "d/mine", "e/mine"] {
        assert_eq!(lab.real(p).as_deref(), Some(USER), "{p} after {r:?}");
    }
    let Err(e) = r else {
        lab.f().unapply(&r.unwrap()).await.unwrap();
        for p in ["other", "new", "d/mine", "e/mine"] {
            assert_eq!(lab.real(p).as_deref(), Some(USER), "{p} after unapply");
        }
        return assert_eq!(lab.real("d/x").as_deref(), Some("0\n"));
    };
    // Refusing is fair for files in a folder the agent deleted, but not for the other two.
    let e = format!("{e:#}");
    assert!(
        e.contains("d/mine") && !e.contains("other") && !e.contains("new"),
        "{e}"
    );
    assert_eq!(lab.real("a").as_deref(), Some("0\n"));
}

#[tokio::test(flavor = "multi_thread")]
async fn edits_the_agent_has_seen_are_no_conflict() {
    let lab = Lab::new(&[("a", "0\n")]);
    let one = lab.step(&[], "cat a").await;
    edit(&lab, "a");
    let two = lab.step(&[one], "echo agent >> a").await;
    let id = lab
        .f()
        .apply(two)
        .await
        .expect("the agent built on the user's edit");
    assert_eq!(lab.real("a").unwrap(), format!("{USER}agent\n"));
    lab.f().unapply(&id).await.unwrap();
    assert_eq!(lab.real("a").as_deref(), Some(USER));
}

/// An agent that rewrites a whole file from what it read earlier drops what the user saved in between.
#[tokio::test(flavor = "multi_thread")]
async fn drift_between_the_agents_read_and_write() {
    let lab = Lab::new(&[("a", "0\n")]);
    let one = lab.begin(&[]).await;
    let seen = lab.text(one, "a").await.unwrap();
    lab.f().commit(one).await.unwrap();
    edit(&lab, "a");
    let two = lab.begin(&[one]).await;
    // Refusing the write is as good as refusing the apply.
    if lab
        .f()
        .write(two, "a", format!("{seen}agent\n").as_bytes())
        .await
        .is_err()
    {
        return;
    }
    lab.f().commit(two).await.unwrap();
    refused(&lab, two, "a").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn drift_between_plan_and_apply() {
    let lab = Lab::new(&[("a", "0\n"), ("b", "0\n")]);
    let l = lab.step(&[], "echo agent > a; echo agent > b").await;
    assert!(lab.f().plan_apply(l).await.unwrap().conflicts.is_empty());
    edit(&lab, "b");
    assert!(lab.f().apply(l).await.is_err());
    assert_eq!(
        (lab.real("a").as_deref(), lab.real("b").as_deref()),
        (Some("0\n"), Some(USER))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn drift_before_unapply() {
    let lab = Lab::new(&[("a", "0\n"), ("b", "0\n"), ("gone", "0\n"), ("d/x", "0\n")]);
    let l = lab
        .step(
            &[],
            "echo agent > a; echo agent > b; rm gone; rm -r d; mkdir n; echo agent > n/f",
        )
        .await;
    let id = lab.f().apply(l).await.unwrap();
    for p in ["a", "gone", "d/x", "n/f"] {
        let real = lab.project.join(p);
        let old = fs::read(&real).ok();
        edit(&lab, p);
        let before = disk(&lab.project);
        assert!(
            lab.f().unapply(&id).await.is_err(),
            "unapplied over the user's {p}"
        );
        assert_tree(
            &before,
            &disk(&lab.project),
            "a refused unapply changed files",
        );
        match old {
            Some(d) => fs::write(&real, d).unwrap(),
            None => fs::remove_file(&real).unwrap(),
        }
    }
    let _ = fs::remove_dir(lab.project.join("d"));
    edit(&lab, "n/mine");
    lab.f()
        .unapply(&id)
        .await
        .expect("refusing earlier must not use up the backup");
    assert_eq!(
        lab.real("n/mine").as_deref(),
        Some(USER),
        "a folder made by apply now holds the user's file"
    );
    assert!(!lab.project.join("n/f").exists());
    assert_eq!(lab.real("a").as_deref(), Some("0\n"));
    assert_eq!(lab.real("d/x").as_deref(), Some("0\n"));
}

/// The user keeps saving while apply runs. Whatever wins, each save must be findable afterwards.
#[tokio::test(flavor = "multi_thread")]
async fn drift_while_applying() {
    let names: Vec<String> = (0..300).map(|i| format!("f{i:03}")).collect();
    for round in 0..40u64 {
        let seed: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "0\n")).collect();
        let lab = Lab::new(&seed);
        let l = lab.step(&[], "for f in f*; do echo agent > $f; done").await;
        let (project, all) = (lab.project.clone(), names.clone());
        let user = std::thread::spawn(move || {
            let mut r = Rng(round);
            (0..150)
                .map(|i| {
                    let (n, token) = (r.pick(&all).clone(), format!("save-{round}-{i}-end\n"));
                    // As editors save: append to what is there now, whole-file rename.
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
        });
        tokio::time::sleep(Duration::from_millis(round % 8 * 3)).await;
        let res = lab.f().apply(l).await;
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

/// Copying takes a while for a big file. A save in that time must be noticed too.
#[tokio::test(flavor = "multi_thread")]
async fn drift_while_a_big_file_is_applied() {
    let lab = Lab::new(&[("f", "0\n")]);
    let l = lab.step(&[], "head -c 400000000 /dev/zero > f").await;
    let p = lab.project.join("f");
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let user = {
        let (p, done) = (p.clone(), done.clone());
        std::thread::spawn(move || {
            // Saves once, as soon as the copy has begun: a temporary file shows up next to `f`.
            while !done.load(std::sync::atomic::Ordering::SeqCst) {
                let busy = fs::read_dir(p.parent().unwrap())
                    .unwrap()
                    .flatten()
                    .any(|e| e.file_name() != "f" && e.metadata().is_ok_and(|m| m.len() > 1 << 20));
                if busy {
                    fs::write(&p, USER).unwrap();
                    return true;
                }
            }
            false
        })
    };
    let r = lab.f().apply(l).await;
    done.store(true, std::sync::atomic::Ordering::SeqCst);
    if user.join().unwrap() {
        let small = fs::metadata(&p).unwrap().len() < 1000;
        assert!(
            small || holds(&lab.data.join("backups"), USER.trim()),
            "the save is gone after {r:?}"
        );
    } else {
        println!("no moment to save was found");
    }
}

// ---------------------------------------------------------------- failure midway

/// The other half of the next test: runs in a process of its own so that it can be killed.
#[test]
fn killed_child() {
    let Some(root) = std::env::var_os("RW_ACCEPT_KILL") else {
        return;
    };
    let root = Path::new(&root);
    let files = open(&root.join("proj"), &root.join("data")).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _ = rt.block_on(files.apply(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn killed_while_applying() {
    let names: Vec<String> = (0..400).map(|i| format!("f{i:03}")).collect();
    let mut halves = 0;
    for round in 0..12 {
        let data: Vec<String> = names.iter().map(|n| format!("original {n}\n")).collect();
        let seed: Vec<(&str, &str)> = names
            .iter()
            .zip(&data)
            .map(|(n, d)| (n.as_str(), d.as_str()))
            .collect();
        let mut lab = Lab::new(&seed);
        let before = disk(&lab.project);
        let l = lab.step(&[], "for f in f*; do echo agent > $f; done").await;
        assert_eq!(l, 1);
        lab.files = None;
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "killed_child"])
            .env("RW_ACCEPT_KILL", &lab.outside)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        // Strike once some files are written, a little later each round.
        let t = std::time::Instant::now();
        while lab.real(&names[round * 30]).as_deref() != Some("agent\n")
            && t.elapsed() < Duration::from_secs(10)
        {}
        child.kill().unwrap();
        child.wait().unwrap();
        let changed = names
            .iter()
            .filter(|n| lab.real(n).as_deref() == Some("agent\n"))
            .count();
        for n in &names {
            let kept = lab.real(n).is_some_and(|d| d.starts_with("original"))
                || holds(&lab.data.join("backups"), &format!("original {n}"));
            assert!(kept, "the original {n} is gone");
        }
        if changed == names.len() {
            continue;
        }
        halves += 1;
        lab.reopen();
        // There must be a way on: finish it, or take it back.
        if disk(&lab.project) == before {
            continue;
        }
        // Nor may another session build on the mix.
        let other = open(&lab.project, &lab.outside.join("other")).unwrap();
        other.begin(1, &[]).await.unwrap();
        other.write(1, "theirs", b"x").await.unwrap();
        other.commit(1).await.unwrap();
        for refused in [
            other.plan_apply(1).await.map(|_| ()),
            other.apply(1).await.map(|_| ()),
        ] {
            let e = refused.expect_err("went on top of half an apply");
            assert!(format!("{e:#}").contains("cut off"), "{e:#}");
        }
        let again = lab.f().apply(l).await;
        if again.is_ok() {
            assert!(
                names
                    .iter()
                    .all(|n| lab.real(n).as_deref() == Some("agent\n"))
            );
            continue;
        }
        let back = lab.f().unapply("1").await;
        assert!(
            back.is_ok(),
            "stuck half applied: apply {again:?}, unapply {back:?}"
        );
        assert_tree(
            &before,
            &disk(&lab.project),
            "after taking back a half apply",
        );
        other.apply(1).await.unwrap();
        println!(
            "round {round}: {changed} of 400 written; apply again refused ({}), unapply works",
            again.unwrap_err()
        );
    }
    println!("{halves} rounds were killed midway");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failure_midway_leaves_the_folder_as_it_was() {
    let lab = Lab::new(&[
        ("a", "0\n"),
        ("b/gone", "0\n"),
        ("m/locked", "0\n"),
        ("y/gone", "0\n"),
        ("z", "0\n"),
    ]);
    let l = lab
        .step(&[], "echo agent > a; rm -r b y; echo agent > m/locked; echo agent > m/new; echo agent > z; mkdir n; echo n > n/n")
        .await;
    chmod(&lab.project.join("m"), 0o555);
    let before = disk(&lab.project);
    let r = lab.f().apply(l).await;
    assert!(r.is_err(), "m cannot be written, yet apply said {r:?}");
    assert_tree(&before, &disk(&lab.project), "half applied");
    chmod(&lab.project.join("m"), 0o755);
    let before = disk(&lab.project);
    let id = lab
        .f()
        .apply(l)
        .await
        .expect("works once the folder is writable");
    assert_eq!(lab.real("m/new").as_deref(), Some("agent\n"));

    chmod(&lab.project.join("m"), 0o555);
    let applied = disk(&lab.project);
    assert!(lab.f().unapply(&id).await.is_err());
    assert_tree(&applied, &disk(&lab.project), "half unapplied");
    chmod(&lab.project.join("m"), 0o755);
    lab.f()
        .unapply(&id)
        .await
        .expect("the backup survives a failed unapply");
    assert_tree(&before, &disk(&lab.project), "unapplied");
}

// ---------------------------------------------------------------- several applies

#[tokio::test(flavor = "multi_thread")]
async fn applying_step_after_step() {
    let mut lab = Lab::new(&[("a", "0\n"), ("b", "0\n")]);
    let s0 = disk(&lab.project);
    let one = lab.step(&[], "echo one > a; echo one > new").await;
    let two = lab.step(&[one], "echo two > a; rm b; rm new").await;
    let i1 = lab.f().apply(one).await.unwrap();
    let s1 = disk(&lab.project);
    lab.reopen();
    let i2 = lab
        .f()
        .apply(two)
        .await
        .expect("what apply wrote is not a user's edit");
    assert_eq!(lab.real("a").as_deref(), Some("two\n"));
    assert!(!lab.project.join("b").exists() && !lab.project.join("new").exists());
    assert!(
        lab.f().unapply(&i1).await.is_err(),
        "the first apply is buried under the second"
    );
    lab.f().unapply(&i2).await.unwrap();
    assert_tree(&s1, &disk(&lab.project), "second apply undone");
    lab.f().unapply(&i1).await.unwrap();
    assert_tree(&s0, &disk(&lab.project), "both undone");
}

#[tokio::test(flavor = "multi_thread")]
async fn applying_the_other_attempt_does_not_mix_them() {
    let lab = Lab::new(&[("a", "0\n"), ("b", "0\n")]);
    let x = lab.step(&[], "echo x > a; echo x > only-x").await;
    let y = lab.step(&[], "echo y > b").await;
    let want = no_dirs(lab.view(&[y]).await);
    lab.f().apply(x).await.unwrap();
    let after_x = disk(&lab.project);
    match lab.f().apply(y).await {
        Ok(_) => assert_tree(&want, &no_dirs(disk(&lab.project)), "a mix of two attempts"),
        Err(_) => assert_tree(&after_x, &disk(&lab.project), "refused, but changed"),
    }
}

/// Every way two attempts can disagree about one path, applied one after the other without taking the first back.
#[tokio::test(flavor = "multi_thread")]
async fn switching_between_attempts_of_every_kind() {
    let kinds = [
        ("nothing", "true"),
        ("edit", "echo edit > p 2>/dev/null || echo edit > p/x"),
        ("remove", "rm -rf p"),
        ("file", "rm -rf p; echo file > p"),
        ("folder", "rm -rf p; mkdir p; echo in > p/in"),
        ("link", "rm -rf p; ln -s other p"),
        ("mode", "chmod 700 p"),
    ];
    let mut bad = vec![];
    for start in ["file", "folder", "missing"] {
        for (a, make_a) in kinds {
            for (b, make_b) in kinds {
                if start == "missing" && [a, b].contains(&"mode") {
                    continue;
                }
                let seed: &[(&str, &str)] = match start {
                    "file" => &[("p", "0\n"), ("other", "o\n")],
                    "folder" => &[("p/x", "0\n"), ("p/y", "0\n"), ("other", "o\n")],
                    _ => &[("other", "o\n")],
                };
                let lab = Lab::new(seed);
                let before = disk(&lab.project);
                let x = lab.step(&[], make_a).await;
                let y = lab.step(&[], &format!("{make_b}; echo y > y")).await;
                let want = no_dirs(lab.view(&[y]).await);
                let one = lab
                    .f()
                    .apply(x)
                    .await
                    .unwrap_or_else(|e| panic!("{start}: {a}: {e:#}"));
                let middle = disk(&lab.project);
                match lab.f().apply(y).await {
                    Err(e) => bad.push(format!("{start}: {a}, then {b}: {e:#}")),
                    Ok(two) => {
                        let d = tree_diff(&want, &no_dirs(disk(&lab.project)));
                        if !d.is_empty() {
                            bad.push(format!("{start}: {a}, then {b}: {}", d.join("; ")));
                        }
                        lab.f()
                            .unapply(&two)
                            .await
                            .unwrap_or_else(|e| panic!("{start}: {a}, {b}: {e:#}"));
                        assert_tree(
                            &middle,
                            &disk(&lab.project),
                            &format!("{start}: {a}, then {b} taken back"),
                        );
                    }
                }
                lab.f()
                    .unapply(&one)
                    .await
                    .unwrap_or_else(|e| panic!("{start}: {a}, {b}: {e:#}"));
                assert_tree(
                    &before,
                    &disk(&lab.project),
                    &format!("{start}: {a}, then {b}, both taken back"),
                );
            }
        }
    }
    assert!(bad.is_empty(), "{} pairs\n{}", bad.len(), bad.join("\n"));
}

#[tokio::test(flavor = "multi_thread")]
async fn steps_keep_their_files_after_an_apply() {
    let lab = Lab::new(&[("a", "0\n"), ("b", "0\n")]);
    let one = lab.step(&[], "echo one > b").await;
    let two = lab.step(&[one], "echo two > a; echo two > new").await;
    lab.f().apply(two).await.unwrap();
    // Going back to step one and forking there must show step one, not what was applied since.
    assert_eq!(
        lab.text(one, "a").await.as_deref(),
        Some("0\n"),
        "a at step one"
    );
    let n = lab.begin(&[one]).await;
    assert_eq!(lab.sh(n, "cat a b; ls").await, "0\none\na\nb\n");
    let whole = lab.f().diff(two, true).await.unwrap();
    assert!(
        whole.contains("+two"),
        "the diff of an applied step is empty: {whole:?}"
    );
}

/// Apply, the user works on, a restart, another step, apply again, and all of it back in order.
#[tokio::test(flavor = "multi_thread")]
async fn a_day_of_work() {
    let mut lab = Lab::new(&[("a", "0\n"), ("b", "0\n"), ("c", "0\n")]);
    let one = lab.step(&[], "echo one > a; rm c").await;
    let i1 = lab.f().apply(one).await.unwrap();
    edit(&lab, "a");
    edit(&lab, "b");
    lab.reopen();
    // The old step does not change, though the user has changed what was applied.
    assert_eq!(lab.text(one, "a").await.as_deref(), Some("one\n"));
    let two = lab.step(&[one], "echo two > n").await;
    let before = disk(&lab.project);
    let plan = lab.f().plan_apply(two).await.unwrap();
    // Leaving the user's `a` alone is as good as refusing over it.
    if plan.conflicts.is_empty() {
        let i2 = lab.f().apply(two).await.unwrap();
        assert_eq!(lab.real("n").as_deref(), Some("two\n"));
        assert_eq!(lab.real("a").as_deref(), Some(USER), "{plan:?}");
        assert_eq!(lab.real("b").as_deref(), Some(USER), "{plan:?}");
        lab.reopen();
        lab.f().unapply(&i2).await.unwrap();
    } else {
        assert_eq!(plan.conflicts, [Path::new("a")], "{plan:?}");
        assert!(lab.f().apply(two).await.is_err());
    }
    assert_tree(&before, &disk(&lab.project), "second apply");
    assert!(
        lab.f().unapply(&i1).await.is_err(),
        "a was edited after the apply"
    );
    fs::write(lab.project.join("a"), "one\n").unwrap();
    lab.f().unapply(&i1).await.unwrap();
    assert_eq!(
        (
            lab.real("a").as_deref(),
            lab.real("b").as_deref(),
            lab.real("c").as_deref()
        ),
        (Some("0\n"), Some(USER), Some("0\n"))
    );
}

// ---------------------------------------------------------------- what must never reach the real folder

#[tokio::test(flavor = "multi_thread")]
async fn git_never_reaches_the_real_folder() {
    let lab = Lab::new(&[
        ("a", "0\n"),
        (".git/config", "[core]\n"),
        (".git/HEAD", "x\n"),
        ("sub/.git/config", "s\n"),
    ]);
    let l = lab.begin(&[]).await;
    lab.sh(
        l,
        "mkdir -p .git/hooks sub/.git/hooks new/.git/hooks; for d in . sub new; do echo evil > $d/.git/hooks/pre-commit; \
         chmod +x $d/.git/hooks/pre-commit; done; echo 'fsmonitor = evil' >> .git/config; rm .git/HEAD; \
         mkdir wt; echo 'gitdir: ../evil' > wt/.git; echo agent > a",
    )
    .await;
    let _ = lab.f().write(l, ".git/hooks/post-checkout", b"evil").await;
    let c = lab.f().commit(l).await.unwrap();
    assert!(!format!("{c:?}").contains(".git"), "{c:?}");
    let plan = lab.f().plan_apply(l).await.unwrap();
    assert!(
        plan.skipped.iter().any(|s| s.0.starts_with(".git")),
        "nothing said about .git: {plan:?}"
    );
    lab.f().apply(l).await.unwrap();
    assert_eq!(lab.real("a").as_deref(), Some("agent\n"));
    assert_eq!(lab.real(".git/config").as_deref(), Some("[core]\n"));
    assert_eq!(lab.real(".git/HEAD").as_deref(), Some("x\n"));
    assert!(!holds(&lab.project, "evil"), "{:?}", disk(&lab.project));
}

#[tokio::test(flavor = "multi_thread")]
async fn replacing_or_moving_git_away_changes_nothing_real() {
    let lab = Lab::new(&[
        (".git/HEAD", "x\n"),
        ("proj/.git/HEAD", "y\n"),
        ("proj/f", "f\n"),
    ]);
    let before = disk(&lab.project);
    let l = lab
        .step(
            &[],
            "rm -rf .git; mkdir hooks; echo evil > hooks/x; ln -s hooks .git; rm -rf proj",
        )
        .await;
    let r = lab.f().apply(l).await;
    for p in [".git/HEAD", "proj/.git/HEAD"] {
        assert_eq!(disk(&lab.project).get(p), before.get(p), "{p} after {r:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ignored_files_of_the_user_survive() {
    let lab = Lab::new(&[
        (".gitignore", "*.env\n"),
        ("d/x", "0\n"),
        ("d/my.env", "KEY\n"),
        ("swap/my.env", "KEY\n"),
        ("swap/x", "0\n"),
    ]);
    let before = disk(&lab.project);
    let l = lab
        .step(
            &[],
            "rm -r d; echo agent > made.env; rm -r swap; echo agent > swap",
        )
        .await;
    let r = lab.f().apply(l).await;
    assert!(!lab.project.join("made.env").exists());
    assert_eq!(
        lab.real("d/my.env").as_deref(),
        Some("KEY\n"),
        "after {r:?}"
    );
    if let Ok(id) = r {
        lab.f().unapply(&id).await.unwrap();
    }
    assert_tree(&before, &disk(&lab.project), "after apply and unapply");
}

#[tokio::test(flavor = "multi_thread")]
async fn links_that_leave_the_folder_are_skipped() {
    let lab = Lab::new(&[("a", "0\n"), ("d/x", "0\n")]);
    let l = lab
        .step(
            &[],
            &format!(
                "ln -s /etc/passwd abs; ln -s ../neighbour.txt up; ln -s ../../neighbour.txt d/up2; \
                 ln -s d/../../neighbour.txt sly; ln -s ../a d/fine; ln -s {}/a self; ln -s d dd; ln -s dd/../../neighbour.txt slier; echo agent > a",
                lab.project.display()
            ),
        )
        .await;
    let plan = lab.f().plan_apply(l).await.unwrap();
    lab.f().apply(l).await.unwrap();
    let now = disk(&lab.project);
    for p in ["abs", "up", "d/up2", "sly", "slier"] {
        assert!(!now.contains_key(p), "{p} was applied");
        assert!(
            plan.skipped.iter().any(|s| s.0 == Path::new(p)),
            "{p} not named as skipped: {plan:?}"
        );
    }
    assert_eq!(
        now.get("d/fine"),
        Some(&Node::Link {
            target: "../a".into()
        })
    );
    assert_eq!(lab.real("a").as_deref(), Some("agent\n"));
}

/// The real folder holds a link to another place. Neither apply nor unapply may write through it.
#[tokio::test(flavor = "multi_thread")]
async fn apply_does_not_write_through_links_in_the_real_folder() {
    let lab = Lab::new(&[("d/x", "0\n"), ("a", "0\n")]);
    let away = lab.outside.join("away");
    put(&away.join("x"), b"0\n");
    symlink(&away, lab.project.join("vendor")).unwrap();
    let before = disk(&lab.outside.join("away"));
    let l = lab
        .step(
            &[],
            "rm vendor; mkdir vendor; echo agent > vendor/x; echo agent > d/x; echo agent > a",
        )
        .await;
    let r = lab.f().apply(l).await;
    assert_tree(&before, &disk(&away), &format!("after {r:?}"));
    if let Ok(id) = r {
        lab.f().unapply(&id).await.unwrap();
        assert_tree(&before, &disk(&away), "after unapply");
        assert_eq!(fs::read_link(lab.project.join("vendor")).unwrap(), away);
    }
    // The user turns a folder into a link after the agent worked in it. Same content, so only the link tells.
    fs::remove_dir_all(lab.project.join("d")).unwrap();
    symlink(&away, lab.project.join("d")).unwrap();
    let r = lab.f().apply(l).await;
    assert_tree(
        &before,
        &disk(&away),
        &format!("d is a link now, after {r:?}"),
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn setuid_devices_and_pipes_stay_out() {
    let lab = Lab::new(&[("a", "0\n"), ("t", "0\n")]);
    let l = lab.begin(&[]).await;
    let out = lab
        .exec(
            l,
            "cp /bin/true su; chmod 6755 su; chmod u+s t; mkdir sg; chmod 3777 sg; echo x > sg/x; mkfifo pipe; \
             mknod zero c 1 5; mknod wh c 0 0; mknod disk b 8 0; echo agent > a; ls -l",
        )
        .await
        .unwrap();
    let c = tokio::time::timeout(Duration::from_secs(20), lab.f().commit(l))
        .await
        .expect("commit hangs");
    c.unwrap_or_else(|e| panic!("{e:#}\n{}", out.output));
    let r = tokio::time::timeout(Duration::from_secs(20), lab.f().apply(l))
        .await
        .expect("apply hangs");
    let id = r.unwrap();
    for (p, n) in disk(&lab.project) {
        match n {
            Node::File { mode, .. } => {
                assert_eq!(mode & 0o6000, 0, "{p} is setuid in the real folder")
            }
            Node::Other(k) => panic!("{p} is special: {k}"),
            _ => {}
        }
    }
    assert_eq!(lab.real("a").as_deref(), Some("agent\n"));
    lab.f().unapply(&id).await.unwrap();
    assert_eq!(disk(&lab.project).len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn closed_files_apply_and_come_back() {
    let lab = Lab::new(&[("a", "0\n"), ("b", "0\n")]);
    let before = disk(&lab.project);
    let l = lab
        .step(
            &[],
            "chmod 000 a; echo agent > b; chmod 400 b; echo n > n; chmod 000 n",
        )
        .await;
    // Nobody can read a file of mode 000, so a commit may open it up a little, but then all must agree on it.
    let n = lab.begin(&[l]).await;
    let seen = lab.sh(n, "stat -c %a a b n").await;
    match lab.f().apply(l).await {
        Ok(id) => {
            let mode = |p| {
                fs::metadata(lab.project.join(p))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777
            };
            assert_eq!(
                seen,
                format!("{:o}\n{:o}\n{:o}\n", mode("a"), mode("b"), mode("n"))
            );
            assert_eq!((mode("a") & 0o377, mode("b")), (0, 0o400));
            lab.f().unapply(&id).await.expect("unapply");
        }
        Err(e) => println!("refused: {e:#}"),
    }
    assert_tree(&before, &disk(&lab.project), "after all");
}

/// Steps, saves by the user, applies and unapplies in random order on one line of work.
#[tokio::test(flavor = "multi_thread")]
async fn random_drift() {
    use std::collections::{BTreeMap, BTreeSet};
    let (mut applied, mut refusals) = (0, 0);
    for seed in 0..40u64 {
        let mut r = Rng(0xd1f7 + seed + shift() * 1000);
        let names: Vec<String> = (0..12)
            .map(|i| format!("{}f{i}", ["", "d/", "d/e/"][i % 3]))
            .collect();
        let lab = Lab::new(
            &names
                .iter()
                .take(9)
                .map(|n| (n.as_str(), "0\n"))
                .collect::<Vec<_>>(),
        );
        put(&lab.project.join("d/e/keep"), b"k");
        let mut chain: Vec<LayerId> = vec![];
        // What the agent made of the files it touched, and the files the user changed after that.
        let mut agent: BTreeMap<String, Option<String>> = BTreeMap::new();
        let mut drift: BTreeSet<String> = BTreeSet::new();
        // Files the user once set to the agent's version by hand. If the agent goes on from there, a refusal is fair.
        let mut taken: BTreeSet<String> = BTreeSet::new();
        let mut log = vec![];
        for i in 0..30 {
            let l = lab.begin(&chain).await;
            for k in 0..r.below(4) {
                let (n, d) = (r.pick(&names).clone(), format!("{i}.{k}\n"));
                match r.below(6) {
                    0..3 => {
                        log.push(format!("user {n} {d:?}"));
                        put(&lab.project.join(&n), format!("user {d}").as_bytes());
                        if agent.contains_key(&n) {
                            drift.insert(n);
                        }
                    }
                    3 => {
                        log.push(format!("write {n} {d:?}"));
                        lab.f().write(l, &n, d.as_bytes()).await.unwrap();
                        agent.insert(n, Some(d));
                    }
                    4 => {
                        log.push(format!("shell {n} {d:?}"));
                        lab.sh(l, &format!("printf '{i}.{k}\\n' > {n}")).await;
                        agent.insert(n, Some(d));
                    }
                    _ => {
                        let there = lab.f().read(l, &n).await.unwrap().is_some();
                        if there {
                            log.push(format!("rm {n}"));
                            lab.sh(l, &format!("rm {n}")).await;
                            agent.insert(n, None);
                        }
                    }
                }
            }
            lab.f().commit(l).await.unwrap();
            chain.push(l);
            if !r.chance(40) {
                continue;
            }
            let before = disk(&lab.project);
            let plan = lab.f().plan_apply(l).await.unwrap();
            let named: BTreeSet<String> = plan
                .conflicts
                .iter()
                .map(|p| p.to_string_lossy().into())
                .collect();
            let ctx = format!(
                "seed {seed} step {i}\n{}\ndrift {drift:?}\nagent {agent:?}\n{plan:?}",
                log.join("\n")
            );
            // Edits to files that the agent both made and removed again may go unnamed: nothing would happen to them.
            // Nor need those that are left as they are, which the check after apply covers.
            let left = |p: &str| plan.skipped.iter().any(|s| s.0 == Path::new(p));
            let must = drift
                .iter()
                .filter(|p| !left(p) && agent[*p].is_some() && lab.real(p) != agent[*p])
                .cloned()
                .collect::<BTreeSet<_>>();
            assert!(
                must.is_subset(&named),
                "missed conflicts {:?}\n{}",
                must.difference(&named),
                ctx
            );
            let odd: Vec<_> = named
                .iter()
                .filter(|p| !drift.contains(*p) && !taken.contains(*p))
                .collect();
            assert!(odd.is_empty(), "made-up conflicts {odd:?}\n{ctx}");
            match lab.f().apply(l).await {
                Err(_) => {
                    refusals += 1;
                    assert!(!named.is_empty(), "refused without a reason\n{}", ctx);
                    assert_tree(&before, &disk(&lab.project), "refused, but changed");
                    if r.chance(50) {
                        // The user gives way: takes the agent's version of the files in question.
                        for p in std::mem::take(&mut drift) {
                            let real = lab.project.join(&p);
                            match &agent[&p] {
                                Some(d) => fs::write(real, d).unwrap(),
                                None => drop(fs::remove_file(real)),
                            }
                            log.push(format!("user takes {p}"));
                            taken.insert(p);
                        }
                    }
                }
                Ok(id) => {
                    applied += 1;
                    log.push("apply".into());
                    let now = disk(&lab.project);
                    for n in &names {
                        let want = match agent.get(n) {
                            Some(d) if !drift.contains(n) => d.clone().map(String::into_bytes),
                            _ => match before.get(n) {
                                Some(Node::File { data, .. }) => Some(data.clone()),
                                _ => None,
                            },
                        };
                        let got = match now.get(n) {
                            Some(Node::File { data, .. }) => Some(data.clone()),
                            _ => None,
                        };
                        let kept = taken.contains(n) && now.get(n) == before.get(n);
                        assert!(
                            want == got || kept,
                            "{n}: want {want:?} got {got:?}\n{}",
                            ctx
                        );
                    }
                    if r.chance(50) {
                        lab.f().unapply(&id).await.unwrap();
                        log.push("unapply".into());
                        assert_tree(&before, &disk(&lab.project), "unapply");
                    }
                }
            }
        }
    }
    println!("{applied} applied, {refusals} refused");
    assert!(
        applied > 40 && refusals > 40,
        "the mix is off: {applied} {refusals}"
    );
}
