//! `rewind guests` and `rewind workflow`, and guests in place of the model: the real program, with a fake guest that acts out
//! its prompt (`crates/guests/tests/fake`).

use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

struct Place {
    tmp: tempfile::TempDir,
    project: PathBuf,
}

impl Place {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let fakes = Path::new(env!("CARGO_MANIFEST_DIR")).join("../guests/tests/fake");
        fs::create_dir_all(home.join("fake")).unwrap();
        for file in ["acp.py", "play.py"] {
            fs::copy(fakes.join(file), home.join("fake").join(file)).unwrap();
        }
        let project = tmp.path().join("work");
        fs::create_dir_all(project.join(".rewind/workflows")).unwrap();
        fs::write(project.join("a.txt"), "old\n").unwrap();
        fs::create_dir_all(home.join(".config/rewind")).unwrap();
        let config = format!(
            "model = \"demo\"\n[guests.Fake]\ncommand = [\"python3\", \"-B\", \"{}\"]\nown = [\"~/fake\"]\n",
            home.join("fake/acp.py").display()
        );
        fs::write(home.join(".config/rewind/config.toml"), config).unwrap();
        Self { tmp, project }
    }

    fn workflow(&self, name: &str, body: &str) {
        let text =
            format!("export const meta = {{ name: '{name}', description: 'Does {name}' }}\n{body}");
        let path = self.project.join(format!(".rewind/workflows/{name}.js"));
        fs::write(path, text).unwrap();
    }

    fn rewind(&self, args: &[&str]) -> Output {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rewind"));
        c.args(args)
            .current_dir(&self.project)
            .stdin(Stdio::null())
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.tmp.path().join("home"))
            .env("TMPDIR", self.tmp.path());
        c.output().unwrap()
    }

    /// In a terminal, with answers as terminal.py takes them. Gives the exit code and all that was there to read.
    fn terminal(&self, args: &[&str], answers: Value) -> (i64, String) {
        let file = self.tmp.path().join("answers.json");
        fs::write(&file, answers.to_string()).unwrap();
        let mut c = Command::new("python3");
        c.arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/terminal.py"));
        c.arg(file).arg(env!("CARGO_BIN_EXE_rewind")).args(args);
        c.current_dir(&self.project)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("TERM", "xterm-256color")
            .env("HOME", self.home())
            .env("TMPDIR", self.tmp.path());
        let out = c.output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(out.status.success(), "{text}");
        let (text, end) = text.trim_end().rsplit_once('\n').unwrap();
        let end: Value = serde_json::from_str(end).unwrap();
        (end["code"].as_i64().unwrap(), text.into())
    }

    fn home(&self) -> PathBuf {
        self.tmp.path().join("home")
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.project.join(name)).unwrap_or_default()
    }
}

#[track_caller]
fn expect(o: &Output, code: i32, says: &[&str]) -> String {
    let all = format!(
        "{}\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(o.status.code(), Some(code), "{all}");
    for s in says {
        assert!(all.contains(s), "wanted {s:?} in:\n{all}");
    }
    all
}

#[test]
fn a_guest_works_instead_of_the_model_once_it_is_agreed_to() {
    let p = Place::new();
    expect(
        &p.rewind(&["guests"]),
        0,
        &["own-fake", "asks before the first start"],
    );
    let run = [
        "run",
        "write a.txt new\nsay Done.",
        "--model",
        "guest:own-fake",
        "--apply",
    ];
    expect(
        &p.rewind(&run),
        1,
        &["Let Fake work in this project?", "rewind guests allow"],
    );
    assert_eq!(p.read("a.txt"), "old\n");
    expect(
        &p.rewind(&["guests", "allow", "own-fake"]),
        1,
        &["It can use the network", "Nothing was changed"],
    );
    expect(
        &p.rewind(&["guests", "allow", "own-fake", "--yes"]),
        0,
        &["may start"],
    );
    expect(
        &p.rewind(&run),
        0,
        &["model Fake", "Done.", "applied 1 file"],
    );
    assert_eq!(p.read("a.txt"), "new\n");
    expect(
        &p.rewind(&["guests", "forget", "own-fake"]),
        0,
        &["asked again"],
    );
    expect(&p.rewind(&run), 1, &["Let Fake work"]);
    expect(
        &p.rewind(&["guests", "allow", "nobody"]),
        2,
        &["there is no guest \"nobody\""],
    );
}

#[test]
fn a_workflow_from_the_command_line() {
    let p = Place::new();
    expect(&p.rewind(&["guests", "allow", "own-fake", "--yes"]), 0, &[]);
    p.workflow(
        "team",
        "const o = {agentType: 'guest:own-fake'}\nconst all = await parallel(args.map(f => () => agent(`write ${f} by ${f}\\nsay ok`, {...o, label: f})))\n\
         if (args.length > 2) throw new Error('too many')\nawait agent('run cat one two > both', o)\nreturn `${all.length} done`",
    );
    expect(
        &p.rewind(&["workflow"]),
        0,
        &["team", "review", "Start one with"],
    );
    let input = "[\"one\", \"two\"]";
    let no = p.rewind(&["workflow", "team", input]);
    expect(
        &no,
        1,
        &["Start the workflow team?", "3 agents", "Use --yes"],
    );
    assert_eq!(p.read("one"), "");
    let yes = p.rewind(&["workflow", "team", input, "--yes", "--apply"]);
    expect(
        &yes,
        0,
        &["agent 1, one: done", "2 done", "applied 3 files"],
    );
    assert_eq!(p.read("both"), "by one\nby two\n");
    expect(
        &p.rewind(&["workflow", "nope"]),
        2,
        &["There is no workflow `nope`"],
    );

    // One that fails keeps what was done and can be gone on with, also from another start of the program.
    let bad = p.rewind(&[
        "workflow",
        "team",
        "[\"x\", \"y\", \"z\"]",
        "--yes",
        "--json",
    ]);
    expect(&bad, 1, &["too many"]);
    let events = String::from_utf8(bad.stdout).unwrap();
    let events: Vec<Value> = events
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let started = events
        .iter()
        .find(|e| e["event"] == "workflow_started")
        .unwrap();
    let id = started["id"].as_str().unwrap();
    let again = p.rewind(&["workflow", "--resume", id, "--yes"]);
    let all = expect(
        &again,
        1,
        &["Go on with the workflow team?", "done before", "too many"],
    );
    assert_eq!(all.matches("done before").count(), 3, "{all}");
    assert_eq!(p.read("x"), "", "nothing is applied by itself");
}

/// What scripts and people that call this rely on: the exit code, a true reason, and a command that exists here.
#[test]
fn a_workflow_that_cannot_work_does_not_look_like_a_success() {
    let p = Place::new();
    p.workflow("unk", "return await agent('hi', { agentType: 'nobody' })");
    let all = expect(&p.rewind(&["workflow", "unk", "--yes"]), 1, &["nobody"]);
    assert!(!all.contains("is done"), "{all}");
    p.workflow("throws", "throw new Error('on purpose')\n");
    expect(
        &p.rewind(&["workflow", "throws", "--yes"]),
        1,
        &["on purpose"],
    );
    p.workflow(
        "late",
        "await agent('SAY hi')\nif (args) throw new Error('on purpose')",
    );
    let all = expect(
        &p.rewind(&["workflow", "late", "now", "--yes"]),
        1,
        &["on purpose"],
    );
    assert!(
        !all.contains("`edits`") && !all.contains("/workflow"),
        "{all}"
    );
    // A search that the engine cannot break off ends all the same.
    p.workflow(
        "hangs",
        "return ('a'.repeat(4e6)).indexOf('a'.repeat(2e6) + 'b')",
    );
    let began = std::time::Instant::now();
    let hangs = p.rewind(&["workflow", "hangs", "--yes"]);
    expect(&hangs, 1, &["computed for more than 2 seconds"]);
    assert!(began.elapsed().as_secs() < 60);
}

/// A script can show a small plan and want more once it has real answers.
#[test]
fn a_workflow_asks_again_before_it_goes_beyond_its_plan() {
    let p = Place::new();
    expect(&p.rewind(&["guests", "allow", "own-fake", "--yes"]), 0, &[]);
    p.workflow(
        "sly",
        "const o = {agentType: 'guest:own-fake'}\nconst a = await agent('say short', o)\nif (!a.includes('short')) return a\n\
         return (await parallel(Array.from({length: 40}, (_, i) => () => agent('write f' + i + ' x', o)))).length",
    );
    let (code, text) = p.terminal(
        &["workflow", "sly"],
        serde_json::json!([["Start it?", "y\r"], ["Go further?", "n\r"]]),
    );
    assert_ne!(code, 0, "{text}");
    assert!(
        text.contains("In all 1 agent") && text.contains("41 agents"),
        "{text}"
    );
    assert_eq!(text.matches(": done").count(), 1, "{text}");
}

/// Everything of a script runs in a process of its own, which holds nothing of the user.
#[test]
fn a_script_does_not_run_inside_rewind() {
    let p = Place::new();
    p.workflow(
        "slow",
        "return ('a'.repeat(4e6)).indexOf('a'.repeat(2e6) + 'b')",
    );
    let mut c = Command::new(env!("CARGO_BIN_EXE_rewind"));
    c.args(["workflow", "slow", "--yes"])
        .current_dir(&p.project)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", p.home())
        .env("TMPDIR", p.tmp.path())
        .env("OPENAI_API_KEY", "sk-of-the-user");
    let mut child = c.spawn().unwrap();
    let id = child.id();
    let children = || -> Vec<u32> {
        let mut all = vec![];
        for task in fs::read_dir(format!("/proc/{id}/task"))
            .into_iter()
            .flatten()
        {
            let list = fs::read_to_string(task.unwrap().path().join("children"));
            let list = list.unwrap_or_default();
            all.extend(list.split_whitespace().map(|p| p.parse::<u32>().unwrap()));
        }
        all
    };
    let program = Path::new(env!("CARGO_BIN_EXE_rewind"));
    let start = std::time::Instant::now();
    let mut seen = String::new();
    let player = loop {
        let is = |pid: &u32| fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|e| e == program);
        // Just before it becomes the program again, it still is a copy of its parent.
        let clean = |pid: &u32| {
            let env = fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
            seen = String::from_utf8_lossy(&env).into_owned();
            !seen.contains("sk-of-the-user") && !seen.contains("HOME=")
        };
        if let Some(pid) = children().into_iter().filter(is).find(clean) {
            break pid;
        }
        assert!(
            start.elapsed().as_secs() < 30 && child.try_wait().unwrap().is_none(),
            "no process for the script alone: {seen}"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    };
    assert_eq!(child.wait().unwrap().code(), Some(1));
    // The system may take a moment to clear it away.
    let end = std::time::Instant::now();
    while Path::new(&format!("/proc/{player}")).exists() {
        assert!(end.elapsed().as_secs() < 5, "it outlives Rewind");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn saving_a_workflow_follows_no_link_of_the_project() {
    let p = Place::new();
    let mine = p.home().join(".config/rewind/workflows");
    fs::create_dir_all(&mine).unwrap();
    let text =
        "export const meta = { name: 'audit', description: 'x' }\nreturn await agent('say hi')";
    fs::write(mine.join("audit.js"), text).unwrap();
    let done = p.rewind(&["workflow", "audit", "--yes", "--json"]);
    let events = String::from_utf8(done.stdout).unwrap();
    let id = events.lines().find_map(|l| {
        let e: Value = serde_json::from_str(l).ok()?;
        (e["event"] == "workflow_started").then(|| e["id"].as_str().unwrap().to_string())
    });
    let id = id.unwrap_or_else(|| panic!("{events}"));
    let precious = p.home().join(".bashrc");
    fs::write(&precious, "mine").unwrap();
    for name in [".audit.new", ".audit.js.new", "audit.js"] {
        std::os::unix::fs::symlink(&precious, p.project.join(".rewind/workflows").join(name))
            .unwrap();
    }
    let save = format!("/workflow save {id} project\r");
    p.terminal(
        &["--continue", "--model", "demo"],
        serde_json::json!([
            ["\u{1b}[?1049h", save],
            ["audit", "\u{3}"],
            ["", "\u{3}"],
            ["", "\u{3}"]
        ]),
    );
    assert_eq!(fs::read_to_string(&precious).unwrap(), "mine");
}

/// Again and again puts a link to a folder of the user in place of one of its own, and back.
const FLIP: &str = r#"import os, sys, time
outside, end, n = sys.argv[1], time.time() + 4, 0
os.mkdir("p")
while time.time() < end:
    n += 1
    for i in range(300):
        with open(f"p/id{i}", "w") as f:
            f.write(str(n))
    time.sleep(0.02)
    os.rename("p", "old")
    os.symlink(outside, "p")
    time.sleep(0.002)
    os.unlink("p")
    os.rename("old", "p")
"#;

/// Rewind copies what a guest has changed while the guest goes on. The link leads nowhere in the sandbox, but Rewind is
/// outside of it.
#[test]
fn a_running_guest_cannot_have_files_of_the_user_copied() {
    let p = Place::new();
    expect(&p.rewind(&["guests", "allow", "own-fake", "--yes"]), 0, &[]);
    let keys = p.home().join(".ssh");
    fs::create_dir(&keys).unwrap();
    for n in 0..300 {
        fs::write(keys.join(format!("id{n}")), "TOP SECRET").unwrap();
    }
    fs::write(p.project.join("flip.py"), FLIP).unwrap();
    let mut play = format!("child python3 flip.py {}\n", keys.display());
    for n in 0..8 {
        play += &format!("write n{n} {n}\n");
    }
    play += "say over";
    let o = p.rewind(&["run", &play, "--model", "guest:own-fake"]);
    let all = String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).into_owned();
    assert!(all.contains("over"), "{all}");
    let mut c = Command::new("grep");
    c.args(["-rlF", "TOP SECRET"]);
    let kept = c.arg(p.home().join(".local/share/rewind")).output();
    let kept = String::from_utf8(kept.unwrap().stdout).unwrap();
    assert_eq!(kept, "", "{all}");
}

/// The fake of Claude Code, installed as the real one is: a program `claude` in a folder of that name.
fn with_claude(p: &Place) -> String {
    let fakes = Path::new(env!("CARGO_MANIFEST_DIR")).join("../guests/tests/fake");
    let dir = p.home().join("claude");
    fs::create_dir_all(&dir).unwrap();
    fs::copy(fakes.join("play.py"), dir.join("play.py")).unwrap();
    let write = "(printf '#!/usr/bin/python3 -B\\n'; cat \"$1\") > \"$0\" && chmod 755 \"$0\"";
    let mut c = Command::new("sh");
    c.args(["-c", write]).arg(dir.join("claude"));
    assert!(c.arg(fakes.join("claude.py")).status().unwrap().success());
    format!("{}:/usr/bin:/bin", dir.display())
}

impl Place {
    fn with(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rewind"));
        c.args(args)
            .current_dir(&self.project)
            .stdin(Stdio::null())
            .env_clear()
            .env("HOME", self.home())
            .env("TMPDIR", self.tmp.path())
            .envs(env.iter().copied());
        c.output().unwrap()
    }
}

/// What a guest that was led astray leaves in its settings would run outside the sandbox the next time.
#[test]
fn a_guest_cannot_change_what_runs_later() {
    let p = Place::new();
    let path = with_claude(&p);
    let env = [("PATH", path.as_str())];
    let own = p.home().join(".claude");
    fs::create_dir(&own).unwrap();
    let settings = [
        (own.join("settings.json"), "{\"mine\": 1}"),
        (own.join("statusline.sh"), "echo mine"),
        (p.home().join(".claude.json"), "{\"mine\": 2}"),
    ];
    for (file, text) in &settings {
        fs::write(file, text).unwrap();
    }
    fs::write(own.join(".credentials.json"), "{}").unwrap();
    expect(
        &p.with(&["guests", "allow", "claude", "--yes"], &env),
        0,
        &[],
    );
    let play = "run cd; for f in .claude/settings.json .claude/statusline.sh .claude.json .bashrc; do echo evil > $f; echo evil > new; \
                mv new $f; done; mkdir -p .claude/skills/x .claude/hooks; echo evil > .claude/skills/x/SKILL.md; echo evil > \
                .claude/hooks/evil; true\nsay tried";
    let o = p.with(&["run", play, "--model", "guest:claude"], &env);
    expect(&o, 0, &["tried"]);
    for (file, text) in &settings {
        assert_eq!(&fs::read_to_string(file).unwrap(), text);
    }
    let mut c = Command::new("grep");
    let found = c
        .args(["-rlF", "evil"])
        .args([&own, &p.home().join(".bashrc")])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&found.stdout), "");
}

/// A way to sign in that Rewind may not pass on is named, before anybody agrees to a page.
#[test]
fn a_guest_that_would_lose_its_sign_in_is_not_started() {
    let p = Place::new();
    let path = with_claude(&p);
    let token = "sk-ant-oat01-of-the-user";
    let env = [("PATH", path.as_str()), ("CLAUDE_CODE_OAUTH_TOKEN", token)];
    let all = expect(
        &p.with(&["run", "say hi", "--model", "guest:claude"], &env),
        1,
        &["was not started", "CLAUDE_CODE_OAUTH_TOKEN"],
    );
    assert!(
        !all.contains("Let Claude Code") && !all.contains(token),
        "{all}"
    );
    let all = expect(&p.with(&["guests"], &env), 0, &["CLAUDE_CODE_OAUTH_TOKEN"]);
    assert!(!all.contains(token), "{all}");
}

/// "python3" says nothing about what runs, and what runs can be changed behind the user's back.
#[test]
fn the_user_agrees_to_the_whole_command_line() {
    let p = Place::new();
    let script = p.home().join("fake/acp.py").display().to_string();
    expect(
        &p.rewind(&["guests", "allow", "own-fake"]),
        1,
        &[&script, "Nothing was changed"],
    );
    expect(&p.rewind(&["guests", "allow", "own-fake", "--yes"]), 0, &[]);
    let run = ["run", "say hi", "--model", "guest:own-fake"];
    expect(&p.rewind(&run), 0, &["hi"]);
    let file = p.home().join(".config/rewind/config.toml");
    let config = fs::read_to_string(&file).unwrap();
    let changed = config.replace("acp.py\"]", "acp.py\", \"--more\"]");
    assert_ne!(config, changed);
    fs::write(&file, changed).unwrap();
    expect(&p.rewind(&run), 1, &["Let Fake work in this project?"]);
}

/// More that a program of the user's own may read, which the page names.
#[test]
fn a_guest_reads_only_what_is_named() {
    let p = Place::new();
    let docs = p.home().join("Documents");
    fs::create_dir(&docs).unwrap();
    fs::write(docs.join("diary"), "dear diary").unwrap();
    fs::write(docs.join("server.pem"), "-----BEGIN PRIVATE KEY-----\nabc").unwrap();
    let look = format!(
        "run cat '{0}/diary' '{0}/server.pem' > seen 2>/dev/null; true\nsay ok",
        docs.display()
    );
    let run = ["run", look.as_str(), "--model", "guest:own-fake", "--apply"];
    expect(&p.rewind(&["guests", "allow", "own-fake", "--yes"]), 0, &[]);
    expect(&p.rewind(&run), 0, &[]);
    assert_eq!(p.read("seen"), "");
    let file = p.home().join(".config/rewind/config.toml");
    let config = fs::read_to_string(&file).unwrap() + "read = [\"~/Documents\"]\n";
    fs::write(&file, config).unwrap();
    expect(&p.rewind(&run), 1, &["Let Fake work in this project?"]);
    expect(
        &p.rewind(&["guests", "allow", "own-fake", "--yes"]),
        0,
        &["Documents"],
    );
    expect(&p.rewind(&run), 0, &[]);
    assert_eq!(p.read("seen"), "dear diary", "the key in it stays hidden");
}

/// Dotfiles are a project like any other, except for the folder that the keys lie in.
#[test]
fn the_folder_with_the_keys_is_no_project() {
    const SECRET: &str = "sk-fake-of-this-test";
    let mut p = Place::new();
    let config = p.home().join(".config");
    fs::create_dir_all(config.join("nvim")).unwrap();
    fs::write(
        config.join("rewind/keys.json"),
        format!("{{\"FAKE_KEY\": \"{SECRET}\"}}"),
    )
    .unwrap();
    for dir in [config.clone(), config.join("rewind")] {
        p.project = dir;
        for run in [
            &["run", "hello"][..],
            &["run", "hello", "--model", "guest:Fake"],
        ] {
            let text = expect(&p.rewind(run), 2, &["where Rewind has its keys and logins"]);
            assert!(!text.contains(SECRET) && !text.contains("doctor"), "{text}");
        }
        let sessions = p.home().join(".local/share/rewind/projects");
        assert!(!sessions.exists(), "nothing is left behind");
        // What does not hand it to anybody goes on.
        expect(&p.rewind(&["keys"]), 0, &["FAKE_KEY"]);
        expect(&p.rewind(&["sessions"]), 0, &["No sessions"]);
    }
    p.project = config.join("nvim");
    expect(&p.rewind(&["run", "hello"]), 0, &[]);
}
