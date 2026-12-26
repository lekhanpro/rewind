//! What work may cost: a cheaper model for helpers, a limit in dollars, and answers in a given shape. The real program
//! against a server on this machine.

use rw_core::{Message, Provider, Request};
use rw_llm::fake::{Fake, Fault, Options, Planned};
use rw_llm::scripted::{Scripted, Turn};
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::Arc,
};

struct World {
    tmp: tempfile::TempDir,
    project: PathBuf,
    server: Fake,
    _runtime: tokio::runtime::Runtime,
}

impl World {
    fn new(answers: impl Fn(&Request) -> Turn + Send + Sync + 'static, options: Options) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let model: Arc<dyn Provider> = Arc::new(Scripted::new(answers));
        let server = runtime.block_on(Fake::start(model, options)).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().canonicalize().unwrap().join("shop");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("a.txt"), "old\n").unwrap();
        Self {
            tmp,
            project,
            server,
            _runtime: runtime,
        }
    }

    fn config(&self, text: &str) {
        let dir = self.tmp.path().join("home/.config/rewind");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("config.toml"), text).unwrap();
    }

    fn run(&self, args: &[&str]) -> (i32, String, String) {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rewind"));
        c.args(args)
            .current_dir(&self.project)
            .stdin(Stdio::null())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", self.tmp.path().join("home"))
            .env("OPENAI_BASE_URL", self.server.url())
            .env("TMPDIR", self.tmp.path());
        let Output {
            status,
            stdout,
            stderr,
        } = c.output().unwrap();
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
        (status.code().unwrap(), text(stdout), text(stderr))
    }

    /// The bodies of the requests for a reply.
    fn asked(&self) -> Vec<Value> {
        let seen = self.server.seen().into_iter();
        seen.filter(|s| s.body["messages"].is_array())
            .map(|s| s.body)
            .collect()
    }
}

fn last_said(r: &Request) -> String {
    let said = r.messages.iter().rev().find_map(|m| match m {
        Message::User { text } => Some(text.clone()),
        _ => None,
    });
    said.unwrap_or_default()
}

fn answered(r: &Request) -> bool {
    matches!(r.messages.last(), Some(Message::Tool { .. }))
}

#[test]
fn helpers_use_their_own_model_and_another_goes_on_after_its_limit() {
    let answers = |r: &Request| match last_said(r).as_str() {
        "look around" => Turn::say("Nothing here."),
        _ if answered(r) => Turn::say("Done."),
        _ => Turn::default().call("task", json!({"title": "look", "prompt": "look around"})),
    };
    let models = |w: &World| -> Vec<String> {
        let asked = w.asked();
        let names = asked.iter().map(|b| b["model"].as_str().unwrap().into());
        names.collect()
    };
    let work = ["run", "go", "--model", "local/large"];
    let w = World::new(answers, Options::default());
    let (code, _, log) = w.run(&work);
    assert_eq!(code, 0, "{log}");
    assert_eq!(models(&w), ["large", "large", "large"]);

    let w = World::new(answers, Options::default());
    w.config("helper_model = \"local/small\"\n");
    let (code, _, log) = w.run(&work);
    assert_eq!(code, 0, "{log}");
    assert_eq!(models(&w), ["large", "small", "large"]);

    let options = Options {
        faults: vec![Planned(2, Fault::Limit(600))],
        ..Options::default()
    };
    let w = World::new(answers, options);
    w.config("helper_model = \"local/small\"\nfallback = \"local/spare\"\n");
    let (code, _, log) = w.run(&work);
    assert_eq!(code, 0, "{log}");
    assert_eq!(models(&w), ["large", "small", "spare", "large"]);
    assert!(log.contains("Going on with local/spare"), "{log}");

    // One that cannot be had is said, and the work is done all the same.
    let w = World::new(answers, Options::default());
    w.config(
        "helper_model = \"work/small\"\n[servers.work]\nbase_url = \"http://127.0.0.1:1/v1\"\napi_key_env = \"NO_SUCH_KEY\"\n",
    );
    let (code, _, log) = w.run(&work);
    assert_eq!(code, 0, "{log}");
    assert!(
        log.contains("cannot work for helpers, so large does"),
        "{log}"
    );
    assert_eq!(models(&w), ["large", "large", "large"]);
    w.config("helper_model = \"guest:claude\"\n");
    let (code, _, log) = w.run(&work);
    assert!(code == 2 && log.contains("is a guest"), "{log}");
}
