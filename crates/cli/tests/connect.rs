//! Accounts and models in the real program: signing in, a session on a ChatGPT plan whose token ends on the way, keys, and
//! the first start of somebody with nothing. OpenAI, OpenRouter and Ollama are servers of our own on this machine.

#[path = "../../connect/tests/fake/mod.rs"]
mod fake;

use fake::OpenAi;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::PathBuf,
    process::{Child, Command, Output, Stdio},
    sync::Mutex,
};

struct World {
    tmp: tempfile::TempDir,
    openai: OpenAi,
    local: u16,
    _runtime: tokio::runtime::Runtime,
}

impl World {
    fn new(local: u16) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let openai = runtime.block_on(OpenAi::start());
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("project")).unwrap();
        Self {
            tmp,
            openai,
            local,
            _runtime: runtime,
        }
    }

    fn command(&self, program: &str) -> Command {
        let mut c = Command::new(program);
        c.current_dir(self.tmp.path().join("project"))
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", self.tmp.path())
            .env("TERM", "xterm-256color")
            .env("TMPDIR", std::env::temp_dir())
            .env("REWIND_TEST_OPENAI", self.openai.port.to_string())
            .env("REWIND_TEST_LOCAL", self.local.to_string())
            // Whatever is not on this machine cannot be reached.
            .env("HTTPS_PROXY", "http://127.0.0.1:1");
        c
    }

    fn start(&self, args: &[&str]) -> Child {
        let mut c = self.command(env!("CARGO_BIN_EXE_rewind"));
        c.args(args).stdin(Stdio::null());
        c.stdout(Stdio::piped()).stderr(Stdio::piped());
        c.spawn().unwrap()
    }

    fn run(&self, args: &[&str]) -> (i32, String) {
        said(self.start(args).wait_with_output().unwrap())
    }

    fn file(&self, name: &str) -> PathBuf {
        self.tmp.path().join(".config/rewind").join(name)
    }

    fn config(&self) -> String {
        fs::read_to_string(self.file("config.toml")).unwrap_or_default()
    }

    /// Follows the link that the program shows, like a browser with somebody in front of it.
    fn browse(&self, link: &str) {
        let back = self.openai.state.lock().unwrap().visit(link, "good");
        let (host, path) = back.trim_start_matches("http://").split_once('/').unwrap();
        let mut s = std::net::TcpStream::connect(host.replace("localhost", "127.0.0.1")).unwrap();
        write!(s, "GET /{path} HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
        let mut page = String::new();
        s.read_to_string(&mut page).unwrap();
        assert!(page.contains("You are signed in"), "{page}");
    }

    fn sign_in(&self, provider: &str) -> (i32, String) {
        let mut child = self.start(&["connect", provider]);
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut text = String::new();
        let link = loop {
            let mut line = String::new();
            assert!(out.read_line(&mut line).unwrap() > 0, "no link in: {text}");
            text += &line;
            if line.starts_with("http://127.0.0.1") {
                break line.trim().to_string();
            }
        };
        self.browse(&link);
        out.read_to_string(&mut text).unwrap();
        let end = child.wait_with_output().unwrap();
        let (code, rest) = said(end);
        (code, text + &rest)
    }
}

fn said(o: Output) -> (i32, String) {
    let text = [o.stdout, o.stderr].map(|b| String::from_utf8_lossy(&b).into_owned());
    (o.status.code().unwrap(), text.concat())
}

/// An Ollama with one good model and one that cannot call tools.
fn ollama() -> u16 {
    ollama_at("127.0.0.1")
}

fn ollama_at(host: &str) -> u16 {
    let listener = TcpListener::bind((host, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut stream = stream;
                let mut reader = BufReader::new(stream.try_clone().ok()?);
                let (mut first, mut size) = (String::new(), 0);
                reader.read_line(&mut first).ok()?;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).ok()?;
                    let line = line.trim().to_lowercase();
                    if let Some(n) = line.strip_prefix("content-length: ") {
                        size = n.parse().ok()?;
                    }
                    if line.contains("wrong") {
                        let head = "HTTP/1.1 401 No\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n";
                        let error = json!({"error": {"message": "invalid x-api-key"}}).to_string();
                        return stream
                            .write_all((head.to_string() + &error).as_bytes())
                            .ok();
                    }
                    if line.is_empty() {
                        break;
                    }
                }
                let mut body = vec![0; size];
                reader.read_exact(&mut body).ok()?;
                let body: Value = serde_json::from_slice(&body).unwrap_or_default();
                let tools = |name: &str| match name.contains("coder") {
                    true => json!(["completion", "tools"]),
                    false => json!(["completion"]),
                };
                let model = |name: &str| {
                    json!({"name": name, "model": name, "size": 18_000_000_000u64,
                    "details": {"parameter_size": "30B", "quantization_level": "Q4_K_M"}, "capabilities": tools(name)})
                };
                if first.contains("/chat/completions") {
                    let end = json!({"choices": [{"index": 0, "delta": {"content": "Heard you."}, "finish_reason": "stop"}]});
                    let text = format!("data: {end}\n\ndata: [DONE]\n\n");
                    let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
                    return stream.write_all((head.to_string() + &text).as_bytes()).ok();
                }
                let answer = match first.split(' ').nth(1)? {
                    "/api/version" => json!({"version": "0.99.0"}),
                    "/api/tags" => json!({"models": [model("poet:7b"), model("coder:30b")]}),
                    "/api/ps" => json!({"models": []}),
                    "/api/show" => {
                        let name = body["model"].as_str().or(body["name"].as_str())?;
                        json!({"capabilities": tools(name), "model_info": {"general.architecture": "q",
                            "q.context_length": 262_144}, "parameters": "num_ctx 131072"})
                    }
                    _ => json!({"data": [{"id": "poet:7b"}, {"id": "coder:30b"}]}),
                };
                let text = answer.to_string();
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
                    connection: close\r\n\r\n",
                    text.len()
                );
                stream.write_all((head + &text).as_bytes()).ok()
            });
        }
    });
    port
}

impl World {
    /// Answers questions in a terminal; see terminal.py.
    fn terminal(&self, args: &[&str], answers: Value) -> (i64, String) {
        let file = self.tmp.path().join("answers.json");
        fs::write(&file, answers.to_string()).unwrap();
        let mut c = self.command("python3");
        c.arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/terminal.py"));
        c.arg(file).arg(env!("CARGO_BIN_EXE_rewind")).args(args);
        let out = c.output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            out.status.success(),
            "{text}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let (text, end) = text.trim_end().rsplit_once('\n').unwrap();
        let end: Value = serde_json::from_str(end).unwrap();
        (end["code"].as_i64().unwrap(), text.into())
    }
}

#[test]
fn a_chatgpt_plan_from_signing_in_to_signing_out() {
    let w = World::new(0);
    // Each token ends at once, as after an hour.
    w.openai.set(|s| s.expires_in = 1);
    let (code, text) = w.sign_in("chatgpt");
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("Signed in as user-1@example.com"), "{text}");
    // OpenAI asks for this to be said once.
    assert!(text.contains("You're using your ChatGPT plan"), "{text}");
    assert!(
        !text.contains("access-") && !text.contains("refresh-"),
        "{text}"
    );

    let (_, text) = w.run(&["connect"]);
    assert!(
        text.contains("user-1@example.com, using your ChatGPT plan"),
        "{text}"
    );

    let renewed = w.openai.get(|s| s.renewals);
    let (code, text) = w.run(&["run", "say it", "--model", "chatgpt/gpt-6.2-sol"]);
    assert!(code == 0 && text.contains("ready"), "{code} {text}");
    assert!(
        w.openai.get(|s| s.renewals) > renewed,
        "the old token had ended"
    );
    let asked = w.openai.get(|s| s.asked.last().cloned()).unwrap();
    assert_eq!(asked["tools"][0]["type"], "namespace");
    assert_eq!(asked["store"], false);
    assert!(asked.get("max_output_tokens").is_none());

    // Used up, in plain words, and without waiting around.
    let (code, text) = w.run(&["run", "say it", "--model", "chatgpt/limit"]);
    assert!(
        code == 1 && text.contains("used up for now"),
        "{code} {text}"
    );

    let (_, text) = w.run(&["connect", "chatgpt", "--forget"]);
    assert!(
        text.contains("Signed out of ChatGPT, here and at OpenAI"),
        "{text}"
    );
    let (code, text) = w.run(&["run", "say it", "--model", "chatgpt/gpt-6.2-sol"]);
    assert!(code != 0 && text.contains("sign in again"), "{code} {text}");
}

#[test]
fn openrouter_gives_a_key_of_its_own() {
    let w = World::new(0);
    let (code, text) = w.sign_in("openrouter");
    assert!(
        code == 0 && text.contains("OpenRouter is connected"),
        "{text}"
    );
    // What it costs and what happens to the content comes before the link.
    assert!(
        text.find("50 a day") < text.find("http://127.0.0.1"),
        "{text}"
    );
    assert!(!text.contains("sk-or-"), "{text}");
    // Somebody else could have been faster in the browser, and this page tells whose account it is.
    assert!(
        text.contains("Look at it once at") && text.contains("https://openrouter.ai/keys/"),
        "{text}"
    );
    assert!(
        fs::read_to_string(w.file("keys.json"))
            .unwrap()
            .contains("sk-or-v1-made")
    );
    let (_, text) = w.run(&["connect", "openrouter", "--forget"]);
    assert!(
        text.contains("It works until you delete it at https://openrouter.ai"),
        "{text}"
    );
    assert!(
        !fs::read_to_string(w.file("keys.json"))
            .unwrap()
            .contains("sk-or")
    );
}

#[test]
fn a_model_on_this_machine_is_one_enter_away() {
    let w = World::new(ollama());
    let (_, text) = w.terminal(
        &["setup"],
        json!([
            // Not the poet, who cannot call tools.
            ["There is a model on this machine: coder:30b (Ollama", ""],
            ["Use it? There is one more here. [Y/n]", "\n"],
            ["Ready, with ollama/coder:30b", ""],
        ]),
    );
    assert!(text.contains("nothing leaves this machine"), "{text}");
    let config = w.config();
    assert!(
        config.contains("\nmodel = \"ollama/coder:30b\"\n"),
        "{config}"
    );
    // It is not where Ollama usually is, so the address is there too.
    let address = format!("base_url = \"http://127.0.0.1:{}/v1\"", w.local);
    assert!(
        config.contains("[servers.ollama]") && config.contains(&address),
        "{config}"
    );
    let (_, text) = w.run(&["doctor"]);
    assert!(
        text.contains(&format!("coder:30b at http://127.0.0.1:{}/v1", w.local)),
        "{text}"
    );
}

/// Without a model the interface opens all the same, and shows the ways to get one.
#[test]
fn the_first_start_shows_where_models_come_from() {
    let w = World::new(ollama());
    w.terminal(
        &[],
        json!([
            ["\u{1b}[?1049h", ""],
            ["Where should the model come from?", ""],
            ["coder:30b", "\r"],
            ["What should we change?", null],
        ]),
    );
    let config = w.config();
    assert!(
        config.contains("\nmodel = \"ollama/coder:30b\"\n"),
        "{config}"
    );
}

#[test]
fn mistakes_are_explained() {
    let w = World::new(0);
    for (args, says) in [
        (
            &["connect", "mistrall"][..],
            "there is no provider \"mistrall\". There are: chatgpt, anthropic",
        ),
        (&["connect", "--test"], "say which provider"),
        (&["connect", "chatgpt", "--key"], "takes no key"),
        (&["connect", "ollama"], "needs no account"),
        (
            &["run", "x", "--model", "mistral/m"],
            "no key for Mistral yet. To add one: rewind connect mistral",
        ),
        (
            &["run", "x", "--model", "chatgpt/m"],
            "`rewind connect chatgpt` signs you in",
        ),
    ] {
        let (code, text) = w.run(args);
        assert!(code == 2 && text.contains(says), "{args:?}: {code} {text}");
    }
    assert!(!w.file("keys.json").exists());
}

#[test]
fn another_model_goes_on_with_the_same_conversation() {
    let w = World::new(ollama());
    let (code, text) = w.sign_in("chatgpt");
    assert_eq!(code, 0, "{text}");
    let config = format!(
        "model = \"ollama/coder:30b\"\nhome = \"off\"\nreduced_motion = true\n[servers.ollama]\nbase_url = \
         \"http://127.0.0.1:{}/v1\"\n",
        w.local
    );
    fs::write(w.file("config.toml"), config).unwrap();
    w.terminal(
        &[],
        json!([
            ["commands", "the first words\r"],
            // Only cells that change are drawn, so these are single words.
            ["Heard", "/model\r"],
            // Both are there: the one on this machine and the one of the plan.
            ["machine", ""],
            ["Sol", "sol"],
            ["https://chatgpt.com/settings/usage", "\r"],
            ["Using", "the second words\r"],
            ["ready", "\u{3}"],
            ["leaves", "\u{3}"],
        ]),
    );
    let asked = w.openai.get(|s| s.asked.clone());
    let with = |text: &str| asked.iter().any(|a| a["input"].to_string().contains(text));
    assert!(
        with("the first words") && with("Heard you.") && with("the second words"),
        "{asked:?}"
    );
    // The next session begins with it, and the local server is still known.
    let config = w.config();
    assert!(
        config.contains("model = \"chatgpt/gpt-6.2-sol\"") && config.contains("[servers.ollama]"),
        "{config}"
    );
}

#[test]
fn signing_in_from_within_a_session() {
    let w = World::new(ollama());
    fs::create_dir_all(w.file("")).unwrap();
    let config = format!(
        "model = \"ollama/coder:30b\"\nhome = \"off\"\nreduced_motion = true\n[servers.ollama]\nbase_url = \
         \"http://127.0.0.1:{}/v1\"\n",
        w.local
    );
    fs::write(w.file("config.toml"), config).unwrap();
    let copied = w.tmp.path().join("link");
    std::thread::scope(|s| {
        s.spawn(|| {
            let start = std::time::Instant::now();
            while !copied.exists() {
                assert!(start.elapsed().as_secs() < 40, "no link was copied");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            w.browse(&fs::read_to_string(&copied).unwrap());
        });
        w.terminal(
            &[],
            json!([
                ["commands", "/connect\r"],
                ["plan", "chatgpt"],
                ["Costs", "\r"],
                ["Sign", "\r"],
                ["browser:", "\u{19}"],
                ["]52;c;", {"copied": copied}],
                // Back from the browser, with its models at hand.
                ["user-1@example.com", ""],
                ["GPT-6.2", "\r"],
                ["Using", "hello\r"],
                ["ready", "\u{3}"],
                ["leaves", "\u{3}"],
            ]),
        );
    });
    assert!(w.openai.get(|s| !s.asked.is_empty()));
    assert!(
        w.config().contains("model = \"chatgpt/gpt-6.2-sol\""),
        "{}",
        w.config()
    );
}

#[test]
fn a_refused_key_is_not_kept() {
    let w = World::new(ollama());
    let add = |key: &str| {
        let mut c = w.command(env!("CARGO_BIN_EXE_rewind"));
        c.args(["connect", "anthropic"]).stdin(Stdio::piped());
        c.stdout(Stdio::piped()).stderr(Stdio::piped());
        c.env(
            "ANTHROPIC_BASE_URL",
            format!("http://127.0.0.1:{}", w.local),
        );
        let mut child = c.spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        input.write_all(key.as_bytes()).unwrap();
        drop(input);
        said(child.wait_with_output().unwrap())
    };
    let (code, text) = add("sk-ant-wrong");
    assert!(
        code == 2 && text.contains("does not accept this key, so it was not kept"),
        "{text}"
    );
    assert!(
        !text.contains("sk-ant-wrong") && !w.file("keys.json").exists(),
        "{text}"
    );
    let (code, text) = add("sk-ant-right");
    assert!(
        code == 0 && text.contains("Anthropic is connected"),
        "{text}"
    );
    assert!(
        fs::read_to_string(w.file("keys.json"))
            .unwrap()
            .contains("sk-ant-right")
    );
}

#[test]
fn a_server_of_ones_own_from_within_a_session() {
    let w = World::new(ollama());
    let other = ollama();
    fs::create_dir_all(w.file("")).unwrap();
    // One server takes everything, until another one is chosen.
    let config = format!(
        "# mine\nmodel = \"coder:30b\"\nhome = \"off\"\nreduced_motion = true\n[provider]\nbase_url = \
         \"http://127.0.0.1:{}/v1\"\n",
        w.local
    );
    fs::write(w.file("config.toml"), config).unwrap();
    w.terminal(
        &[],
        json!([
            ["commands", "/connect\r"],
            ["Connected", "your own\r"],
            ["Its", format!("127.0.0.1:{other}\r")],
            ["alone", "a-key\r"],
            ["answers,", ""],
            ["poet", "\r"],
            ["poet", "hello\r"],
            ["Heard", "\u{3}"],
            ["leaves", "\u{3}"],
        ]),
    );
    let config = w.config();
    let name = format!("port{other}");
    for part in [
        "# mine",
        "[servers.own]",
        &format!("[servers.{name}]"),
        &format!("model = \"{name}/poet:7b\""),
    ] {
        assert!(config.contains(part), "no {part} in {config}");
    }
    assert!(!config.contains("a-key"), "{config}");
    let (code, text) = w.run(&["run", "again"]);
    assert!(code == 0 && text.contains("Heard you."), "{code} {text}");
}

/// The browser is a program with an argument, and every user of the machine can read the arguments of all programs.
#[test]
fn the_browser_is_not_told_the_login() {
    for provider in ["chatgpt", "openrouter"] {
        let w = World::new(0);
        let (bin, told) = (w.tmp.path().join("bin"), w.tmp.path().join("told"));
        fs::create_dir(&bin).unwrap();
        let script = format!(
            "printf '%s' \"$1\" > {0}.new; mv {0}.new {0}",
            told.display()
        );
        put_program(&bin.join("xdg-open"), &script);
        let path = std::env::var("PATH").unwrap();
        let mut c = w.command(env!("CARGO_BIN_EXE_rewind"));
        c.args(["connect", provider]).stdin(Stdio::null());
        c.env("PATH", format!("{}:{path}", bin.display()));
        c.env("DISPLAY", ":77").stdout(Stdio::piped());
        let mut child = c.spawn().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut text = String::new();
        let link = loop {
            let mut line = String::new();
            assert!(out.read_line(&mut line).unwrap() > 0, "no link in: {text}");
            text += &line;
            if line.starts_with("http://127.0.0.1") {
                break line.trim().to_string();
            }
        };
        assert!(text.contains("Your browser opens the page"), "{text}");
        let start = std::time::Instant::now();
        while !told.exists() {
            assert!(start.elapsed().as_secs() < 20, "no browser was started");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let door = fs::read_to_string(&told).unwrap();
        for value in link.split(['=', '&', '?']).filter(|v| v.len() > 20) {
            assert!(!door.contains(value), "{value} is in {door}");
        }
        // The browser of the user gets there all the same.
        let (host, path) = door.trim_start_matches("http://").split_once('/').unwrap();
        let mut s = std::net::TcpStream::connect(host).unwrap();
        write!(s, "GET /{path} HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
        let mut answer = String::new();
        s.read_to_string(&mut answer).unwrap();
        assert!(
            answer.contains(&format!("location: {link}\r\n")),
            "{answer}"
        );
        w.browse(&link);
        assert!(child.wait().unwrap().success());
    }
}

/// A file that is open for writing cannot be started, and another test may start a program at that moment.
fn put_program(path: &std::path::Path, script: &str) {
    let write = "printf '#!/bin/sh\\n%s\\n' \"$1\" > \"$0\" && chmod 755 \"$0\"";
    let mut c = Command::new("sh");
    let done = c.args(["-c", write]).arg(path).arg(script).status();
    assert!(done.unwrap().success());
}

/// `OLLAMA_HOST` can lead to any machine, and somebody could choose that one for what must not leave theirs.
#[test]
fn an_ollama_elsewhere_is_not_called_local() {
    // The address of this machine in its network, which is not the one of the machine itself. Nothing is sent.
    let probe = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    let address = probe
        .connect("192.0.2.1:9")
        .and_then(|()| probe.local_addr());
    let Some(host) = address.ok().map(|a| a.ip()).filter(|a| !a.is_loopback()) else {
        eprintln!("skipped: this machine is in no network");
        return;
    };
    let host = host.to_string();
    let w = World::new(0);
    let port = ollama_at(&host);
    let program = |args: &[&str]| {
        let mut c = w.command(env!("CARGO_BIN_EXE_rewind"));
        c.args(args).stdin(Stdio::null());
        c.env_remove("REWIND_TEST_LOCAL");
        c.env("OLLAMA_HOST", format!("{host}:{port}"));
        c
    };
    let (code, text) = said(program(&["connect"]).output().unwrap());
    assert_eq!(code, 0, "{text}");
    let line = text.lines().find(|l| l.trim().starts_with("ollama "));
    let line = line.unwrap_or_else(|| panic!("{text}"));
    assert!(
        line.contains(&format!("at {host}:{port}, 2 models")) && !line.contains("here"),
        "{text}"
    );
    // The first start offers a model on this machine by itself, and says that nothing leaves it.
    let file = w.tmp.path().join("answers.json");
    fs::write(&file, r#"[["Where should the model come from?", null]]"#).unwrap();
    let setup = program(&["setup"]);
    let mut c = Command::new("python3");
    c.arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/terminal.py"));
    c.arg(file).arg(setup.get_program()).args(setup.get_args());
    c.current_dir(w.tmp.path().join("project")).env_clear();
    for (name, value) in setup.get_envs() {
        c.env(name, value.unwrap_or_default());
    }
    let out = c.output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.status.success(), "{text}");
    assert!(!text.contains(&format!("{host}:{port}")), "{text}");
}

/// Says that it has one model, and keeps what it was sent.
fn recorder(at: std::net::IpAddr) -> (u16, std::sync::Arc<Mutex<String>>) {
    let listener = TcpListener::bind((at, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let heard = std::sync::Arc::new(Mutex::new(String::new()));
    let log = heard.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut part = [0; 4096];
            let n = stream.read(&mut part).unwrap_or(0);
            let text = String::from_utf8_lossy(&part[..n]).into_owned();
            log.lock().unwrap().push_str(&text);
            let body = r#"{"object": "list", "data": [{"id": "poet"}]}"#;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (port, heard)
}

#[test]
fn a_key_goes_out_unencrypted_only_when_the_user_says_so() {
    use std::net::ToSocketAddrs;
    // A name that says nothing about where it leads, and leads here.
    let there = ("rewind-test.localhost", 0u16).to_socket_addrs();
    let there: Vec<_> = there.into_iter().flatten().map(|a| a.ip()).collect();
    let Some(at) = there
        .first()
        .filter(|_| there.iter().all(|a| a.is_loopback()))
    else {
        eprintln!("skipped: names below localhost lead nowhere here");
        return;
    };
    let (port, heard) = recorder(*at);
    let heard = || heard.lock().unwrap().clone();
    let w = World::new(ollama());
    fs::create_dir_all(w.file("")).unwrap();
    let config = format!(
        "model = \"coder:30b\"\nhome = \"off\"\nreduced_motion = true\n[provider]\nbase_url = \"http://127.0.0.1:{}/v1\"\n",
        w.local
    );
    fs::write(w.file("config.toml"), &config).unwrap();
    let begin = |address: &str| {
        vec![
            json!(["commands", "/connect\r"]),
            json!(["Connected", "your own\r"]),
            json!(["Its", format!("{address}\r")]),
            json!(["alone", "a-secret-key\r"]),
        ]
    };
    let leave = [
        json!(["", "\u{1b}\u{1b}\u{1b}"]),
        json!(["", "\u{3}"]),
        json!(["leaves", "\u{3}"]),
    ];

    // Without a scheme it is encrypted, so this server, which cannot do that, hears no key.
    let mut keys = begin(&format!("rewind-test.localhost:{port}"));
    keys.push(json!(["cannot", ""]));
    keys.extend(leave.clone());
    w.terminal(&[], Value::Array(keys));
    assert!(!heard().contains("a-secret-key"), "{}", heard());

    let mut keys = begin(&format!("http://rewind-test.localhost:{port}"));
    keys.push(json!(["encrypted", ""]));
    keys.extend(leave.clone());
    w.terminal(&[], Value::Array(keys));
    assert_eq!(heard().matches("GET /models").count(), 0, "{}", heard());

    // The same once more, which the message asks for.
    let mut keys = begin(&format!("http://rewind-test.localhost:{port}"));
    keys.push(json!(["encrypted", ""]));
    keys.push(json!(["", "\r"]));
    keys.push(json!(["alone", "a-secret-key\r"]));
    keys.push(json!(["answers,", ""]));
    keys.extend(leave);
    let (_, text) = w.terminal(&[], Value::Array(keys));
    assert!(heard().contains("a-secret-key"), "{text}");
    assert!(!text.contains("a-secret-key"), "{text}");
    assert!(!w.config().contains("a-secret-key"));

    // The questions of the setup.
    let before = heard().len();
    let (_, text) = w.terminal(
        &["setup"],
        json!([
            ["Where should the model come from?", "another\r"],
            [
                "Its address up to /v1",
                format!("http://rewind-test.localhost:{port}/v1\r")
            ],
            ["Its key, which does not show.", "a-secret-key\r"],
            ["Send the key all the same? [y/N]", "\r"],
            ["The key was not sent.", null],
        ]),
    );
    assert!(!heard()[before..].contains("a-secret-key"), "{text}");
}
