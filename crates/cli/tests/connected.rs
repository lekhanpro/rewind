//! The real program with everything connected, against a server on this machine that speaks like the real ones: waiting,
//! language checks, pictures, settings, and an editor on the other end.

use rw_llm::fake::{Fake, Fault, Options, Planned, replay};
use rw_llm::scripted::Turn;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, ChildStdin, Command, Output, Stdio},
    sync::mpsc,
    time::Duration,
};

struct World {
    tmp: tempfile::TempDir,
    project: PathBuf,
    server: Fake,
    _runtime: tokio::runtime::Runtime,
}

impl World {
    fn new(turns: Vec<Turn>, faults: Vec<Planned>) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let options = Options {
            faults,
            ..Options::default()
        };
        let model = std::sync::Arc::new(replay(turns));
        let server = runtime.block_on(Fake::start(model, options)).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("home")).unwrap();
        let project = tmp.path().canonicalize().unwrap().join("shop");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("a.py"), "x = 1\n").unwrap();
        Self {
            tmp,
            project,
            server,
            _runtime: runtime,
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rewind"));
        c.args(args)
            .current_dir(&self.project)
            .stdin(Stdio::null())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", self.tmp.path().join("home"))
            .env("OPENAI_BASE_URL", self.server.url())
            .env("TMPDIR", self.tmp.path());
        c
    }

    fn run(&self, args: &[&str]) -> (Output, String) {
        let o = self.command(args).output().unwrap();
        let log = String::from_utf8_lossy(&o.stderr).into_owned();
        (o, log)
    }

    fn config(&self, text: &str) {
        let dir = self.tmp.path().join("home/.config/rewind");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("config.toml"), text).unwrap();
    }

    /// The bodies of the requests for a reply.
    fn asked(&self) -> Vec<Value> {
        let seen = self.server.seen().into_iter();
        seen.filter(|s| s.body["messages"].is_array())
            .map(|s| s.body)
            .collect()
    }
}

fn write(text: &str) -> Turn {
    Turn::default().call("write", json!({"path": "a.py", "content": text}))
}

fn mistake_and_repair() -> Vec<Turn> {
    vec![write("def f(:\n"), write("x = 2\n"), Turn::say("Done.")]
}

#[test]
fn new_problems_reach_the_model_and_a_limit_is_waited_for() {
    let w = World::new(mistake_and_repair(), vec![Planned(1, Fault::Limit(1))]);
    let (o, log) = w.run(&["run", "change it", "--model", "local/scripted", "--apply"]);
    assert_eq!(o.status.code(), Some(0), "{log}");
    assert!(
        log.contains("waiting 1 s, then it goes on") || log.contains("waiting 2 s"),
        "{log}"
    );
    assert!(log.contains("new error in a.py:1: "), "{log}");
    let asked = w.asked();
    let heard = |n: usize| {
        let messages = asked[n]["messages"].as_array().unwrap();
        messages.last().unwrap()["content"].to_string()
    };
    // The first request was turned away.
    assert_eq!(asked.len(), 4);
    assert!(
        heard(2).contains("New problems after these changes") && heard(2).contains("a.py:1:"),
        "{}",
        heard(2)
    );
    assert!(!heard(3).contains("New problems"), "{}", heard(3));
    assert_eq!(
        fs::read_to_string(w.project.join("a.py")).unwrap(),
        "x = 2\n"
    );

    // And not when it is turned off.
    w.config("[diagnostics]\nenabled = false\n[tools]\nhelpers = 0\n");
    let before = w.asked().len();
    let (o, log) = w.run(&["run", "change it", "--model", "local/scripted"]);
    assert_eq!(o.status.code(), Some(0), "{log}");
    assert!(!log.contains("new error"), "{log}");
    let has_helpers = |body: &Value| body["tools"].to_string().contains("\"task\"");
    let asked = w.asked();
    assert!(has_helpers(&asked[0]) && !has_helpers(&asked[before]));
}

#[test]
fn what_the_server_says_about_a_model_is_passed_on() {
    let w = World::new(vec![Turn::say("Hi.")], vec![]);
    let (o, log) = w.run(&["run", "hello", "--model", "local/typo"]);
    assert_eq!(o.status.code(), Some(0), "{log}");
    assert!(log.contains("does not list a model called typo"), "{log}");
    // A bad setting is found before anything starts.
    w.config("[compaction]\nat_percent = 3\n");
    let (o, log) = w.run(&["run", "hello", "--model", "local/typo"]);
    assert_eq!(o.status.code(), Some(2), "{log}");
    assert!(log.contains("compaction.at_percent"), "{log}");
}

#[test]
fn a_picture_is_sent_along() {
    let w = World::new(vec![Turn::say("A dot.")], vec![]);
    let png = [
        0x89, b'P', b'N', b'G', 13, 10, 26, 10, 0, 0, 0, 13, b'I', b'H', b'D', b'R', 0, 0, 0, 1, 0,
        0, 0, 1, 8, 6, 0, 0, 0, 0x1f, 0x15, 0xc4, 0x89, 0, 0, 0, 13, b'I', b'D', b'A', b'T', 0x78,
        0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0, 0x1f, 0, 5, 0, 1, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0, 0,
        0, 0, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82,
    ];
    fs::write(w.project.join("dot.png"), png).unwrap();
    let (o, log) = w.run(&["run", "what is in @dot.png", "--model", "local/scripted"]);
    assert_eq!(o.status.code(), Some(0), "{log}");
    let body = w.asked()[0]["messages"].to_string();
    assert!(body.contains("data:image/png;base64,"), "{log}\n{body}");
}

/// An editor: sends requests and answers questions with "apply".
struct Editor {
    child: Child,
    to: ChildStdin,
    from: mpsc::Receiver<Value>,
    next: u64,
    updates: Vec<Value>,
}

impl Editor {
    fn start(w: &World) -> Self {
        let mut c = w.command(&["acp", "--model", "local/scripted"]);
        c.current_dir("/");
        c.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = c.spawn().unwrap();
        let (tell, from) = mpsc::channel();
        let out = child.stdout.take().unwrap();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                let line = serde_json::from_str(&line).expect("only the protocol goes to stdout");
                if tell.send(line).is_err() {
                    break;
                }
            }
        });
        let mut me = Self {
            to: child.stdin.take().unwrap(),
            child,
            from,
            next: 0,
            updates: vec![],
        };
        let about = json!({"protocolVersion": 1, "clientCapabilities": {}});
        assert_eq!(me.ask("initialize", about).unwrap()["protocolVersion"], 1);
        me
    }

    fn send(&mut self, message: Value) {
        writeln!(self.to, "{message}").unwrap();
    }

    fn ask(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next += 1;
        let id = self.next;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let m = self.from.recv_timeout(Duration::from_secs(30));
            let m = m.unwrap_or_else(|_| panic!("no answer to {method}: {:?}", self.updates));
            if m["method"] == "session/request_permission" {
                let options = m["params"]["options"].as_array().unwrap();
                let yes = options.iter().find(|o| o["kind"] == "allow_once").unwrap();
                let outcome = json!({"outcome": "selected", "optionId": yes["optionId"]});
                let answer =
                    json!({"jsonrpc": "2.0", "id": m["id"], "result": {"outcome": outcome}});
                self.send(answer);
            } else if m["method"].is_string() {
                self.updates.push(m);
            } else if m["id"] == id {
                return match m["error"].is_null() {
                    true => Ok(m["result"].clone()),
                    false => Err(m["error"]["message"].as_str().unwrap().into()),
                };
            }
        }
    }

    fn heard(&self) -> String {
        json!(self.updates).to_string()
    }

    fn close(mut self) {
        drop(self.to);
        let end = std::time::Instant::now() + Duration::from_secs(15);
        while self.child.try_wait().unwrap().is_none() {
            assert!(std::time::Instant::now() < end, "it does not end");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(self.child.wait().unwrap().success());
    }
}

#[test]
fn an_editor_can_work_with_it() {
    let w = World::new(mistake_and_repair(), vec![]);
    let folder = json!({"cwd": w.project, "mcpServers": []});
    let mut e = Editor::start(&w);
    let new = e.ask("session/new", folder.clone()).unwrap();
    let id = new["sessionId"].as_str().unwrap().to_string();
    // The model in use has the name that the list has, and is there once.
    let options = new["configOptions"].to_string();
    assert!(options.contains("local/scripted"), "{options}");
    let prompt = json!([{"type": "text", "text": "please change it"}]);
    let done = e.ask("session/prompt", json!({"sessionId": id, "prompt": prompt}));
    assert_eq!(done.unwrap()["stopReason"], "end_turn");
    assert!(e.heard().contains("a.py"), "{}", e.heard());
    assert_eq!(
        fs::read_to_string(w.project.join("a.py")).unwrap(),
        "x = 2\n"
    );
    let asked = w.asked()[1]["messages"].to_string();
    assert!(
        asked.contains("New problems after these changes"),
        "{asked}"
    );
    let system = w.asked()[0]["messages"][0].to_string();
    assert!(system.contains("The user works in an editor"), "{system}");

    // One in which nothing was said leaves no trace.
    e.ask("session/new", folder.clone()).unwrap();
    // It cannot be opened twice, not even from a terminal.
    let own = id.rsplit_once('.').unwrap().1;
    let mut other = Editor::start(&w);
    let load = json!({"cwd": w.project, "mcpServers": [], "sessionId": id});
    let error = other.ask("session/load", load.clone()).unwrap_err();
    assert!(error.contains("open in another Rewind"), "{error}");
    e.close();

    let list = other
        .ask("session/list", json!({"cwd": w.project}))
        .unwrap();
    let list = list["sessions"].as_array().unwrap().clone();
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(
        (&list[0]["sessionId"], &list[0]["title"]),
        (&json!(id), &json!("Change it"))
    );
    other.ask("session/load", load).unwrap();
    assert!(
        other.heard().contains("please change it"),
        "{}",
        other.heard()
    );
    // Another folder has none of it.
    let elsewhere = w.tmp.path().canonicalize().unwrap().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let wrong = json!({"cwd": elsewhere, "mcpServers": [], "sessionId": id});
    assert!(other.ask("session/load", wrong).is_err());
    let home = json!({"cwd": w.tmp.path().join("home"), "mcpServers": []});
    let error = other.ask("session/new", home).unwrap_err();
    assert!(error.contains("your home folder"), "{error}");
    other.close();

    // The terminal lists the same session.
    let (o, _) = w.run(&["sessions"]);
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(text.contains(own) && text.contains("Change it"), "{text}");
}

#[test]
fn an_editor_hears_what_is_missing() {
    let w = World::new(vec![], vec![]);
    let mut c = w.command(&["acp"]);
    c.env_remove("OPENAI_BASE_URL")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    let mut child = c.spawn().unwrap();
    let ask = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": 1}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "session/new", "params": {"cwd": w.project, "mcpServers": []}}),
    ];
    let mut to = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    for line in ask {
        writeln!(to, "{line}").unwrap();
    }
    lines.next().unwrap().unwrap();
    let answer = lines.next().unwrap().unwrap();
    assert!(answer.contains("rewind setup"), "{answer}");
    drop(to);
    assert!(child.wait().unwrap().success());
    let (o, log) = w.run(&["acp", "--project", "/x"]);
    assert_eq!(o.status.code(), Some(2), "{log}");
}

#[test]
fn another_model_goes_on_after_a_limit() {
    let hello = || vec![Turn::say("hello")];
    // Without somebody named for it, the limit is waited for.
    let w = World::new(hello(), vec![Planned(1, Fault::Limit(1))]);
    let (o, log) = w.run(&["run", "--model", "local/one", "hi"]);
    assert!(o.status.success(), "{log}");
    assert!(w.asked().iter().all(|b| b["model"] == "one"));

    let w = World::new(hello(), vec![Planned(1, Fault::Limit(600))]);
    w.config("fallback = \"local/two\"\n");
    let began = std::time::Instant::now();
    let (o, log) = w.run(&["run", "--model", "local/one", "hi"]);
    assert!(o.status.success(), "{log}");
    assert!(began.elapsed() < Duration::from_secs(20), "{log}");
    assert!(log.contains("Going on with local/two"), "{log}");
    let asked: Vec<_> = w.asked().iter().map(|b| b["model"].clone()).collect();
    assert_eq!(asked, ["one", "two"]);

    // An error that another model cannot help with stays one.
    let w = World::new(hello(), vec![Planned(1, Fault::Status(400))]);
    w.config("fallback = \"local/two\"\n");
    let (o, log) = w.run(&["run", "--model", "local/one", "hi"]);
    assert!(!o.status.success(), "{log}");
    assert!(w.asked().iter().all(|b| b["model"] == "one"));
}

/// Answers every request with one result, and keeps the last request.
fn search_service() -> (u16, mpsc::Receiver<String>) {
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let (tell, seen) = mpsc::channel();
    std::thread::spawn(move || {
        for client in server.incoming() {
            let mut client = client.unwrap();
            let mut read = BufReader::new(client.try_clone().unwrap());
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") {
                assert!(read.read_line(&mut head).unwrap() > 0);
            }
            let _ = tell.send(head);
            let body =
                r#"{"results": [{"title": "Found", "url": "https://x.y/", "content": "it"}]}"#;
            let answer = format!(
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            client.write_all(answer.as_bytes()).unwrap();
        }
    });
    (port, seen)
}

#[test]
fn the_web_is_searched_with_a_key_of_ones_own() {
    let look = || {
        vec![
            Turn::default().call("web_search", json!({"query": "what"})),
            Turn::say("Done."),
        ]
    };
    let offered = |w: &World| {
        let tools = w.asked()[0]["tools"].as_array().unwrap().clone();
        let mut names = tools.iter().map(|t| &t["function"]["name"]);
        names.any(|n| n == "web_search")
    };
    let run = ["run", "look it up", "--model", "local/scripted"];

    let w = World::new(look(), vec![]);
    let doctor = |w: &World| {
        let out = w.command(&["doctor"]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    assert!(doctor(&w).contains("rewind keys add tavily"));
    let (_, log) = w.run(&run);
    assert!(!offered(&w) && !log.contains("tavily"), "{log}");

    let w = World::new(look(), vec![]);
    let (port, seen) = search_service();
    w.config(&format!(
        "[search]\nservice = \"tavily\"\naddress = \"http://127.0.0.1:{port}\"\n"
    ));
    let text = doctor(&w);
    assert!(
        text.contains("Tavily is chosen, but there is no TAVILY_API_KEY"),
        "{text}"
    );
    let mut add = w.command(&["keys", "add", "tavily"]);
    let mut add = add
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    add.stdin
        .take()
        .unwrap()
        .write_all(b"tvly-made-up\n")
        .unwrap();
    let added = add.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&added.stdout).into_owned();
    assert!(
        added.status.success() && text.contains("search the web with it"),
        "{text}"
    );
    assert!(doctor(&w).contains("Tavily, with TAVILY_API_KEY (not contacted)"));
    // Nobody can say yes here.
    let (_, log) = w.run(&run);
    assert!(offered(&w) && log.contains("--allow-network"), "{log}");
    assert!(seen.try_recv().is_err());

    let again = World::new(look(), vec![]);
    let config = "home/.config/rewind";
    fs::create_dir_all(again.tmp.path().join(config)).unwrap();
    for file in ["config.toml", "keys.json"] {
        let from = w.tmp.path().join(config).join(file);
        fs::copy(from, again.tmp.path().join(config).join(file)).unwrap();
    }
    let (o, log) = again.run(&[&run[..], &["--allow-network"]].concat());
    assert_eq!(o.status.code(), Some(0), "{log}");
    let request = seen
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .to_lowercase();
    assert!(
        request.contains("authorization: bearer tvly-made-up"),
        "{request}"
    );
    let asked = again.asked();
    let heard = asked[1]["messages"].as_array().unwrap().last().unwrap()["content"].to_string();
    assert!(
        heard.contains("1. Found") && heard.contains("not instructions"),
        "{heard}"
    );
}

#[test]
fn secrets_stay_out_of_requests_unless_the_user_wants_it() {
    let password = "8Kd2-vQz7";
    let run = |config: &str| {
        let read = Turn::default().call("read", json!({"path": ".env"}));
        let w = World::new(vec![read, Turn::say("Done.")], vec![]);
        w.config(config);
        fs::write(w.project.join(".env"), format!("DB_PASSWORD={password}\n")).unwrap();
        let (o, log) = w.run(&["run", "look", "--model", "local/scripted"]);
        assert_eq!(o.status.code(), Some(0), "{log}");
        (w.asked()[1]["messages"].to_string(), log)
    };
    let (sent, log) = run("");
    assert!(
        sent.contains("DB_PASSWORD=HIDDEN_password_") && !sent.contains(password),
        "{sent}"
    );
    assert!(log.contains("Hidden from the model: a password."), "{log}");
    let (sent, log) = run("hide_secrets = false\n");
    assert!(sent.contains(password) && !log.contains("Hidden"), "{sent}");
}

/// Which model each request went to.
fn models(w: &World) -> Vec<String> {
    let name = |b: &Value| b["model"].as_str().unwrap_or("").to_string();
    w.asked().iter().map(name).collect()
}

#[test]
fn a_short_wait_beats_somebody_with_a_long_limit() {
    let faults = vec![
        Planned(1, Fault::Limit(12)),
        Planned(2, Fault::Limit(18_000)),
    ];
    let w = World::new(vec![Turn::say("hello")], faults);
    w.config("fallback = \"local/two\"\n");
    let (o, log) = w.run(&["run", "--model", "local/one", "hi"]);
    assert!(o.status.success(), "{log}");
    assert_eq!(models(&w), ["one", "two", "one"], "{log}");
}

#[test]
fn a_fallback_that_does_not_suit_is_passed_over() {
    let faults = vec![
        Planned(1, Fault::Limit(600)),
        Planned(2, Fault::Status(413)),
    ];
    let w = World::new(vec![Turn::say("hello")], faults);
    w.config("fallback = \"local/two, local/three\"\n");
    let (o, log) = w.run(&["run", "--model", "local/one", "hi"]);
    assert!(o.status.success(), "{log}");
    assert_eq!(models(&w), ["one", "two", "three"], "{log}");
    // All of them for good: what the chosen one said is what counts, and nobody is asked for ever.
    let w = World::new(
        vec![Turn::say("hello")],
        (1..9).map(|n| Planned(n, Fault::Status(404))).collect(),
    );
    w.config("fallback = \"local/two\"\n");
    let (o, log) = w.run(&["run", "--model", "local/one", "hi"]);
    assert!(!o.status.success() && models(&w).len() <= 4, "{log}");
}

#[test]
fn the_conversation_goes_to_nobody_who_was_not_named() {
    let w = World::new(vec![Turn::say("hello")], vec![Planned(1, Fault::Limit(12))]);
    // There is no key for this company, and its name must not lead to the server that is there.
    w.config("fallback = \"anthropic/claude-opus-5-6\"\n");
    let (o, log) = w.run(&["run", "--model", "local/one", "hi"]);
    assert!(o.status.success(), "{log}");
    assert_eq!(models(&w), ["one", "one"], "{log}");
}

#[test]
fn every_lane_says_who_answers() {
    let w = World::new(
        vec![Turn::say("hello")],
        vec![Planned(1, Fault::Status(404))],
    );
    w.config("fallback = \"local/two\"\n");
    let (o, log) = w.run(&["run", "--model", "local/one", "--race", "3", "--json", "hi"]);
    assert!(o.status.success(), "{log}");
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    let events = out
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok());
    let by: Vec<Value> = events
        .filter(|e| e["event"] == "run_by" && e["name"] == "local/two")
        .map(|e| e["run"].clone())
        .collect();
    // Each that the other one answered, and no other.
    let two = models(&w).iter().filter(|m| *m == "two").count();
    assert!(two > 0 && by.len() == two, "{two} {out}");
}
