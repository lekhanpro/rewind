//! The first minutes of a new user: `rewind setup` in a real terminal, against a server on this machine. Everything
//! lives in a temporary home, and no key store is within reach.

use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{Arc, Mutex},
};

const KEY: &str = "sk-ant-the-right-one";

struct Home(tempfile::TempDir);

impl Home {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir(home.path().join("project")).unwrap();
        Self(home)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.path().join(".config/rewind").join(name)
    }

    fn config(&self) -> String {
        fs::read_to_string(self.file("config.toml")).unwrap_or_default()
    }

    fn surroundings(&self, c: &mut Command) {
        c.current_dir(self.0.path().join("project"))
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", self.0.path())
            .env("TERM", "xterm-256color")
            .env("TMPDIR", std::env::temp_dir())
            // No server of whoever runs the tests, and nobody on the network.
            .env("REWIND_TEST_LOCAL", "0")
            .env("HTTPS_PROXY", "http://127.0.0.1:1");
    }

    fn plain(&self, args: &[&str], input: &str) -> Output {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rewind"));
        self.surroundings(&mut c);
        c.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = c.spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    /// What was on the terminal, the exit code, and whether typing shows again.
    fn terminal(&self, args: &[&str], env: &[(&str, &str)], answers: Value) -> (String, i64, bool) {
        let file = self.0.path().join("answers.json");
        fs::write(&file, answers.to_string()).unwrap();
        let mut c = Command::new("python3");
        self.surroundings(&mut c);
        c.arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/terminal.py"));
        c.arg(file)
            .arg(env!("CARGO_BIN_EXE_rewind"))
            .args(args)
            .envs(env.iter().copied());
        let out = c.output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            out.status.success(),
            "{text}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let (text, end) = text.trim_end().rsplit_once('\n').unwrap();
        let end: Value = serde_json::from_str(end).unwrap();
        (
            text.into(),
            end["code"].as_i64().unwrap(),
            end["echo"].as_bool().unwrap(),
        )
    }
}

/// Says yes to one key, has three models, and answers "ok" in both formats.
struct Server {
    port: u16,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let asked = Arc::new(Mutex::new(vec![]));
        let log = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let log = log.clone();
                std::thread::spawn(move || answer(stream, &log));
            }
        });
        Self { port, asked }
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

fn answer(stream: TcpStream, log: &Mutex<Vec<String>>) -> Option<()> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut first = String::new();
    reader.read_line(&mut first).ok()?;
    let (mut size, mut key) = (0, String::new());
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let Some((name, value)) = line.trim().split_once(": ") else {
            break;
        };
        match name.to_lowercase().as_str() {
            "content-length" => size = value.parse().ok()?,
            "x-api-key" => key = value.into(),
            "authorization" => key = value.trim_start_matches("Bearer ").into(),
            _ => {}
        }
    }
    let mut body = vec![0; size];
    reader.read_exact(&mut body).ok()?;
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let path = first.split(' ').nth(1)?.split('?').next()?.to_string();
    log.lock().unwrap().push(path.clone());

    let models = [
        "claude-old-1",
        "claude-new-2",
        "text-embedding-9",
        "claude-small-3",
    ];
    let list =
        json!({"data": models.map(|id| json!({"id": id, "type": "model", "display_name": id}))});
    let event = |v: Value| {
        format!(
            "event: {}\ndata: {v}\n\n",
            v["type"].as_str().unwrap_or("x")
        )
    };
    let (status, kind, text) = match path.as_str() {
        "/v1/models" if key != KEY && !key.is_empty() => {
            let error = json!({"type": "error", "error": {"type": "authentication_error", "message": "invalid x-api-key"}});
            ("401 Unauthorized", "application/json", error.to_string())
        }
        "/v1/models" => ("200 OK", "application/json", list.to_string()),
        "/v1/messages" => {
            assert!(
                body["max_tokens"].as_u64().unwrap() <= 16,
                "not the smallest request: {body}"
            );
            let text = [
                json!({"type": "message_start", "message": {"id": "m", "usage": {"input_tokens": 5, "output_tokens": 1}}}),
                json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
                json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "ok"}}),
                json!({"type": "content_block_stop", "index": 0}),
                json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 1}}),
                json!({"type": "message_stop"}),
            ];
            ("200 OK", "text/event-stream", text.map(event).concat())
        }
        "/v1/chat/completions" => {
            let end = json!({"choices": [{"index": 0, "delta": {"content": "ok"}, "finish_reason": "stop"}]});
            (
                "200 OK",
                "text/event-stream",
                format!("data: {end}\n\ndata: [DONE]\n\n"),
            )
        }
        _ => (
            "404 Not Found",
            "application/json",
            json!({"error": "no"}).to_string(),
        ),
    };
    let mut stream = stream;
    let head = format!(
        "HTTP/1.1 {status}\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        text.len()
    );
    stream.write_all((head + &text).as_bytes()).ok()
}

#[test]
fn the_first_start_leads_to_a_session() {
    let (home, server) = (Home::new(), Server::start());
    let (text, _, _) = home.terminal(
        &[],
        &[("ANTHROPIC_BASE_URL", &server.url())],
        json!([
            ["Welcome", ""],
            ["Number [1]:", "nonsense\n"],
            ["from 1 to 10", "3\n"],
            // A slip that is noticed here, and one that only the server notices.
            ["goes back:", "gsk_for-somebody-else\n"],
            ["for Groq", "sk-ant-wrong\n"],
            ["is free. [Y/n]", "\n"],
            ["Type the key again?", "\n"],
            ["goes back:", format!("{KEY}\n")],
            ["is free. [Y/n]", "\n"],
            ["to search for", "zebra\n"],
            ["No model has", "new\n"],
            ["to search for", "\n"],
            ["less than a cent. [Y/n]", "\n"],
            ["It answered after", ""],
            ["Ready, with anthropic/claude-new-2", ""],
            // The interface takes the whole screen.
            ["\u{1b}[?1049h", null],
        ]),
    );
    assert!(
        !text.contains("sk-ant-") && !text.contains("gsk_"),
        "a key was shown:\n{text}"
    );
    assert!(!text.contains("text-embedding"), "cannot chat:\n{text}");
    let asked = server.asked();
    assert_eq!(
        asked[..3],
        ["/v1/models", "/v1/models", "/v1/messages"],
        "{asked:?}"
    );
    assert!(
        home.config()
            .contains("\nmodel = \"anthropic/claude-new-2\"\n")
    );
    let keys = home.file("keys.json");
    assert_eq!(keys.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    assert!(fs::read_to_string(keys).unwrap().contains(KEY));

    // Also where a session could not start.
    let mut doctor = Command::new(env!("CARGO_BIN_EXE_rewind"));
    home.surroundings(&mut doctor);
    let doctor = doctor
        .arg("doctor")
        .current_dir(home.0.path())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&doctor.stdout).into_owned();
    assert!(
        text.contains("claude-new-2 at https://api.anthropic.com, with a key"),
        "{text}"
    );
}

#[test]
fn nothing_is_sent_without_a_yes() {
    let (home, server) = (Home::new(), Server::start());
    let (text, code, _) = home.terminal(
        &["setup"],
        &[
            ("ANTHROPIC_BASE_URL", &server.url()),
            ("ANTHROPIC_API_KEY", KEY),
        ],
        json!([
            ["key found in ANTHROPIC_API_KEY", ""],
            ["Number [3]:", "\n"],
            ["is free. [Y/n]", "n\n"],
            ["Name of the model [claude-", "claude-by-hand\n"],
            ["less than a cent. [Y/n]", "n\n"],
        ]),
    );
    assert_eq!((code, server.asked()), (0, vec![]), "{text}");
    assert!(
        home.config()
            .contains("model = \"anthropic/claude-by-hand\"")
    );
    // It is the user's variable, and stays only there.
    assert!(!home.file("keys.json").exists() && !text.contains(KEY));
}

#[test]
fn a_server_of_ones_own() {
    let (home, server) = (Home::new(), Server::start());
    let url = format!("{}/v1/", server.url());
    let (text, code, _) = home.terminal(
        &["setup"],
        &[],
        json!([
            ["Number [1]:", "another\n"],
            ["http://localhost:8000/v1:", "localhost\n"],
            ["starts with http", format!("{url}\n")],
            ["needs none:", "wrong\n"],
            ["does not accept this key", ""],
            ["goes back:", format!("{KEY}\n")],
            ["to search for", "2\n"],
            ["see that it answers", "\n"],
            ["It answered after", ""],
        ]),
    );
    assert_eq!(code, 0, "{text}");
    let config = home.config();
    assert!(
        config.contains("model = \"claude-new-2\"")
            && config.contains("api_key_env = \"OWN_SERVER_KEY\""),
        "{config}"
    );
    assert!(!config.contains(KEY));

    // The next time it is the first suggestion, and going back to a provider takes it out only after a yes.
    let (_, code, _) = home.terminal(
        &["setup"],
        &[("OPENAI_API_KEY", "k")],
        json!([
            ["from your config", ""],
            ["Number [10]:", "4\n"],
            ["Take that out, to use OpenAI? [y/N]", "\n"],
            ["Number [10]:", "\n"],
            [format!("[{}/v1]:", server.url()), "\n"],
            ["keeps the one it has:", "\n"],
            ["to search for", "3\n"],
            ["see that it answers", "n\n"],
        ]),
    );
    assert_eq!(code, 0);
    let config = home.config();
    assert!(
        config.contains("model = \"claude-small-3\"") && config.contains("[provider]"),
        "{config}"
    );
}

#[test]
fn a_wrong_address_can_be_put_right() {
    let (home, server) = (Home::new(), Server::start());
    // Nothing listens on port 1. They keep it all the same, for a server that is started later.
    let dead = "http://127.0.0.1:1/v1";
    let (text, code, _) = home.terminal(
        &["setup"],
        &[],
        json!([
            ["Number [1]:", "another\n"],
            ["http://localhost:8000/v1:", format!("{dead}\n")],
            ["Nothing answers at http://127.0.0.1:1/v1", ""],
            ["all the same? [y/N]", "y\n"],
            ["needs none:", "\n"],
            ["Name of the model", "qwen\n"],
            ["see that it answers", "\n"],
            ["It did not answer", ""],
            ["Number [1]:", "\n"],
            ["It did not answer", ""],
            ["Number [1]:", "3\n"],
        ]),
    );
    assert!(code == 1 && !text.contains("Ready"), "{text}");
    assert!(
        text.contains("qwen is saved, but it does not answer yet"),
        "{text}"
    );
    assert!(home.config().contains(dead));

    // The second time the address is asked for, with the old one as a suggestion. This one lacks its /v1.
    let (text, code, _) = home.terminal(
        &["setup"],
        &[],
        json!([
            ["from your config", ""],
            ["Number [10]:", "\n"],
            ["[http://127.0.0.1:1/v1]:", "\n"],
            ["all the same? [y/N]", "\n"],
            ["http://localhost:8000/v1:", format!("{}\n", server.url())],
            ["Use that address? [Y/n]", "\n"],
            ["needs none:", "\n"],
            ["to search for", "2\n"],
            ["see that it answers", "\n"],
            ["Ready, with claude-new-2", ""],
        ]),
    );
    assert_eq!(code, 0, "{text}");
    let config = home.config();
    assert!(
        config.contains(&format!("base_url = \"{}/v1\"", server.url())) && !config.contains(dead),
        "{config}"
    );
    // A setting that is switched on now is still one of its own.
    let on = config
        .replace("#check = ", "check = ")
        .replace("#effort = ", "effort = ");
    assert_ne!(on, config);
    fs::write(home.file("config.toml"), on).unwrap();
    let doctor = home.plain(&["doctor"], "");
    assert_eq!(doctor.status.code(), Some(0), "{doctor:?}");
}

#[test]
fn a_model_that_is_called_demo_is_the_one_of_the_server() {
    let (home, server) = (Home::new(), Server::start());
    fs::create_dir_all(home.file("")).unwrap();
    let config = format!(
        "model = \"demo\"\n[provider]\nbase_url = \"{}/v1\"\n",
        server.url()
    );
    fs::write(home.file("config.toml"), config).unwrap();
    let text = |o: &Output| {
        [&o.stdout, &o.stderr]
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .concat()
    };
    let doctor = text(&home.plain(&["doctor"], ""));
    assert!(doctor.contains("demo at http://127.0.0.1"), "{doctor}");
    let run = home.plain(&["run", "hello"], "");
    assert_eq!(run.status.code(), Some(0), "{}", text(&run));
    assert!(server.asked().iter().any(|p| p == "/v1/chat/completions"));
    assert!(!text(&run).contains("fixed script"), "{}", text(&run));
    // The name that belongs to a variable says how it is written here.
    let run = text(&home.plain(&["run", "hello", "--model", "local/demo"], ""));
    assert!(run.contains("leave out local/ and write: demo"), "{run}");
}

#[test]
fn a_model_on_this_machine() {
    let (home, server) = (Home::new(), Server::start());
    let (text, code, _) = home.terminal(
        &["setup"],
        &[("OPENAI_BASE_URL", &format!("{}/v1", server.url()))],
        json!([
            ["running here, 4 models", ""],
            ["Number [9]:", "\n"],
            ["to search for", "small\n"],
            ["to search for", "1\n"],
            ["see that it answers", "\n"],
            ["It answered after", ""],
        ]),
    );
    assert_eq!(code, 0, "{text}");
    assert!(home.config().contains("model = \"ollama/claude-small-3\""));
}

#[test]
fn leaving_in_the_middle_changes_nothing() {
    let home = Home::new();
    for (last, keys) in [
        ("goes back:", "sk-ant-ha\u{3}"),
        ("goes back:", "\u{4}"),
        ("Number [1]:", "\u{4}"),
    ] {
        let mut answers = vec![json!(["Number [1]:", "3\n"]), json!(["goes back:", keys])];
        if last == "Number [1]:" {
            answers = vec![json!([last, keys])];
        }
        let (text, code, echo) = home.terminal(&["setup"], &[], answers.into());
        assert!(echo, "the terminal was left silent");
        assert_eq!(code, 2, "{text}");
        assert!(
            text.contains("starts again whenever you like") && !text.contains("sk-ant"),
            "{text}"
        );
    }
    assert!(!home.0.path().join(".config").exists());
}

#[test]
fn a_missing_sandbox_is_explained_and_the_rest_goes_on() {
    let home = Home::new();
    // Everything the test itself needs, but no bwrap.
    let bin = home.0.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let path = bin.to_str().unwrap();
    let (text, code, _) = {
        let python = Command::new("python3")
            .args(["-c", "import sys; print(sys.executable)"])
            .output()
            .unwrap();
        let python = String::from_utf8(python.stdout).unwrap();
        std::os::unix::fs::symlink(python.trim(), bin.join("python3")).unwrap();
        home.terminal(
            &["setup"],
            &[("PATH", path), ("ANTHROPIC_API_KEY", KEY)],
            json!([
                ["bubblewrap is missing", ""],
                ["Number [3]:", "\n"],
                ["is free. [Y/n]", "n\n"],
                ["Name of the model", "\n"],
                ["less than a cent. [Y/n]", "n\n"],
                ["What is left is the sandbox", ""],
            ]),
        )
    };
    assert_eq!(code, 1, "{text}");
    assert!(home.config().contains("\nmodel = \"anthropic/"));
}

#[test]
fn keys_without_a_terminal() {
    let home = Home::new();
    let run = |args: &[&str], input: &str| {
        let out = home.plain(args, input);
        let text = [out.stdout, out.stderr]
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .concat();
        assert!(!text.contains("sk-1"), "{text}");
        (out.status.code().unwrap(), text)
    };
    let (code, text) = run(&["setup"], "");
    assert!(code == 2 && text.contains("needs a terminal"), "{text}");
    let (code, text) = run(&["keys", "add", "openai"], "sk-1\n");
    assert!(
        code == 0 && text.contains("OpenAI is kept in ~/.config/rewind/keys.json"),
        "{text}"
    );
    let (_, text) = run(&["keys"], "");
    assert!(
        text.lines()
            .any(|l| l.starts_with("OpenAI ") && l.ends_with("keys.json")),
        "{text}"
    );
    assert!(
        text.lines()
            .any(|l| l.starts_with("Groq ") && l.ends_with('-')),
        "{text}"
    );
    for (args, input, says) in [
        (
            &["keys", "add", "opnai"][..],
            "sk-1",
            "there is no provider \"opnai\". There are: anthropic",
        ),
        (&["keys", "add", "openai"], "", "no key was given"),
        (&["keys", "add", "openai"], "sk-1 or so", "has spaces"),
        (
            &["keys", "add", "anthropic"],
            "sk-or-sk-1",
            "for OpenRouter",
        ),
    ] {
        let (code, text) = run(args, input);
        assert!(code == 2 && text.contains(says), "{args:?}: {text}");
    }
    let (_, text) = run(&["keys", "remove", "openai"], "");
    assert!(text.contains("forgotten here"), "{text}");
    let (_, text) = run(&["keys", "remove", "openai"], "");
    assert!(text.contains("There was no key"), "{text}");

    // The name that a config asks for works like one of ours.
    let config = "model = \"m\"\n[provider]\nbase_url = \"http://127.0.0.1:1/v1\"\napi_key_env = \"MY_GATEWAY\"\n";
    fs::write(home.file("config.toml"), config).unwrap();
    let (code, text) = run(&["doctor"], "");
    assert!(code == 1 && text.contains("MY_GATEWAY"), "{text}");
    let (code, text) = run(&["keys", "add", "MY_GATEWAY"], "sk-1\n");
    assert!(code == 0, "{text}");
    let (_, text) = run(&["keys"], "");
    assert!(text.lines().any(|l| l.starts_with("MY_GATEWAY ")), "{text}");
    let (code, text) = run(&["doctor"], "");
    assert!(code == 0 && text.contains("with a key"), "{text}");
}

/// Two sign-ins that are renewed at once, or two terminals: each reads all keys, changes one and writes all back.
#[test]
fn many_at_once_lose_no_key() {
    let home = Home::new();
    let one = |n: usize| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rewind"));
        home.surroundings(&mut c);
        c.args(["mcp", "key", &format!("MANY_{n}")]);
        c.stdin(Stdio::piped()).stdout(Stdio::null());
        let mut child = c.spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        input.write_all(format!("value-{n}").as_bytes()).unwrap();
        child
    };
    for round in 0..3 {
        let all: Vec<_> = (0..12).map(|n| one(round * 12 + n)).collect();
        for mut child in all {
            assert!(child.wait().unwrap().success());
        }
    }
    let kept = fs::read_to_string(home.file("keys.json")).unwrap();
    for n in 0..36 {
        assert!(kept.contains(&format!("\"value-{n}\"")), "{n}: {kept}");
    }
    let mode = fs::metadata(home.file("keys.json")).unwrap();
    assert_eq!(mode.permissions().mode() & 0o777, 0o600);
}

#[test]
fn a_damaged_key_file_is_named_and_not_shown() {
    let home = Home::new();
    fs::create_dir_all(home.file("")).unwrap();
    let all: [&[&str]; 6] = [
        &["keys"],
        &["connect"],
        &["keys", "remove", "anthropic"],
        &["mcp", "key", "OTHER"],
        &["run", "x", "--model", "anthropic/claude-new-2"],
        &["doctor"],
    ];
    for wrong in [
        r#"{"ANTHROPIC_API_KEY": {"kye": "sk-ant-FAKE"}}"#,
        r#"{"ANTHROPIC_API_KEY": {"sk-ant-FAKE": 1}}"#,
        r#"{"ANTHROPIC_API_KEY": ["sk-ant-FAKE"]}"#,
    ] {
        fs::write(home.file("keys.json"), wrong).unwrap();
        for args in all {
            let o = home.plain(args, "x");
            let text = String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).into_owned();
            assert!(!text.contains("FAKE"), "{args:?}: {text}");
            assert!(text.contains("is damaged"), "{args:?}: {text}");
        }
        // Nothing was thrown away.
        assert_eq!(fs::read_to_string(home.file("keys.json")).unwrap(), wrong);
    }
    // The obvious way to write one by hand works, and a new key leaves it as it is.
    let by_hand = r#"{"ANTHROPIC_API_KEY": "sk-ant-FAKE"}"#;
    fs::write(home.file("keys.json"), by_hand).unwrap();
    home.plain(&["mcp", "key", "OTHER"], "x");
    let o = home.plain(&["keys"], "");
    let text = String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).into_owned();
    let has = |name: &str| {
        let mut lines = text.lines();
        lines.any(|l| l.starts_with(name) && l.ends_with("keys.json"))
    };
    assert!(has("Anthropic ") && has("OTHER "), "{text}");
}

/// The list and the names are those of `rewind connect`.
#[test]
fn keys_of_every_provider_are_known() {
    let home = Home::new();
    let o = home.plain(&["keys", "add", "mistral"], "a-key-of-mistral");
    assert!(o.status.success());
    let o = home.plain(&["keys"], "");
    let text = String::from_utf8(o.stdout).unwrap();
    let mut lines = text.lines();
    assert!(
        lines.any(|l| l.starts_with("Mistral") && l.ends_with("keys.json")),
        "{text}"
    );
    let o = home.plain(&["keys", "remove", "mistral"], "");
    assert!(o.status.success());
    let kept = fs::read_to_string(home.file("keys.json")).unwrap();
    assert!(!kept.contains("a-key-of-mistral"), "{kept}");
}

/// Commands may see what the user exposes, but never a folder with the keys and logins of Rewind in it.
#[test]
fn the_folder_with_the_keys_cannot_be_exposed() {
    let home = Home::new();
    fs::create_dir_all(home.0.path().join("dots/rewind")).unwrap();
    fs::create_dir_all(home.file("skills")).unwrap();
    // The real file lies with the user's dotfiles.
    fs::write(home.0.path().join("dots/rewind/keys.json"), "{}").unwrap();
    std::os::unix::fs::symlink(
        home.0.path().join("dots/rewind/keys.json"),
        home.file("keys.json"),
    )
    .unwrap();
    for (folder, good) in [
        ("~/.config", false),
        ("~/.config/rewind", false),
        ("~/dots", false),
        ("~/.config/rewind/skills", true),
    ] {
        fs::write(
            home.file("config.toml"),
            format!("model = \"demo\"\nexpose = [\"{folder}\"]\n"),
        )
        .unwrap();
        let o = home.plain(&["run", "hello", "--model", "demo"], "");
        let text = String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).into_owned();
        assert_eq!(o.status.success(), good, "{folder}: {text}");
        assert!(
            good || text.contains("holds the keys and logins of Rewind"),
            "{folder}: {text}"
        );
    }
}

/// Keys do not belong there, but that is where people put them first.
#[test]
fn a_mistake_in_the_config_is_named_without_the_key_in_it() {
    let home = Home::new();
    fs::create_dir_all(home.file("")).unwrap();
    for (wrong, says) in [
        (
            "[provider]\nbase_url = \"https://x/v1\"\napi_key = \"sk-FAKE\"",
            "line 3, api_key: unknown field `api_key`",
        ),
        (
            "[provider]\nbase_url = \"https://x/v1\"\nheaders = \"sk-FAKE\"",
            "line 3, headers: invalid type: a text",
        ),
        (
            "[provider]\nbase_url = \"https://x/v1\"\nkind = \"sk-FAKE\"",
            "line 3, kind: a word that is not known here",
        ),
        (
            "[mcp_servers.a]\nenv = { KEY = \"sk-FAKE\" x }",
            "line 2, env",
        ),
        ("model = \"a/b\"\nsk-FAKE", "line 2"),
        ("model = \"a/b\"\nsk-FAKE=", "line 2"),
        ("effort = \"sk-FAKE", "line 1, effort"),
        (
            "[mcp_servers.a]\ncommand = \"x\"\nargs = \"--key=sk-FAKE\"",
            "MCP server a was ignored: invalid type: a text",
        ),
    ] {
        fs::write(home.file("config.toml"), wrong).unwrap();
        let mut all = String::new();
        for args in [
            &["mcp"][..],
            &["connect"],
            &["doctor"],
            &["run", "x", "--model", "demo"],
            &["mcp", "add", "--yes", "b", "x"],
        ] {
            let o = home.plain(args, "");
            all += &String::from_utf8_lossy(&[o.stdout, o.stderr].concat());
        }
        assert!(!all.contains("FAKE"), "{wrong}: {all}");
        assert!(all.contains(says), "{wrong}: {all}");
    }
}
