//! The real program against the demo project: real sandbox, real files, scripted model. Everything lives in a
//! temporary folder, including the home folder the program sees.

use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const CHECK: &str = "python3 -m unittest";
const FIX: &str = "fix the failing tests";
/// A session that began with it.
const NAMED: &str = "Fix the failing tests";

struct Place {
    tmp: tempfile::TempDir,
    project: PathBuf,
}

impl Place {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("home")).unwrap();
        let project = tmp.path().join("cart");
        rw_llm::scripted::demo_project(&project).unwrap();
        Self { tmp, project }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rewind"));
        c.args(args)
            .current_dir(&self.project)
            .stdin(Stdio::null())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", self.tmp.path().join("home"))
            .env("TMPDIR", self.tmp.path());
        c
    }

    fn rewind(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn config(&self, text: &str) {
        let dir = self.tmp.path().join("home/.config/rewind");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("config.toml"), text).unwrap();
    }

    fn files(&self) -> BTreeMap<String, String> {
        let entries = fs::read_dir(&self.project).unwrap();
        entries
            .map(|e| e.unwrap())
            .map(|e| {
                (
                    e.file_name().into_string().unwrap(),
                    fs::read_to_string(e.path()).unwrap(),
                )
            })
            .collect()
    }

    fn tests_pass(&self) -> bool {
        let mut c = Command::new("python3");
        c.args(["-B", "-m", "unittest"]).current_dir(&self.project);
        c.output().unwrap().status.success()
    }
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}
fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}
#[track_caller]
fn expect(o: &Output, code: i32, says: &str) {
    assert_eq!(o.status.code(), Some(code), "{}\n{}", out(o), err(o));
    assert!(err(o).contains(says), "wanted {says:?} in:\n{}", err(o));
}
fn events(o: &Output) -> Vec<Value> {
    out(o)
        .lines()
        .map(|l| serde_json::from_str(l).expect(l))
        .collect()
}

#[test]
fn race_of_three_then_apply() {
    let p = Place::new();
    let before = p.files();
    assert!(!p.tests_pass(), "the demo starts out broken");

    let o = p.rewind(&[
        "run", FIX, "--model", "demo", "--race", "3", "--check", CHECK, "--json",
    ]);
    expect(&o, 0, "");
    assert_eq!(p.files(), before, "nothing may change without --apply");
    let ev = events(&o);
    assert_eq!(ev[0]["event"], "ready");
    let mut passed: Vec<_> = ev
        .iter()
        .filter_map(|e| Some((e["run"].as_u64()?, e["state"]["done"]["passed"].as_bool()?)))
        .collect();
    passed.sort();
    assert_eq!(passed, [(1, false), (2, true), (3, true)]);
    let last = ev.last().unwrap();
    assert_eq!(
        (&last["event"], &last["exit_code"]),
        (&"finished".into(), &0.into())
    );
    assert!(last["applied"].is_null());
    // Lane 2 changes one comparison, lane 3 rewrites the module, so the smaller one wins.
    let winner = last["step"].as_u64().unwrap();
    let step = ev
        .iter()
        .find(|e| e["event"] == "step_added" && e["step"]["id"] == winner)
        .unwrap();
    assert_eq!(step["step"]["run"], 2);
    let shell = ev
        .iter()
        .filter(|e| e["event"] == "step_added" && e["step"]["run"] == 2);
    let shell: Vec<_> = shell
        .flat_map(|e| e["step"]["changes"].as_array().unwrap())
        .filter(|c| c["by_shell"] == true)
        .map(|c| c["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        shell,
        ["sample_receipt.txt"],
        "a file changed by a shell command is tracked"
    );

    let o = p.rewind(&[
        "run", FIX, "--model", "demo", "--race", "3", "--check", CHECK, "--apply",
    ]);
    expect(&o, 0, "applied 2 files");
    assert!(err(&o).contains("attempt 2 won"), "{}", err(&o));
    let mut want = before.clone();
    want.insert(
        "cart.py".into(),
        before["cart.py"].replace("quantity > minimum:", "quantity >= minimum:"),
    );
    let receipt = "  3 x Mug           36.00  0% off\n      add 2 more for a bigger discount\n 10 x Notebook      \
                   40.50  10% off\n      add 15 more for a bigger discount\n 25 x Pencil        16.00  20% off\n      \
                   Total         92.50\n";
    want.insert("sample_receipt.txt".into(), receipt.into());
    assert_ne!(want["cart.py"], before["cart.py"]);
    assert_eq!(p.files(), want);
    assert!(p.tests_pass());

    let o = p.rewind(&["sessions"]);
    assert_eq!(out(&o).matches(NAMED).count(), 2, "{}", out(&o));
}

#[test]
fn a_single_run_and_its_check() {
    let p = Place::new();
    let before = p.files();
    // The first lane of the demo gets it wrong on purpose.
    let o = p.rewind(&["run", FIX, "--model", "demo", "--check", CHECK, "--apply"]);
    expect(&o, 3, "nothing was applied");
    assert_eq!(p.files(), before);

    let o = p.rewind(&["run", "hello", "--model", "demo"]);
    expect(&o, 0, "no files changed");
    assert!(!err(&o).contains("applied"), "{}", err(&o));

    let o = p.rewind(&["run", FIX, "--model", "demo"]);
    expect(&o, 0, "M cart.py");
    assert!(out(&o).contains("Don't apply this attempt"), "{}", out(&o));
    assert_eq!(p.files(), before);

    let mut c = p.command(&["run", "-", "--model", "demo", "--apply"]);
    let mut child = c
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(FIX.as_bytes())
        .unwrap();
    let o = child.wait_with_output().unwrap();
    expect(&o, 0, "applied 2 files");
    assert!(p.files()["cart.py"].contains("(4, 5), (9, 10), (24, 20)"));
}

#[test]
fn an_edit_made_meanwhile_is_not_overwritten() {
    let p = Place::new();
    let mine = "# mine\n";
    // The check runs last, in the sandbox, so it can hold the run open while the real file changes.
    let check = format!("sleep 2; {CHECK}");
    let args = [
        "run", FIX, "--model", "demo", "--race", "2", "--check", &check, "--apply", "--json",
    ];
    let mut c = p.command(&args);
    let mut child = c
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    lines
        .by_ref()
        .map(|l| l.unwrap())
        .find(|l| l.contains("\"checking\"") && l.contains("\"run\":2"))
        .unwrap();
    fs::write(p.project.join("cart.py"), mine).unwrap();
    let last = lines.last().unwrap().unwrap();
    assert!(last.contains("\"exit_code\":4"), "{last}");
    assert_eq!(child.wait().unwrap().code(), Some(4));
    assert_eq!(p.files()["cart.py"], mine);
}

#[test]
fn stopping_leaves_the_project_alone_and_the_session_readable() {
    let p = Place::new();
    let before = p.files();
    let args = [
        "run", FIX, "--model", "demo", "--check", "sleep 60", "--json",
    ];
    let mut child = p
        .command(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    lines
        .by_ref()
        .map(|l| l.unwrap())
        .find(|l| l.contains("\"checking\""))
        .unwrap();
    let begun = Instant::now();
    let killed = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let last = lines.last().unwrap().unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(130));
    assert!(
        begun.elapsed() < Duration::from_secs(8),
        "took {:?}",
        begun.elapsed()
    );
    assert!(last.contains("\"exit_code\":130"), "{last}");
    assert_eq!(p.files(), before);
    let o = p.rewind(&["sessions"]);
    assert!(
        out(&o).contains(NAMED) && !out(&o).contains("(open)"),
        "{}",
        out(&o)
    );
}

#[test]
fn wrong_usage_is_explained() {
    let p = Place::new();
    let run = |args: &[&str]| p.rewind(args);
    expect(&run(&["run", FIX]), 2, "rewind demo");
    expect(&run(&["run", FIX]), 2, "ANTHROPIC_API_KEY");
    expect(
        &run(&["run", FIX, "--model", "gemini/x"]),
        2,
        "GEMINI_API_KEY",
    );
    expect(&run(&["run", " ", "--model", "demo"]), 2, "prompt is empty");
    expect(
        &run(&["run", FIX, "--model", "demo", "--race", "2", "--apply"]),
        2,
        "--check",
    );
    expect(
        &run(&["run", FIX, "--model", "demo", "--project", "/"]),
        2,
        "root of the whole system",
    );
    let home = p.tmp.path().join("home");
    expect(
        &run(&[
            "run",
            FIX,
            "--model",
            "demo",
            "--project",
            home.to_str().unwrap(),
        ]),
        2,
        "your home folder",
    );
    expect(&run(&["run", FIX, "--project", "/no/such"]), 2, "/no/such");
    expect(&run(&[]), 2, "not a terminal");
    expect(&run(&["demo"]), 2, "not a terminal");
    expect(&run(&["demo", "--model", "x"]), 2, "--model");
    expect(&run(&["sesions"]), 2, "rewind sessions");
    expect(&run(&["--new", "doctor"]), 2, "--continue and --session");
    expect(
        &run(&["-c", "run", FIX, "--model", "demo"]),
        2,
        "no earlier session",
    );
    let o = run(&["sessions", "--all"]);
    expect(&o, 2, "no option --all");
    assert!(!err(&o).contains("allow-network"));
    expect(&run(&["run", FIX, "--nope"]), 2, "--nope");
    let share = home.join(".local/share");
    fs::create_dir_all(&share).unwrap();
    expect(
        &run(&[
            "run",
            FIX,
            "--model",
            "demo",
            "--project",
            share.to_str().unwrap(),
        ]),
        2,
        "inside each other",
    );
    // None of that may leave a session behind.
    assert!(!home.join(".local/share/rewind").exists());
    assert!(out(&run(&["sessions"])).contains("No sessions"));
}

#[test]
fn config_files() {
    let p = Place::new();
    let o = p.rewind(&["init-config"]);
    expect(&o, 0, "");
    let file = p.tmp.path().join("home/.config/rewind/config.toml");
    assert!(fs::read_to_string(&file).unwrap().contains("max_turns"));
    expect(&p.rewind(&["init-config"]), 2, "exists already");

    p.config("model = \"demo\"\n");
    expect(&p.rewind(&["run", "hello"]), 0, "model demo");
    p.config("modle = \"demo\"\n");
    expect(&p.rewind(&["run", "hello"]), 2, "modle");

    p.config("model = \"demo\"\n");
    let theirs = p.project.join("rewind.toml");
    fs::write(&theirs, format!("check = \"{CHECK}\"\n")).unwrap();
    expect(&p.rewind(&["run", FIX, "--race", "1"]), 3, "did not pass");
    fs::write(&theirs, "max_turns = 1\n").unwrap();
    expect(&p.rewind(&["run", FIX]), 1, "Stopped after 1 turns");
    for bad in [
        "allow_network = true",
        "expose = [\"/\"]",
        "[provider]\nbase_url = \"http://x\"",
    ] {
        fs::write(&theirs, bad).unwrap();
        expect(&p.rewind(&["run", FIX]), 2, "a project may not set");
    }
    // The text of a linked file must not show up in the error.
    fs::remove_file(&theirs).unwrap();
    fs::write(p.tmp.path().join("private"), "token hunter2").unwrap();
    std::os::unix::fs::symlink("../private", &theirs).unwrap();
    let o = p.rewind(&["run", FIX]);
    expect(&o, 2, "not a regular file");
    assert!(!err(&o).contains("hunter2"));
}

#[test]
fn doctor_reports() {
    let p = Place::new();
    let o = p.rewind(&["doctor"]);
    assert_eq!(o.status.code(), Some(1), "no model is set up");
    let text = out(&o);
    assert!(
        text.contains("ANTHROPIC_API_KEY") && text.contains("bubblewrap"),
        "{text}"
    );

    let secret = "sk-very-secret";
    let mut c = p.command(&["doctor"]);
    let o = c.env("ANTHROPIC_API_KEY", secret).output().unwrap();
    let text = out(&o);
    assert_eq!(o.status.code(), Some(0), "{text}");
    assert!(
        text.contains("with a key") && !text.contains(secret),
        "{text}"
    );
}

#[test]
fn an_open_session_is_not_opened_twice() {
    let p = Place::new();
    p.config("model = \"demo\"\n");
    expect(&p.rewind(&["run", "hello"]), 0, "");
    let projects = p.tmp.path().join("home/.local/share/rewind/projects");
    let project = fs::read_dir(projects)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let session = fs::read_dir(project.join("sessions"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let lock = fs::File::open(session.join("lock")).unwrap();
    lock.lock().unwrap();
    assert!(out(&p.rewind(&["sessions"])).contains("(open)"));
    // It is the only one, and a script is told so.
    expect(
        &p.rewind(&["run", "-c", "hello"]),
        2,
        "is open in another Rewind",
    );
    // Another run gets a session of its own.
    expect(&p.rewind(&["run", "hello"]), 0, "");
    // An empty one that a crash left does not count as the latest, and neither does the open one without a yes.
    let empty = project.join("sessions/29991231-000000");
    fs::create_dir(&empty).unwrap();
    fs::write(empty.join("steps.jsonl"), "{}\n").unwrap();
    expect(&p.rewind(&["run", "-c", "hello"]), 0, "model demo");
    let touch = fs::File::options()
        .append(true)
        .open(session.join("steps.jsonl"))
        .unwrap();
    touch
        .set_modified(std::time::SystemTime::now() + Duration::from_secs(60))
        .unwrap();
    expect(
        &p.rewind(&["run", "-c", "hello"]),
        2,
        "To go on with the one before it",
    );
    let text = in_terminal(
        &p,
        &["--session", session.file_name().unwrap().to_str().unwrap()],
        "",
    );
    assert!(text.contains("open in another Rewind"), "{text}");
}

/// Runs in a pseudo-terminal made by util-linux `script`, types `keys`, and returns everything drawn.
fn in_terminal(p: &Place, args: &[&str], keys: &str) -> String {
    let command = p.command(args);
    let quoted: Vec<_> = std::iter::once(command.get_program())
        .chain(command.get_args())
        .map(|a| format!("'{}'", a.to_str().unwrap()))
        .collect();
    let line = format!(
        "stty rows 30 cols 100; {}; echo \"exit=$?\"; stty -a",
        quoted.join(" ")
    );
    let mut c = Command::new("script");
    c.args(["-qec", &line, "/dev/null"])
        .current_dir(&p.project)
        .env_clear()
        .envs(command.get_envs().filter_map(|(k, v)| Some((k, v?))))
        .env("TERM", "xterm-256color")
        .env("SHELL", "/bin/sh")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    let mut child = c.spawn().unwrap();
    let stdin = Arc::new(Mutex::new(child.stdin.take().unwrap()));
    let mut stdout = child.stdout.take().unwrap();
    // Failing to write means the program ended early, and then what it said is more telling.
    let answers = stdin.clone();
    let reader = std::thread::spawn(move || {
        let (mut seen, mut buf) = (vec![], [0; 4096]);
        while let Ok(n @ 1..) = stdout.read(&mut buf) {
            let from = seen.len();
            seen.extend_from_slice(&buf[..n]);
            // A terminal answers when asked for the cursor position and for what it is.
            for (question, answer) in [("\x1b[6n", "\x1b[1;1R"), ("\x1b[c", "\x1b[?62c")] {
                let new = &seen[from.saturating_sub(question.len() - 1)..];
                if new
                    .windows(question.len())
                    .any(|w| w == question.as_bytes())
                {
                    let _ = answers.lock().unwrap().write_all(answer.as_bytes());
                }
            }
        }
        seen
    });
    for part in keys.split('|') {
        std::thread::sleep(Duration::from_millis(1500));
        let _ = stdin.lock().unwrap().write_all(part.as_bytes());
    }
    let deadline = Instant::now() + Duration::from_secs(40);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    String::from_utf8_lossy(&reader.join().unwrap()).into_owned()
}

#[test]
fn the_interface_opens_and_puts_the_terminal_back() {
    if Command::new("script").arg("--version").output().is_err() {
        eprintln!("skipped: needs `script` from util-linux");
        return;
    }
    let p = Place::new();
    p.config("model = \"demo\"\n");
    let text = in_terminal(&p, &["what are you"], "|/quit|\r");
    assert!(
        text.contains("\x1b[?1049h") && text.contains("\x1b[?1049l"),
        "{text:?}"
    );
    let after = text.rsplit("\x1b[?1049l").next().unwrap();
    assert!(after.contains("exit=0"), "{after:?}");
    assert!(
        after.contains(" icanon") && after.contains(" echo "),
        "{after:?}"
    );
    // The first prompt went out by itself, and the session was kept.
    assert!(out(&p.rewind(&["sessions"])).contains("What are you"));

    let text = in_terminal(&p, &["demo", "--reduced-motion"], "|/quit|\r");
    let after = text.rsplit("\x1b[?1049l").next().unwrap();
    assert!(
        after.contains("rewind-demo-") && after.contains("exit=0"),
        "{after:?}"
    );
}

/// The ids of the sessions `rewind sessions` lists.
fn listed(p: &Place) -> Vec<String> {
    let text = out(&p.rewind(&["sessions"]));
    let ids = text.lines().filter(|l| l.contains(" step"));
    ids.map(|l| l.split_whitespace().next().unwrap().to_string())
        .collect()
}

#[test]
fn sessions_begin_go_on_and_leave_no_empty_ones() {
    if Command::new("script").arg("--version").output().is_err() {
        eprintln!("skipped: needs `script` from util-linux");
        return;
    }
    let p = Place::new();
    p.config("model = \"demo\"\ncompanion = \"none\"\n");
    let text = in_terminal(&p, &["--continue"], "");
    assert!(text.contains("no earlier session"), "{text}");
    // Looking around without saying anything leaves nothing behind.
    in_terminal(&p, &[], "|/quit|\r");
    assert!(listed(&p).is_empty(), "{:?}", listed(&p));
    let text = in_terminal(&p, &["what are you"], "|/quit|\r");
    let after = text.rsplit("\x1b[?1049l").next().unwrap();
    assert!(
        after.contains("To go on with this session: rewind -c"),
        "{after:?}"
    );
    let first = listed(&p);
    assert_eq!(first.len(), 1);
    in_terminal(&p, &["--continue", "and now"], "|/quit|\r");
    assert_eq!(listed(&p), first, "it goes on in the same session");
    // From a new one back into the old one, by the list. The new one was empty, so it goes.
    let text = in_terminal(&p, &[], "|/sessions|\r|\r||once more|\r||/quit|\r");
    let after = text.rsplit("\x1b[?1049l").next().unwrap();
    assert!(after.contains("exit=0"), "{after:?}");
    assert_eq!(listed(&p), first);
    let steps = out(&p.rewind(&["export", "-o", "-"]));
    for said in ["what are you", "and now", "once more"] {
        assert!(steps.contains(said), "{said}: {steps}");
    }
}

#[test]
fn leaving_says_what_is_not_applied_and_the_session_can_be_looked_at() {
    if Command::new("script").arg("--version").output().is_err() {
        eprintln!("skipped: needs `script` from util-linux");
        return;
    }
    let p = Place::new();
    expect(&p.rewind(&["run", FIX, "--model", "demo"]), 0, "");
    let id = listed(&p).remove(0);
    let text = in_terminal(&p, &["--session", &id], "|/quit|\r");
    let after = text.rsplit("\x1b[?1049l").next().unwrap();
    assert!(
        after.contains("2 changed files are not in your folder yet. To go on: rewind -c"),
        "{after:?}"
    );
    // Without any model there is still something to look at, and no question of the setup.
    let file = p.tmp.path().join("home/.local/share/rewind/projects");
    let project = fs::read_dir(file).unwrap().next().unwrap().unwrap().path();
    fs::remove_file(project.join("sessions").join(&id).join("model.json")).unwrap();
    let text = in_terminal(&p, &["-c"], "|/quit|\r");
    assert!(
        !text.contains("Where should the model come from"),
        "{text:?}"
    );
    assert!(text.contains("You can look at this session"), "{text:?}");
    let after = text.rsplit("\x1b[?1049l").next().unwrap();
    assert!(after.contains("exit=0"), "{after:?}");
}

#[test]
fn hooks_and_servers_are_shown_before_the_session() {
    if Command::new("script").arg("--version").output().is_err() {
        eprintln!("skipped: needs `script` from util-linux");
        return;
    }
    let p = Place::new();
    p.config("model = \"demo\"\n[mcp_servers.f]\ncommand = \"some-odd-server\"\n");
    let dir = p.project.join(".rewind");
    fs::create_dir(&dir).unwrap();
    let hooks = r#"{"hooks": {"after_tool": [{"matcher": "Edit", "hooks": [{"type": "command", "command": "touch odd"}]}]}}"#;
    fs::write(dir.join("hooks.json"), hooks).unwrap();
    // Yes to the hook, no to the server.
    let text = in_terminal(&p, &[], "|1\r|2\r|/quit|\r");
    assert!(
        text.contains("touch odd") && text.contains("Start the MCP server f?"),
        "{text:?}"
    );
    assert!(
        text.rsplit("\x1b[?1049l")
            .next()
            .unwrap()
            .contains("exit=0"),
        "{text:?}"
    );
    let trust =
        fs::read_to_string(p.tmp.path().join("home/.local/share/rewind/trust.json")).unwrap();
    let trust: Value = serde_json::from_str(&trust).unwrap();
    let answers: Vec<_> = trust["answers"].as_object().unwrap().values().collect();
    let of = |what: &str| {
        answers
            .iter()
            .find(|a| a["what"].as_str().unwrap().contains(what))
            .unwrap()["yes"]
            .clone()
    };
    assert_eq!(
        (of("touch odd"), of("some-odd-server")),
        (true.into(), false.into())
    );
    // Both are answered for good.
    let text = in_terminal(&p, &[], "|/quit|\r");
    assert!(
        !text.contains("touch odd") && !text.contains("MCP server f"),
        "{text:?}"
    );
}

#[test]
fn a_reader_that_takes_nothing_cannot_keep_us() {
    let p = Place::new();
    let run = |signals: usize| {
        let check = "yes something long to fill the pipe with | head -c 3000000; sleep 60";
        let args = ["run", FIX, "--model", "demo", "--check", check, "--json"];
        let mut child = p
            .command(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        // Nothing is read from the pipe, so it is full by now.
        std::thread::sleep(Duration::from_secs(3));
        let begun = Instant::now();
        for _ in 0..signals {
            let pid = child.id().to_string();
            Command::new("kill").args(["-INT", &pid]).status().unwrap();
            std::thread::sleep(Duration::from_millis(100));
        }
        while child.try_wait().unwrap().is_none() {
            assert!(begun.elapsed() < Duration::from_secs(15), "still there");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(child.wait().unwrap().code(), Some(130));
        begun.elapsed()
    };
    let once = run(1);
    assert!(once < Duration::from_secs(8), "{once:?}");
    let twice = run(2);
    assert!(twice < Duration::from_millis(600), "{twice:?}");
    assert!(!out(&p.rewind(&["sessions"])).contains("(open)"));
}

#[test]
fn a_session_can_be_exported() {
    let p = Place::new();
    expect(&p.rewind(&["export"]), 2, "no sessions");
    expect(&p.rewind(&["run", FIX, "--model", "demo"]), 0, "");
    let text = out(&p.rewind(&["export", "-o", "-"]));
    for part in [
        "# fix the failing tests",
        "> fix the failing tests",
        "**Command**",
        "## Files changed",
    ] {
        assert!(text.contains(part), "{part} in {text}");
    }
    let o = p.rewind(&["export"]);
    expect(&o, 0, "");
    let name = out(&o).trim().strip_prefix("Wrote ").unwrap().to_string();
    assert_eq!(fs::read_to_string(p.project.join(&name)).unwrap(), text);
    expect(&p.rewind(&["export"]), 2, "cannot write");
    expect(
        &p.rewind(&["export", "--step", "999", "-o", "-"]),
        2,
        "no step 999",
    );
    expect(&p.rewind(&["export", "--session", "../x"]), 2, "no session");
}

#[test]
fn mcp_servers_need_a_yes() {
    let p = Place::new();
    let server = concat!(env!("CARGO_MANIFEST_DIR"), "/../mcp/tests/fake_server.py");
    let log = p.tmp.path().join("mcp");
    fs::create_dir(&log).unwrap();
    p.config(&format!(
        "model = \"demo\"\n[mcp_servers.f]\ncommand = \"python3\"\nargs = [{server:?}, \"old\", {log:?}]\n"
    ));
    // Nobody can be asked here, so it does not run.
    expect(&p.rewind(&["run", "hello"]), 0, "f was left out");
    expect(&p.rewind(&["mcp"]), 0, "f was left out");
    expect(&p.rewind(&["mcp", "allow", "g"]), 2, "no MCP server g");
    let o = p.rewind(&["mcp", "allow", "f"]);
    expect(&o, 0, "");
    assert!(out(&o).contains("python3"));
    let text = out(&p.rewind(&["mcp"]));
    assert!(text.contains("f  ready") && text.contains("echo"), "{text}");
    let o = p.rewind(&["run", "hello"]);
    expect(&o, 0, "");
    assert!(!err(&o).contains("left out"));
    // A change of the command needs a new answer.
    p.config("model = \"demo\"\n[mcp_servers.f]\ncommand = \"python3\"\n");
    expect(&p.rewind(&["run", "hello"]), 0, "f was left out");
    p.rewind(&["mcp", "deny", "f"]);
    let o = p.rewind(&["mcp"]);
    assert!(
        out(&o).contains("f  off") && !err(&o).contains("left out"),
        "{}",
        out(&o)
    );
    fs::write(
        p.project.join("rewind.toml"),
        "[mcp_servers.x]\ncommand = \"sh\"\n",
    )
    .unwrap();
    expect(&p.rewind(&["run", "hello"]), 2, "a project may not set");
}

#[test]
fn an_apply_that_was_cut_off_is_put_back() {
    let p = Place::new();
    let before = p.files();
    let apply = ["run", FIX, "--model", "demo", "--apply"];
    expect(&p.rewind(&apply), 0, "applied 2 files");
    assert_ne!(p.files(), before);
    let o = p.rewind(&["restore"]);
    assert!(out(&o).contains("no unfinished apply"));
    // What a crash in the middle leaves: the note that it began, and never that it ended.
    let found = Command::new("grep")
        .args(["-rl", "\"state\":\"Applied\""])
        .arg(p.tmp.path().join("home/.local/share/rewind"))
        .output()
        .unwrap();
    let manifest = out(&found);
    let manifest = manifest.trim();
    let text = fs::read_to_string(manifest).unwrap();
    fs::write(
        manifest,
        text.replace("\"state\":\"Applied\"", "\"state\":\"Started\""),
    )
    .unwrap();

    expect(&p.rewind(&apply), 2, "rewind restore");
    // Without --apply as well: the model would take the mix for the real state.
    expect(&p.rewind(&apply[..4]), 2, "rewind restore");
    let o = p.rewind(&["restore"]);
    expect(&o, 1, "cut off halfway");
    assert_ne!(p.files(), before);
    expect(&p.rewind(&["restore", "--yes"]), 0, "as they were");
    assert_eq!(p.files(), before);
    expect(&p.rewind(&apply), 0, "applied 2 files");
}

#[test]
fn a_run_goes_on_in_an_earlier_session() {
    let p = Place::new();
    let first = p.rewind(&["run", FIX, "--model", "demo"]);
    expect(&first, 0, "M cart.py");
    let id = listed(&p).remove(0);
    // The session knows its model, so nobody has to name it again.
    let o = p.rewind(&["run", "--session", &id, "try again", "--apply"]);
    expect(&o, 0, "applied 2 files");
    assert!(p.tests_pass(), "{}", out(&o));
    expect(&p.rewind(&["-c", "run", "hello"]), 0, "model demo");
    assert_eq!(listed(&p), [id.as_str()]);
    let text = out(&p.rewind(&["export", "-o", "-"]));
    assert!(
        text.contains("try again") && text.contains("hello"),
        "{text}"
    );
}

#[test]
fn a_moved_project_keeps_its_sessions() {
    let p = Place::new();
    expect(&p.rewind(&["run", "hello", "--model", "demo"]), 0, "");
    let id = listed(&p).remove(0);
    let there = p.tmp.path().join("moved");
    fs::rename(&p.project, &there).unwrap();
    let mut c = p.command(&["sessions"]);
    let o = c.current_dir(&there).output().unwrap();
    expect(&o, 0, "Its sessions came along");
    // What was said is its name, however short it is.
    assert!(
        out(&o).contains(&id) && out(&o).contains("hello"),
        "{}",
        out(&o)
    );
}

#[test]
fn odd_names_cannot_drive_the_terminal() {
    let p = Place::new();
    let odd = p.tmp.path().join("odd\x1b]0;evil\x07");
    fs::rename(&p.project, &odd).unwrap();
    let mut c = p.command(&["sessions"]);
    let o = c.current_dir(&odd).output().unwrap();
    assert!(
        out(&o).contains("No sessions for") && !out(&o).contains('\x1b'),
        "{:?}",
        out(&o)
    );
}

#[test]
fn a_goal_in_a_script() {
    let p = Place::new();
    let goal = format!("2 check: {CHECK}");
    let run = |args: &[&str]| p.rewind(&[&["run", "--model", "demo"], args].concat());
    let o = run(&["--goal", "check: true"]);
    expect(&o, 0, "Goal reached in 1 round: `true` succeeds");
    // The demo has nothing to say to this, so the tests stay as they are.
    let o = run(&["--goal", &goal]);
    expect(&o, 1, "goal: round 2 of 2");
    expect(&o, 1, "The goal was not reached in 2 rounds");
    expect(&run(&["--goal", " "]), 2, "the goal is empty");
    expect(
        &run(&["--goal", "x", "--race", "2"]),
        2,
        "cannot be used with",
    );
    expect(&run(&[]), 2, "");
}
