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
