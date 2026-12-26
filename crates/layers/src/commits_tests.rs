use super::{tests::vars, *};
use rw_core::{ChangeKind, NewRef};
use std::{os::unix::fs::PermissionsExt, process::Command};
use tempfile::TempDir;

struct Rig {
    temp: TempDir,
    project: PathBuf,
    layers: Layers,
    next: LayerId,
    chain: Vec<LayerId>,
}

fn git_in(home: &Path, dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new("git")
        .args(["-c", "protocol.file.allow=always"])
        .args(args)
        .current_dir(dir)
        .env("HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .unwrap()
}

fn good(home: &Path, dir: &Path, args: &[&str]) -> String {
    let out = git_in(home, dir, args);
    assert!(out.status.success(), "{args:?} {out:?}");
    String::from_utf8(out.stdout).unwrap().trim_end().into()
}

impl Rig {
    /// `make` gets the home and a folder with a repository in `main`, and says where the project is.
    fn with(make: impl Fn(&Path, &Path) -> String) -> Rig {
        let temp = tempfile::tempdir().unwrap();
        let top = temp.path().canonicalize().unwrap();
        let home = top.join("home");
        let main = top.join("main");
        fs::create_dir(&home).unwrap();
        fs::write(
            home.join(".gitconfig"),
            "[user]\nname = Ann\nemail = ann@b.c\n[init]\ndefaultBranch = main\n",
        )
        .unwrap();
        for dir in ["pkg/src", "other"] {
            fs::create_dir_all(main.join(dir)).unwrap();
        }
        for file in ["a.txt", "b.txt", "pkg/src/p.txt", "other/o.txt"] {
            fs::write(main.join(file), "one\ntwo\nthree\nfour\nfive\nsix\n").unwrap();
        }
        fs::write(main.join(".gitignore"), "out/\n").unwrap();
        good(&home, &main, &["init", "-q"]);
        good(&home, &main, &["add", "."]);
        good(&home, &main, &["commit", "-qm", "first"]);
        let project = top.join(make(&home, &top));
        let layers = open(&top, &project);
        Rig {
            temp,
            project,
            layers,
            next: 1,
            chain: vec![],
        }
    }
    fn new() -> Rig {
        Rig::with(|_, _| "main".into())
    }
    fn home(&self) -> PathBuf {
        self.temp.path().canonicalize().unwrap().join("home")
    }
    fn git(&self, args: &str) -> String {
        good(
            &self.home(),
            &self.project,
            &args.split(' ').collect::<Vec<_>>(),
        )
    }
    fn write(&self, path: &str, text: &str) {
        fs::write(self.project.join(path), text).unwrap();
    }
    fn text(&self, path: &str) -> String {
        fs::read_to_string(self.project.join(path)).unwrap_or_default()
    }
    /// One step of the agent, on top of the last.
    async fn step(&mut self, command: &str) -> LayerId {
        let id = self.next;
        self.next += 1;
        self.layers.begin(id, &self.chain).await.unwrap();
        let (out, _) = mpsc::channel(1);
        let cmd = Exec {
            command: command.into(),
            timeout_secs: 60,
            network: false,
        };
        let done = self.layers.exec(id, cmd, out, CancellationToken::new());
        let done = done.await.unwrap();
        assert_eq!(done.code, Some(0), "{command}: {}", done.output);
        self.layers.commit(id).await.unwrap();
        self.chain.push(id);
        id
    }
    async fn plan(&self) -> CommitPlan {
        self.layers.plan_commits(self.last()).await.unwrap()
    }
    fn last(&self) -> LayerId {
        *self.chain.last().unwrap()
    }
    async fn apply(&self, refs: bool) -> (String, Brought) {
        let take = self.plan().await.take(refs);
        self.layers.apply_with(self.last(), &take).await.unwrap()
    }
    /// All that git holds and all that lies in the folder.
    fn all(&self) -> String {
        let files = ["a.txt", "b.txt", "c.txt", "src/p.txt"].map(|f| self.text(f));
        [
            self.git("for-each-ref"),
            fs::read_to_string(self.head()).unwrap(),
            self.git("ls-files -s"),
            self.git("status --porcelain"),
            files.join("--"),
        ]
        .join("\n")
    }
    fn head(&self) -> PathBuf {
        self.project.join(self.git("rev-parse --git-path HEAD"))
    }
    fn clean(&self) {
        assert_eq!(self.git("status --porcelain"), "");
        good(&self.home(), &self.project, &["fsck", "--strict"]);
        let lock = self.head().with_file_name("index.lock");
        assert!(!lock.exists());
        let left: Vec<_> = fs::read_dir(self.head().parent().unwrap())
            .unwrap()
            .filter(|e| {
                let name = e.as_ref().unwrap().file_name();
                name.to_string_lossy().contains("rewind")
            })
            .collect();
        assert!(left.is_empty(), "{left:?}");
        assert!(!self.temp.path().join("data/commits.lock").exists());
    }
}

fn open(top: &Path, project: &Path) -> Layers {
    let opts = Options::default();
    let mut vars = vars();
    vars.retain(|v| v.0 != "XDG_CONFIG_HOME" && v.0 != "XDG_DATA_HOME");
    Layers::open_as(project, &top.join("data"), opts, &top.join("home"), vars).unwrap()
}

const COMMIT: &str =
    "sed -i s/one/1/ a.txt; echo new > c.txt; git add .; git commit -qm 'Second one

With more to say.'; sed -i s/two/2/ b.txt; git commit -qam third";

#[tokio::test(flavor = "multi_thread")]
async fn commits_come_with_the_files_and_go_again() {
    let mut r = Rig::new();
    let before = r.all();
    r.step(COMMIT).await;
    let plan = r.plan().await;
    assert_eq!((plan.branch.as_deref(), &plan.held), (Some("main"), &None));
    assert!(plan.notes.is_empty() && plan.refs.is_empty(), "{plan:?}");
    let brief = plan.commits.iter().map(|c| (&*c.message, &c.files[..]));
    assert_eq!(
        brief.collect::<Vec<_>>(),
        [
            (
                "Second one\n\nWith more to say.",
                &[
                    ("a.txt".into(), ChangeKind::Modified),
                    ("c.txt".into(), ChangeKind::Added)
                ][..]
            ),
            ("third", &[("b.txt".into(), ChangeKind::Modified)][..]),
        ]
    );
    assert_eq!(plan.commits[0].author, "Ann <ann@b.c>");
    assert_eq!(r.all(), before, "looking changes nothing");

    // Without a yes to them they stay where they are.
    let (id, _) = r.layers.apply_with(1, &Take::default()).await.unwrap();
    assert_eq!(r.git("log --format=%s"), "first");
    r.layers.unapply(&id).await.unwrap();
    assert_eq!(r.all(), before);

    let (id, brought) = r.apply(false).await;
    assert_eq!(
        (brought.commits, brought.branch.as_deref()),
        (2, Some("main"))
    );
    assert!(brought.notes.is_empty(), "{brought:?}");
    assert_eq!(r.git("log --format=%s"), "third\nSecond one\nfirst");
    assert_eq!(r.git("rev-parse HEAD"), plan.commits[1].id);
    assert_eq!(r.text("c.txt"), "new\n");
    r.clean();
    assert!(r.plan().await.is_empty());

    assert_eq!(r.layers.unapply_all(&id).await.unwrap(), None);
    assert_eq!(r.all(), before);
    r.clean();

    // And once more, in a session that was opened again.
    r.layers = {
        let top = r.temp.path().canonicalize().unwrap();
        // The old one holds the lock.
        let spare = tempfile::tempdir().unwrap();
        r.layers = open(&spare.path().canonicalize().unwrap(), &r.project);
        open(&top, &r.project)
    };
    assert_eq!(r.apply(false).await.1.commits, 2);
    r.clean();
}

#[tokio::test(flavor = "multi_thread")]
async fn it_goes_on_from_commit_to_commit() {
    let mut r = Rig::new();
    r.step("git status").await;
    // Files alone, that the user commits by hand. The index of the agent is an old one by now.
    r.step("sed -i s/one/1/ a.txt").await;
    r.apply(false).await;
    r.git("commit -qam mine");
    r.step("git status --porcelain; test -z \"$(git status --porcelain)\"")
        .await;
    r.step("sed -i s/two/2/ a.txt; git commit -qam agent").await;
    let plan = r.plan().await;
    assert_eq!((plan.commits.len(), &plan.held), (1, &None));
    let (first, _) = r.apply(false).await;
    assert_eq!(r.git("log --format=%s"), "agent\nmine\nfirst");
    r.clean();
    // The user goes on, then the agent, then both again.
    r.write("b.txt", "all mine\n");
    r.git("commit -qam mine2");
    r.step("test -z \"$(git status --porcelain)\" && cat b.txt && echo x > c.txt && git add . && git commit -qm agent2")
        .await;
    let (second, _) = r.apply(false).await;
    assert_eq!(
        r.git("log --format=%s"),
        "agent2\nmine2\nagent\nmine\nfirst"
    );
    r.clean();
    let said = r.layers.unapply_all(&second).await.unwrap();
    assert_eq!((said, r.git("log -1 --format=%s")), (None, "mine2".into()));
    r.clean();
    // Of this one the user has gone on.
    let said = r.layers.unapply_all(&first).await.unwrap().unwrap();
    assert!(said.contains("1 commit stays on main"), "{said}");
    assert_eq!(r.git("log -1 --format=%s"), "mine2");
    assert_eq!(r.git("status --porcelain"), " M a.txt");
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_guessed_when_the_user_went_on() {
    for (what, why) in [
        ("commit -q --allow-empty -m mine", "main has moved"),
        ("switch -qc mine", "you have switched to mine"),
        ("rm -q --cached b.txt", "you have staged something"),
    ] {
        let mut r = Rig::new();
        r.step("sed -i s/one/1/ a.txt; git commit -qam \"it's done\"")
            .await;
        r.git(what);
        let (log, staged) = (r.git("log --all --format=%H%d"), r.git("ls-files -s"));
        let plan = r.plan().await;
        let held = plan.held.clone().unwrap();
        assert!(held.contains(why) && plan.tip.is_none(), "{held}");
        assert!(
            held.contains(r"git add -- a.txt && git commit -m 'it'\''s done'"),
            "{held}"
        );
        // Even if somebody asks for it.
        let take = Take {
            tip: Some(plan.commits[0].id.clone()),
            refs: vec![],
        };
        let (_, brought) = r.layers.apply_with(1, &take).await.unwrap();
        assert!(
            brought.commits == 0 && brought.notes.len() == 1,
            "{brought:?}"
        );
        assert!(r.text("a.txt").starts_with("1\n"));
        assert_eq!(
            (log, staged),
            (r.git("log --all --format=%H%d"), r.git("ls-files -s"))
        );
        // They can come on a branch of their own.
        let name = &plan.refs[0].name;
        assert_eq!(name, "refs/heads/rewind/main");
        let (_, brought) = r.layers.apply_with(1, &plan.take(true)).await.unwrap();
        assert_eq!(brought.refs, ["branch rewind/main"], "{brought:?}");
        assert_eq!(r.git("log -1 --format=%s rewind/main"), "it's done");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn someone_who_moves_the_branch_in_the_last_moment_wins() {
    let mut r = Rig::new();
    r.step(COMMIT).await;
    let take = r.plan().await.take(false);
    let found = r.layers.look_for_commits(1).await;
    r.git("commit -q --allow-empty -m quick");
    let (_, brought) = r.layers.inner.apply_all(1, found, &take).unwrap();
    assert!(
        brought.notes[0].contains("changed in this moment"),
        "{brought:?}"
    );
    assert_eq!(r.git("log --format=%s"), "quick\nfirst");
    assert_eq!(r.text("c.txt"), "new\n");
    // Another git at work.
    let mut r = Rig::new();
    r.step(COMMIT).await;
    r.write(".git/index.lock", "theirs");
    let (_, brought) = r.apply(false).await;
    assert!(
        brought.notes[0].contains("another git is at work"),
        "{brought:?}"
    );
    assert_eq!(r.text(".git/index.lock"), "theirs");
    assert_eq!(r.text("c.txt"), "new\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_user_has_staged_is_kept() {
    let mut r = Rig::new();
    r.write("b.txt", "staged\n");
    r.git("add b.txt");
    r.write("b.txt", "staged\nand not\n");
    let before = r.all();
    r.step("sed -i s/one/1/ a.txt; git commit -qm mine a.txt")
        .await;
    let (id, brought) = r.apply(false).await;
    assert_eq!(brought.commits, 1, "{brought:?}");
    assert_eq!(r.git("status --porcelain"), "MM b.txt");
    r.layers.unapply(&id).await.unwrap();
    assert_eq!(r.all(), before);
    // The agent commits all of it.
    r.step("git commit -qam all").await;
    let (id, brought) = r.apply(false).await;
    assert_eq!(brought.commits, 2, "{brought:?}");
    r.clean();
    r.layers.unapply(&id).await.unwrap();
    assert_eq!(r.all(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn branches_and_tags_are_offered() {
    let mut r = Rig::new();
    r.git("branch old");
    let before = r.all();
    r.step(
        "git tag -am 'the tag' v1; git switch -qc feature; echo f > c.txt; git add .; git commit -qm feature; \
         git branch side; git switch -q old; git commit -q --allow-empty -m hidden; git switch -q feature; \
         echo stash >> a.txt; git stash -q",
    )
    .await;
    let plan = r.plan().await;
    let brief = plan
        .refs
        .iter()
        .map(|n| (n.title(), n.switch, n.commits.len()));
    assert_eq!(
        brief.collect::<Vec<_>>(),
        [
            ("branch feature".into(), true, 1),
            ("branch side".into(), false, 1),
            ("tag v1".into(), false, 0)
        ]
    );
    assert!(plan.tip.is_none() && plan.held.is_none(), "{plan:?}");
    assert!(plan.notes[0].contains("branch old stay in"), "{plan:?}");
    // Not taken, nothing comes.
    let (id, _) = r.apply(false).await;
    assert_eq!(
        (r.git("branch"), r.git("tag")),
        ("* main\n  old".into(), String::new())
    );
    r.layers.unapply(&id).await.unwrap();
    assert_eq!(r.all(), before);

    let (id, brought) = r.apply(true).await;
    assert_eq!(brought.refs, ["branch feature", "branch side", "tag v1"]);
    assert_eq!(r.git("branch"), "* feature\n  main\n  old\n  side");
    assert_eq!(r.git("cat-file -t v1"), "tag");
    assert_eq!(r.git("log --format=%s main"), "first");
    assert_eq!(r.git("stash list"), "");
    r.clean();
    // A further commit on the branch, which is where the user is now.
    r.step("echo g > c.txt; git commit -qam more").await;
    let (more, brought) = r.apply(false).await;
    assert_eq!(
        (brought.commits, brought.branch.as_deref()),
        (1, Some("feature"))
    );
    r.clean();
    r.layers.unapply(&more).await.unwrap();
    assert_eq!(r.layers.unapply_all(&id).await.unwrap(), None);
    assert_eq!(r.all(), before);

    // One that the user made meanwhile is not touched.
    let plan = r.plan().await;
    r.git("tag v1");
    let NewRef { name, tip, .. } = plan.refs[2].clone();
    let take = Take {
        tip: None,
        refs: vec![(name, tip)],
    };
    let (_, brought) = r.layers.apply_with(r.last(), &take).await.unwrap();
    assert_eq!(
        (brought.refs.len(), brought.notes.len()),
        (0, 1),
        "{brought:?}"
    );
    assert_eq!(r.git("cat-file -t v1"), "commit");
}

#[tokio::test(flavor = "multi_thread")]
async fn it_works_where_the_repository_is_elsewhere() {
    let worktree = |home: &Path, top: &Path| {
        good(
            home,
            &top.join("main"),
            &["worktree", "add", "-q", "../wt", "-b", "feat"],
        );
        "wt".to_string()
    };
    let submodule = |home: &Path, top: &Path| {
        fs::create_dir(top.join("super")).unwrap();
        good(home, &top.join("super"), &["init", "-q"]);
        let url = top.join("main").display().to_string();
        good(
            home,
            &top.join("super"),
            &["submodule", "--quiet", "add", &url, "sub"],
        );
        good(
            home,
            &top.join("super/sub"),
            &["checkout", "-q", "--detach"],
        );
        "super/sub".to_string()
    };
    let part = |_: &Path, _: &Path| "main/pkg".to_string();
    type Make<'a> = &'a dyn Fn(&Path, &Path) -> String;
    let all: [(Make, &str, Option<&str>); 3] = [
        (&worktree, "a.txt", Some("feat")),
        (&submodule, "a.txt", None),
        (&part, "src/p.txt", Some("main")),
    ];
    for (make, file, branch) in all {
        let mut r = Rig::with(make);
        let before = r.all();
        let one =
            format!("sed -i s/one/1/ {file}; echo n > c.txt; git add .; git commit -qm second");
        r.step(&one).await;
        let plan = r.plan().await;
        assert_eq!((plan.commits.len(), &plan.held), (1, &None), "{plan:?}");
        let (id, brought) = r.apply(false).await;
        assert_eq!(brought.branch.as_deref(), branch);
        assert_eq!(r.git("log --format=%s"), "second\nfirst", "{brought:?}");
        r.clean();
        // An older step still sees what was there.
        let chain = std::mem::take(&mut r.chain);
        r.step("test -z \"$(git status --porcelain)\" && test $(git log --format=%s) = first")
            .await;
        r.chain = chain;
        // The user goes on, and the agent after that.
        r.write("c.txt", "mine\n");
        r.git("commit -qam mine");
        r.step("test -z \"$(git status --porcelain)\" && echo m >> c.txt && git commit -qam third")
            .await;
        let (next, _) = r.apply(false).await;
        assert_eq!(r.git("log --format=%s"), "third\nmine\nsecond\nfirst");
        r.clean();
        r.layers.unapply(&next).await.unwrap();
        r.git("reset -q --hard HEAD~1");
        assert_eq!(r.layers.unapply_all(&id).await.unwrap(), None);
        assert_eq!(r.all(), before);
        if branch == Some("main") {
            r = Rig::with(make);
            r.step("cd ..; echo y > new; git add new; git commit -qm outside")
                .await;
            let held = r.plan().await.held.unwrap();
            assert!(held.contains("outside this folder"), "{held}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repository_without_commits_gets_its_first() {
    let mut r = Rig::with(|home, top| {
        fs::create_dir(top.join("fresh")).unwrap();
        good(home, &top.join("fresh"), &["init", "-q"]);
        fs::write(top.join("fresh/a.txt"), "mine\n").unwrap();
        "fresh".into()
    });
    let before = r.all();
    r.step("git add .; git commit -qm first").await;
    let (id, brought) = r.apply(false).await;
    assert_eq!(brought.commits, 1, "{brought:?}");
    r.clean();
    assert_eq!(r.layers.unapply_all(&id).await.unwrap(), None);
    assert_eq!(r.all(), before);
    // And a folder without one is told.
    let mut r = Rig::with(|_, top| {
        fs::create_dir(top.join("plain")).unwrap();
        "plain".into()
    });
    r.step("echo x > a.txt; git init -q; git add .; git commit -qm first")
        .await;
    let held = r.plan().await.held.unwrap();
    assert!(held.contains("has no git repository"), "{held}");
}

#[tokio::test(flavor = "multi_thread")]
async fn commits_that_would_not_match_the_folder_are_held() {
    for (command, why) in [
        (
            "mkdir out; echo x > out/x; git add -f out/x; git commit -qm x",
            "out/x",
        ),
        ("git commit -q --amend -m other", "rewritten"),
        (
            "mkfifo pipe; git -c core.hooksPath=/dev/null commit -q --allow-empty -m fine",
            "",
        ),
    ] {
        let mut r = Rig::new();
        r.step(command).await;
        let plan = r.plan().await;
        match why {
            "" => assert_eq!((plan.held, plan.commits.len()), (None, 1)),
            why => assert!(
                plan.held.as_ref().is_some_and(|h| h.contains(why)),
                "{plan:?}"
            ),
        }
    }
    // What was not committed, and edits of the user, are changes like any other.
    let mut r = Rig::new();
    r.step("sed -i s/one/1/ a.txt; git commit -qam x; sed -i s/two/2/ a.txt")
        .await;
    r.write("a.txt", "one\ntwo\nthree\nfour\nfive\nmine\n");
    let plan = r.plan().await;
    assert!(
        plan.notes[0].contains("not all of it is committed: a.txt"),
        "{plan:?}"
    );
    let (_, brought) = r.apply(false).await;
    assert_eq!(brought.commits, 1, "{brought:?}");
    assert_eq!(r.git("show HEAD:a.txt"), "1\ntwo\nthree\nfour\nfive\nsix");
    assert_eq!(r.text("a.txt"), "1\n2\nthree\nfour\nfive\nmine\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn no_program_of_the_repository_runs_and_signing_is_told() {
    let mut r = Rig::with(|home, top| {
        good(
            home,
            &top.join("main"),
            &["config", "commit.gpgsign", "true"],
        );
        "main".into()
    });
    let ran = r.temp.path().canonicalize().unwrap().join("ran");
    let hook = format!("#!/bin/sh\ntouch {}\n", ran.display());
    for name in [
        "reference-transaction",
        "post-index-change",
        "post-checkout",
        "fsmonitor",
    ] {
        r.write(&format!(".git/hooks/{name}"), &hook);
        let path = r.project.join(".git/hooks").join(name);
        fs::set_permissions(path, PermissionsExt::from_mode(0o755)).unwrap();
    }
    r.git("config core.fsmonitor .git/hooks/fsmonitor");
    let _ = fs::remove_file(&ran);
    let config = r.text(".git/config");
    r.step(
        "echo evil > .git/hooks/pre-commit; git config core.pager evil; git remote add evil http://x; \
         git -c core.fsmonitor=false commit -qam 'nothing' --allow-empty; git -c core.fsmonitor=false switch -qc new",
    )
    .await;
    let plan = r.plan().await;
    assert!(
        plan.notes[0].contains("not signed") && plan.notes[0].contains("--exec"),
        "{plan:?}"
    );
    let (id, brought) = r.apply(true).await;
    assert_eq!((brought.commits, brought.refs.len()), (1, 1), "{brought:?}");
    r.layers.unapply(&id).await.unwrap();
    assert!(!ran.exists());
    assert_eq!(r.text(".git/config"), config);
    assert!(!r.project.join(".git/hooks/pre-commit").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn many_commits_come_as_one_pack() {
    let mut r = Rig::new();
    r.step("for i in $(seq 60); do echo $i > c.txt; git add .; git commit -qm \"c $i\"; done")
        .await;
    let (_, brought) = r.apply(false).await;
    assert_eq!(brought.commits, 60);
    r.clean();
}

/// What a crash leaves at each point, and what the next start makes of it.
#[tokio::test(flavor = "multi_thread")]
async fn a_crash_leaves_no_half_state() {
    // Cut off after the branch moved and before the index did.
    let mut r = Rig::new();
    r.step(COMMIT).await;
    let before = r.git("rev-parse HEAD");
    let (id, _) = r.apply(false).await;
    let after = r.git("rev-parse HEAD");
    let dir = r.temp.path().join("data/backups").join(&id);
    let note = dir.join("commits.json");
    let state = |s: &str| {
        let mut json: serde_json::Value = fsx::load(&note).unwrap();
        json["state"] = s.into();
        fsx::save(&note, &json).unwrap();
    };
    let index = |name: &str| fs::copy(dir.join(name), r.project.join(".git/index")).unwrap();
    let mend = || r.layers.inner.mend_git().unwrap();
    index("index.before");
    state("Started");
    mend();
    r.clean();
    assert_eq!(r.git("rev-parse HEAD"), after);
    // Before the branch moved, with our lock still there.
    r.git(&format!("update-ref HEAD {before}"));
    index("index.before");
    state("Started");
    let old = fs::read(r.project.join(".git/index")).unwrap();
    r.write(".git/index.lock", "ours");
    let held = serde_json::json!({
        "path": r.project.join(".git/index.lock"),
        "temp": r.project.join(".git/index.rewind-1"),
        "hash": fsx::hash(b"ours"),
    });
    fsx::save(&r.temp.path().join("data/commits.lock"), &held).unwrap();
    mend();
    assert!(!r.project.join(".git/index.lock").exists());
    assert_eq!(fs::read(r.project.join(".git/index")).unwrap(), old);
    assert_eq!(r.git("status --porcelain"), " M a.txt\n M b.txt\n?? c.txt");
    assert_eq!(r.git("rev-parse HEAD"), before);
    // The files are there, and the commits can still come.
    let (id, brought) = r.apply(false).await;
    assert_eq!(brought.commits, 2, "{brought:?}");
    r.clean();
    r.layers.unapply(&id).await.unwrap();
    assert_eq!(r.git("rev-parse HEAD"), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn other_kinds_of_repositories() {
    let kind = |args: &'static [&'static str]| {
        Rig::with(move |home, top| {
            let dir = top.join("other");
            fs::create_dir(&dir).unwrap();
            good(home, &dir, &[&["init", "-q"], args].concat());
            fs::write(dir.join("a.txt"), "one\n").unwrap();
            good(home, &dir, &["add", "."]);
            good(home, &dir, &["commit", "-qm", "first"]);
            good(home, &dir, &["pack-refs", "--all"]);
            "other".into()
        })
    };
    let mut r = kind(&["--object-format=sha256"]);
    // With a merge in it, and all in packs.
    r.step(
        "git switch -qc side; echo s > c.txt; git add .; git commit -qm side; git switch -q main; echo m >> a.txt; \
         git commit -qam main; git merge -q --no-edit side; git branch -qD side; git gc -q",
    )
    .await;
    let plan = r.plan().await;
    assert_eq!((plan.commits.len(), &plan.held), (3, &None), "{plan:?}");
    let (id, _) = r.apply(false).await;
    r.clean();
    assert_eq!(r.git("rev-list --count HEAD"), "4");
    r.layers.unapply(&id).await.unwrap();
    assert_eq!(r.git("rev-list --count HEAD"), "1");
    assert_eq!(r.git("status --porcelain"), "");
    assert_eq!(r.text("a.txt"), "one\n");
    // What cannot be read is said, and the files come all the same.
    for args in [&["--ref-format=reftable"][..], &[]] {
        let mut r = kind(args);
        if args.is_empty() {
            r.git("update-index --split-index");
        }
        r.step("echo two >> a.txt; git commit -qam second").await;
        let plan = r.plan().await;
        let held = plan.held.clone().unwrap_or_default();
        assert!(
            held.contains("does not know") && plan.tip.is_none(),
            "{plan:?}"
        );
        r.apply(false).await;
        assert_eq!(r.git("status --porcelain"), " M a.txt");
        assert_eq!(r.git("log --format=%s"), "first");
    }
}

/// The files were put back by `restore` after a crash in the middle of an unapply.
#[tokio::test(flavor = "multi_thread")]
async fn restore_brings_the_branch_back_too() {
    let mut r = Rig::new();
    r.step(COMMIT).await;
    let before = r.all();
    let (id, _) = r.apply(false).await;
    let path = r
        .temp
        .path()
        .join("data/backups")
        .join(&id)
        .join("manifest.json");
    let mut json: serde_json::Value = fsx::load(&path).unwrap();
    json["state"] = "Undoing".into();
    fsx::save(&path, &json).unwrap();
    assert_eq!(r.layers.interrupted().await.unwrap().len(), 1);
    r.layers.restore(&id).await.unwrap();
    assert_eq!(r.all(), before);
    r.clean();
}
