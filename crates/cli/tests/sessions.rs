//! `rewind sessions` with all it can do: names, sizes, deleting, and what other agents left. Everything lives in a
//! temporary folder, including the home folder the program sees.

use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{Duration, SystemTime},
};

struct Place {
    tmp: tempfile::TempDir,
    project: PathBuf,
}

impl Place {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("home/.config/rewind");
        fs::create_dir_all(&config).unwrap();
        fs::write(config.join("config.toml"), "model = \"demo\"\n").unwrap();
        let project = tmp.path().canonicalize().unwrap().join("shop.v2");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("a.txt"), "old\n").unwrap();
        Self { tmp, project }
    }

    fn home(&self) -> PathBuf {
        self.tmp.path().join("home")
    }

    fn command(&self, program: &str) -> Command {
        let mut c = Command::new(program);
        c.current_dir(&self.project)
            .stdin(Stdio::null())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("TERM", "xterm-256color")
            .env("HOME", self.home())
            .env("TMPDIR", self.tmp.path());
        c
    }

    fn rewind(&self, args: &[&str]) -> Output {
        let mut c = self.command(env!("CARGO_BIN_EXE_rewind"));
        c.args(args).output().unwrap()
    }

    /// In a terminal, with answers as terminal.py takes them. Gives the exit code and all that was there to read.
    fn terminal(&self, args: &[&str], answers: Value) -> (i64, String) {
        let file = self.tmp.path().join("answers.json");
        fs::write(&file, answers.to_string()).unwrap();
        let mut c = self.command("python3");
        c.arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/terminal.py"));
        c.arg(file).arg(env!("CARGO_BIN_EXE_rewind")).args(args);
        let out = c.output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(out.status.success(), "{text}");
        let (text, end) = text.trim_end().rsplit_once('\n').unwrap();
        let end: Value = serde_json::from_str(end).unwrap();
        (end["code"].as_i64().unwrap(), text.into())
    }

    /// The folder with the sessions of the only project.
    fn store(&self) -> PathBuf {
        let projects = self.home().join(".local/share/rewind/projects");
        let mut all = fs::read_dir(projects).unwrap();
        all.next().unwrap().unwrap().path().join("sessions")
    }

    fn ids(&self) -> Vec<String> {
        let mut ids: Vec<_> = fs::read_dir(self.store())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        ids.sort();
        ids
    }
}

fn all(o: &Output) -> String {
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    text(&o.stdout) + "\n" + &text(&o.stderr)
}

#[track_caller]
fn expect(o: &Output, code: i32, says: &[&str]) -> String {
    let all = all(o);
    assert_eq!(o.status.code(), Some(code), "{all}");
    for s in says {
        assert!(all.contains(s), "wanted {s:?} in:\n{all}");
    }
    all
}

/// As if nobody had used it for so many days.
fn age(session: &Path, days: u64) {
    let steps = fs::File::options()
        .append(true)
        .open(session.join("steps.jsonl"));
    let at = SystemTime::now() - Duration::from_secs(days * 24 * 3600 + 60);
    steps.unwrap().set_modified(at).unwrap();
}

#[test]
fn a_session_gets_a_name_and_is_deleted_by_its_number() {
    let p = Place::new();
    expect(&p.rewind(&["run", "what are you"]), 0, &[]);
    let id = p.ids().remove(0);
    let said = expect(&p.rewind(&["sessions"]), 0, &["What are you", " kB  "]);
    assert!(!said.contains("also:"), "{said}");
    expect(
        &p.rewind(&["sessions", "--rename", &id, "First steps"]),
        0,
        &["is called \"First steps\" now"],
    );
    expect(
        &p.rewind(&["sessions"]),
        0,
        &["First steps", "also: What are you"],
    );
    expect(
        &p.rewind(&["sessions", "--rename", &id, ""]),
        0,
        &["is called \"What are you\" now"],
    );
    expect(
        &p.rewind(&["sessions", "--rename", "nope", "x"]),
        2,
        &["no session \"nope\""],
    );
    expect(
        &p.rewind(&["sessions", "--delete", &id, "--clean"]),
        2,
        &["cannot be used with"],
    );

    // One that another program has open stays.
    let lock = fs::File::open(p.store().join(&id).join("lock")).unwrap();
    lock.lock().unwrap();
    expect(
        &p.rewind(&["sessions", "--delete", &id]),
        2,
        &["was not deleted", "open in another Rewind"],
    );
    assert_eq!(p.ids(), std::slice::from_ref(&id));
    drop(lock);
    expect(
        &p.rewind(&["sessions", "--delete", &id]),
        0,
        &["Deleted", "What are you"],
    );
    assert!(p.ids().is_empty(), "{:?}", p.ids());
    expect(
        &p.rewind(&["sessions", "--delete", &id]),
        2,
        &["no session"],
    );
    assert_eq!(
        fs::read_to_string(p.project.join("a.txt")).unwrap(),
        "old\n"
    );
}

#[test]
fn old_sessions_go_only_after_a_yes() {
    let p = Place::new();
    for text in ["what are you", "hello there", "what can you do"] {
        expect(&p.rewind(&["run", text]), 0, &[]);
    }
    let store = p.store();
    let ids = p.ids();
    let (old, open, new) = (&ids[0], &ids[1], &ids[2]);
    expect(
        &p.rewind(&["sessions", "--clean"]),
        0,
        &["No session has been left alone for 30 days"],
    );
    age(&store.join(old), 40);
    age(&store.join(open), 40);
    age(&store.join(new), 10);
    let lock = fs::File::open(store.join(open).join("lock")).unwrap();
    lock.lock().unwrap();

    // Nobody is there to say yes.
    let said = expect(
        &p.rewind(&["sessions", "--clean"]),
        1,
        &["40 days", "stays: it is open", "Nothing was deleted"],
    );
    assert!(!said.contains(new.as_str()), "{said}");
    assert_eq!(p.ids(), ids);
    let no = json!([["Delete this session", "n\n"]]);
    let (code, said) = p.terminal(&["sessions", "--clean"], no);
    assert_eq!(code, 1, "{said}");
    assert_eq!(p.ids(), ids);
    let yes = json!([["Delete this session", "y\n"]]);
    let (code, said) = p.terminal(&["sessions", "--clean"], yes);
    assert!(code == 0 && said.contains("are free again"), "{said}");
    assert_eq!(p.ids(), [open.clone(), new.clone()]);
    let yes = json!([["Delete this session", "y\n"]]);
    p.terminal(&["sessions", "--clean", "7"], yes);
    assert_eq!(p.ids(), std::slice::from_ref(open));
}

#[test]
fn the_list_in_the_interface_deletes_and_the_open_one_is_renamed() {
    let p = Place::new();
    expect(&p.rewind(&["run", "what are you"]), 0, &[]);
    let old = p.ids().remove(0);
    let keys = json!([
        ["hello there", "/rename The new one\r"],
        ["called", "/sessions\r"],
        ["deletes one", "\u{18}"],
        ["keep it", "1"],
        // The answers are drawn anew once they count.
        ["keep it", "\r"],
        ["Deleted.", "/quit\r"],
    ]);
    let (code, said) = p.terminal(&["hello there"], keys);
    assert_eq!(code, 0, "{said}");
    assert!(!p.ids().contains(&old), "{:?}", p.ids());
    expect(&p.rewind(&["sessions"]), 0, &["The new one"]);
}

/// A file with a line for each of these.
fn transcript(file: PathBuf, lines: &[Value]) {
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let text: String = lines.iter().map(|l| l.to_string() + "\n").collect();
    fs::write(file, text).unwrap();
}

/// Whoever opens it waits for ever.
fn trap(file: PathBuf) {
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let made = Command::new("mkfifo").arg(&file).status().unwrap();
    assert!(made.success());
}

const ONE: &str = "0f3e2d1c-0000-4000-8000-000000000001";
const TWO: &str = "1a3e2d1c-0000-4000-8000-000000000002";

#[test]
fn a_conversation_of_claude_code_goes_on_here() {
    let p = Place::new();
    let none = p.rewind(&["sessions", "--from", "claude"]);
    expect(&none, 0, &["no conversations of Claude Code about"]);

    let project = p.project.to_str().unwrap();
    let talk = |cwd: &str, said: &str| {
        let entry = |id: &str, parent: Value, who: &str, content: Value| {
            json!({"uuid": id, "parentUuid": parent, "type": who, "cwd": cwd, "sessionId": ONE,
                "message": {"role": who, "content": content}, "timestamp": "2026-12-01T10:00:00.000Z"})
        };
        let answer = json!([{"type": "thinking", "thinking": "SECRET"}, {"type": "text", "text": "It adds up."},
            {"type": "tool_use", "id": "t", "name": "Bash", "input": {"command": "SECRET"}}]);
        let result = json!([{"type": "tool_result", "tool_use_id": "t", "content": "SECRET"}]);
        [
            json!({"type": "mode", "mode": "normal", "sessionId": ONE}),
            entry("a", json!(null), "user", json!(said)),
            entry("b", json!("a"), "assistant", answer),
            entry("c", json!("b"), "user", result),
        ]
    };
    let claude = p.home().join(".claude");
    // The path with a dash for everything but letters and digits.
    let dashes = |path: &str| path.replace(|c: char| !c.is_ascii_alphanumeric(), "-");
    let folder = claude.join("projects").join(dashes(project));
    transcript(
        folder.join(format!("{ONE}.jsonl")),
        &talk(project, "explain the cart"),
    );
    // Another project whose folder has the same name there, and files that are none of our business.
    let twin = project.replace("shop.v2", "shop-v2");
    transcript(
        folder.join(format!("{TWO}.jsonl")),
        &talk(&twin, "of the twin"),
    );
    transcript(folder.join("notes.jsonl"), &talk(project, "no transcript"));
    trap(claude.join(".credentials.json"));
    trap(folder.join("memory.json"));
    trap(folder.join("3c3e2d1c-0000-4000-8000-000000000003.jsonl"));

    let list = p.rewind(&["sessions", "--from", "claude"]);
    let said = expect(
        &list,
        0,
        &[ONE, " 1 prompt", "explain the cart", "--import <id>"],
    );
    assert!(
        !said.contains("twin") && !said.contains("no transcript"),
        "{said}"
    );
    // Looking makes no session.
    expect(&p.rewind(&["sessions"]), 0, &["No sessions"]);
    let import = |id: &str| p.rewind(&["sessions", "--from", "claude", "--import", id]);
    expect(&import(TWO), 2, &["has no conversation"]);
    expect(&import(""), 2, &["has no conversation"]);
    expect(
        &import("0f3e"),
        0,
        &["Took over \"explain the cart\"", "1 prompt and 1 answer"],
    );
    let id = p.ids().remove(0);
    expect(&p.rewind(&["sessions"]), 0, &["Explain the cart"]);
    let steps = fs::read_to_string(p.store().join(&id).join("steps.jsonl")).unwrap();
    assert!(
        steps.contains("It adds up.") && !steps.contains("SECRET"),
        "{steps}"
    );
    expect(
        &p.rewind(&["run", "--session", &id, "what are you"]),
        0,
        &[],
    );
    expect(
        &p.rewind(&["export", "-o", "-"]),
        0,
        &[
            "explain the cart",
            "It adds up.",
            "began in Claude Code",
            "what are you",
        ],
    );
}

#[test]
fn a_conversation_of_codex_goes_on_here() {
    let p = Place::new();
    let talk = |id: &str, cwd: &Path, source: Value, said: &str| {
        let line = |kind: &str, payload: Value| json!({"timestamp": "2026-12-01T10:00:00.000Z", "type": kind, "payload": payload});
        [
            line(
                "session_meta",
                json!({"id": id, "cwd": cwd, "source": source, "cli_version": "1"}),
            ),
            line(
                "event_msg",
                json!({"type": "user_message", "message": said}),
            ),
            line(
                "response_item",
                json!({"type": "function_call", "name": "shell", "arguments": "SECRET"}),
            ),
            line(
                "response_item",
                json!({"type": "message", "role": "assistant",
                "content": [{"type": "output_text", "text": "It adds up."}]}),
            ),
        ]
    };
    let codex = p.home().join(".codex");
    let day = codex.join("sessions/2026/12/01");
    let file = |id: &str| day.join(format!("rollout-2026-12-01T10-00-00-{id}.jsonl"));
    transcript(
        file(ONE),
        &talk(ONE, &p.project, json!("cli"), "explain the cart"),
    );
    transcript(file(TWO), &talk(TWO, &p.home(), json!("cli"), "elsewhere"));
    let helper = json!({"subagent": "review"});
    transcript(
        file("helper"),
        &talk("helper", &p.project, helper, "of a helper"),
    );
    let old = codex.join(format!(
        "archived_sessions/rollout-2026-11-01T10-00-00-{TWO}.jsonl"
    ));
    transcript(
        old,
        &talk("0f3e2d1c-old", &p.project, json!("exec"), "an old one"),
    );
    fs::write(day.join("rollout-2026-12-01T09-00-00-x.jsonl.zst"), "x").unwrap();
    trap(codex.join("auth.json"));
    trap(day.join("notes.jsonl"));

    let list = p.rewind(&["sessions", "--from", "codex"]);
    let said = expect(
        &list,
        0,
        &[
            ONE,
            "explain the cart",
            "an old one",
            "1 older file is packed",
        ],
    );
    assert!(
        !said.contains("elsewhere") && !said.contains("helper"),
        "{said}"
    );
    let import = |id: &str| p.rewind(&["sessions", "--from", "codex", "--import", id]);
    expect(&import("0f3e"), 2, &["more than one"]);
    expect(&import(ONE), 0, &["from Codex: 1 prompt and 1 answer"]);
    let id = p.ids().remove(0);
    let steps = fs::read_to_string(p.store().join(&id).join("steps.jsonl")).unwrap();
    assert!(
        steps.contains("It adds up.") && !steps.contains("SECRET"),
        "{steps}"
    );

    expect(&p.rewind(&["sessions", "--import", ONE]), 2, &["--from"]);
    // A folder that has the name of an agent can still be meant.
    let folder = p.rewind(&["sessions", "--from", "./codex"]);
    expect(&folder, 2, &["there are no sessions of"]);
    let both = p.rewind(&["sessions", "--from", "./x", "--import", ONE]);
    expect(&both, 2, &["goes with --from claude"]);
}
