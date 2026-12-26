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

/// A server whose models cost a million dollars for a million tokens, so one each.
fn priced(names: &[&str]) -> Options {
    let one = |n: &&str| (n.to_string(), [0.0, 1e6]);
    Options {
        prices: names.iter().map(one).collect(),
        ..Options::default()
    }
}

/// Three files, one after the other, and then an answer. Each reply takes a few dozen tokens.
fn three_files(r: &Request) -> Turn {
    let done = r.messages.iter();
    let done = done.filter(|m| matches!(m, Message::Tool { .. })).count();
    match done {
        3 => Turn::say("All three are there."),
        n => Turn::default().call("write", json!({"path": format!("{n}.txt"), "content": "x"})),
    }
}

#[test]
fn a_run_stops_when_it_has_cost_enough() {
    let run =
        |w: &World, more: &[&str]| w.run(&[&["run", "go", "--model", "local/dear"], more].concat());
    let w = World::new(three_files, priced(&["dear"]));
    let (code, _, log) = run(&w, &["--max-cost", "1000"]);
    assert_eq!(code, 0, "{log}");
    assert!(log.contains("it cost about $"), "{log}");
    assert_eq!(w.asked().len(), 4);

    // Each reply costs more than a dollar, so there is only one. What it did is kept, and the next run goes on from it.
    let w = World::new(three_files, priced(&["dear"]));
    let (code, _, log) = run(&w, &["--max-cost", "1", "--apply"]);
    assert_eq!(code, 1, "{log}");
    assert!(log.contains("as --max-cost allows $1.00"), "{log}");
    assert!(log.contains("what was done is kept"), "{log}");
    assert_eq!(w.asked().len(), 1);
    assert!(!w.project.join("0.txt").exists());
    let (code, _, log) = w.run(&["run", "-c", "go on", "--max-cost", "1000", "--apply"]);
    assert_eq!(code, 0, "{log}");
    assert!(w.project.join("0.txt").exists() && w.project.join("2.txt").exists());
    // The answer that reaches the limit is an answer all the same.
    let w = World::new(|_| Turn::say("Here it is."), priced(&["dear"]));
    let (code, out, log) = run(&w, &["--max-cost", "$0.01"]);
    assert_eq!((code, out.as_str()), (0, "Here it is.\n"), "{log}");
    // All lanes and helpers pay from the same purse.
    let w = World::new(three_files, priced(&["dear"]));
    let (code, _, log) = run(&w, &["--max-cost", "1", "--race", "3", "--check", "true"]);
    assert_eq!(code, 1, "{log}");
    assert!(w.asked().len() <= 3, "{}", w.asked().len());
}

#[test]
fn a_limit_needs_to_know_the_prices() {
    let w = World::new(three_files, priced(&["dear"]));
    let refused = |config: &str, model: &str, why: &str| {
        w.config(config);
        let (code, out, log) = w.run(&["run", "go", "--model", model, "--max-cost", "5"]);
        assert_eq!((code, out.as_str()), (2, ""), "{log}");
        assert!(log.contains(why), "{log}");
        assert!(w.asked().is_empty(), "nothing may be sent");
    };
    let unknown = "the price of local/cheap is not known";
    refused("", "local/cheap", unknown);
    refused("", "demo", "the price of demo is not known");
    refused("", "guest:claude", "only claude itself knows");
    refused("", "chatgpt/gpt-5.5", "paid by your plan");
    // Also when it is only somebody who may be asked on the way.
    refused("fallback = \"local/cheap\"", "local/dear", unknown);
    refused("helper_model = \"local/cheap\"", "local/dear", unknown);
    refused(
        "[compaction]\nmodel = \"local/cheap\"",
        "local/dear",
        unknown,
    );
    assert!(
        !w.tmp
            .path()
            .join("home/.local/share/rewind/projects")
            .exists()
    );
}

const SCHEMA: &str = r#"{"type": "object", "properties": {"n": {"type": "integer"}}, "required": ["n"],
    "additionalProperties": false}"#;

/// Says these one after the other.
fn one_by_one(answers: &'static [&'static str]) -> impl Fn(&Request) -> Turn {
    move |r| {
        let said = r.messages.iter();
        let said = said.filter(|m| matches!(m, Message::Assistant { .. }));
        Turn::say(answers[said.count().min(answers.len() - 1)])
    }
}

#[test]
fn an_answer_has_the_shape_that_was_asked_for() {
    let shaped = |answers: &'static [&'static str], more: &[&str]| {
        let w = World::new(one_by_one(answers), Options::default());
        let file = w.tmp.path().join("schema.json");
        fs::write(&file, SCHEMA).unwrap();
        let file = file.to_str().unwrap();
        let base = ["run", "count", "--model", "local/m", "--schema", file];
        let (code, out, log) = w.run(&[&base, more].concat());
        (code, out, log, w.asked())
    };
    let (code, out, log, asked) = shaped(&["Here:\n```json\n{\"n\": 3}\n```"], &[]);
    assert_eq!((code, out.as_str()), (0, "{\"n\":3}\n"), "{log}");
    assert!(
        asked[0]["messages"]
            .to_string()
            .contains("fits this schema")
    );

    let wrong = &["Three.", "{\"n\": \"three\"}", "{\"n\": 3}"];
    let (code, out, log, asked) = shaped(wrong, &[]);
    assert_eq!((code, out.as_str()), (0, "{\"n\":3}\n"), "{log}");
    assert_eq!(asked.len(), 3);
    let last = asked[2]["messages"].to_string();
    assert!(last.contains("has to be integer"), "{last}");

    // Two corrections are all there are, and what does not fit is not printed.
    let (code, out, log, asked) = shaped(&["Three."], &["--check", "true"]);
    assert_eq!((code, out.as_str(), asked.len()), (1, "", 3), "{log}");
    assert!(log.contains("still does not fit the schema"), "{log}");
    let (code, out, log, _) = shaped(&["Three.", "{\"n\": 3}"], &["--check", "true"]);
    assert_eq!((code, out.as_str()), (0, "{\"n\":3}\n"), "{log}");
}

#[test]
fn a_schema_that_cannot_be_used_is_found_before_anybody_is_asked() {
    let w = World::new(three_files, Options::default());
    let file = w.tmp.path().join("schema.json");
    for (text, why) in [
        ("{", "is not JSON"),
        ("[]", "has to be an object"),
        (
            "{\"type\": \"number\", \"minimum\": \"x\"}",
            "has to be a number",
        ),
    ] {
        fs::write(&file, text).unwrap();
        let file = file.to_str().unwrap();
        let (code, _, log) = w.run(&["run", "go", "--model", "local/m", "--schema", file]);
        assert!(code == 2 && log.contains(why), "{log}");
    }
    let (code, _, log) = w.run(&["run", "go", "--model", "local/m", "--schema", "nope.json"]);
    assert!(code == 2 && log.contains("cannot read the schema"), "{log}");
    assert!(w.asked().is_empty());
}
