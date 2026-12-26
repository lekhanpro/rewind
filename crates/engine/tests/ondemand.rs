//! Many MCP tools: the model gets their names, and the descriptions of those it asks for.

mod common;

use common::*;
use rw_core::*;
use rw_engine::{Approval, ExtraTools};
use rw_mcp::{Hub, ServerConfig};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

const DONE: RunState = RunState::Done { passed: None };

/// `n` tools with long descriptions. Every time it is asked, they come in another order.
struct Many {
    n: usize,
    asked: Mutex<usize>,
}

#[async_trait::async_trait]
impl ExtraTools for Many {
    fn specs(&self) -> Vec<ToolSpec> {
        let mut asked = self.asked.lock().unwrap();
        *asked += 1;
        let spec = |n: usize| ToolSpec {
            name: format!("mcp__{}__tool_{n:03}", ["hub", "wiki"][n % 2]),
            description: format!("Does thing {n}.\nMore about it: {}", "blah ".repeat(60)),
            schema: json!({"type": "object", "properties": {"id": {"type": "string", "description": "schema-text"}}}),
        };
        let mut all: Vec<_> = (0..self.n).map(spec).collect();
        all.rotate_left(*asked % self.n);
        all
    }
    fn about(&self) -> String {
        "Two servers.".into()
    }
    fn approval(&self, _: &str) -> Option<Approval> {
        None
    }
    async fn call(
        &self,
        tool: &str,
        _: &Value,
        _: CancellationToken,
    ) -> anyhow::Result<(String, bool)> {
        Ok((format!("{tool} ran"), true))
    }
}

fn many(n: usize) -> Arc<Many> {
    Arc::new(Many {
        n,
        asked: Mutex::default(),
    })
}

fn names(r: &Request) -> Vec<String> {
    r.tools.iter().map(|t| t.name.clone()).collect()
}

fn mcp(r: &Request) -> Vec<String> {
    let mut names = names(r);
    names.retain(|n| n.starts_with("mcp__"));
    names
}

fn loader(r: &Request) -> &ToolSpec {
    r.tools.iter().find(|t| t.name == "load_tools").unwrap()
}

/// As they would be sent.
type Tools = Arc<Mutex<Vec<Vec<String>>>>;

/// A model that also notes the tools of every request.
fn noting(script: impl Fn(&Request) -> Act + Send + Sync + 'static) -> (Arc<FakeModel>, Tools) {
    let seen = Tools::default();
    let log = seen.clone();
    let model = FakeModel::new(move |r| {
        let sent = r.tools.iter().map(|t| serde_json::to_string(t).unwrap());
        log.lock().unwrap().push(sent.collect());
        script(r)
    });
    (model, seen)
}

#[tokio::test]
async fn a_few_tools_are_sent_as_they_are() {
    let dir = tempfile::tempdir().unwrap();
    let model = FakeModel::new(|r| {
        assert_eq!(mcp(r).len(), 10);
        assert!(!names(r).contains(&"load_tools".into()));
        match results(r).len() {
            0 => Act::Call(vec![
                ("mcp__hub__tool_002", json!({})),
                ("load_tools", json!({"names": ["x"]})),
            ]),
            _ => Act::Say("Done."),
        }
    });
    let mut o = opts(dir.path());
    o.extra_tools = Some(many(10));
    let mut ui = Ui::start(&FakeFiles::new(&[]), &model, o).await;
    assert_eq!(ui.turn(ROOT, "go").await.0, DONE);
    let out = outputs(&ui.tree.steps[2]);
    assert_eq!(out[0], (true, "mcp__hub__tool_002 ran".into()));
    assert!(
        out[1].1.contains("There is no tool `load_tools`"),
        "{out:?}"
    );
}

#[tokio::test]
async fn many_tools_come_when_they_are_asked_for_and_stay() {
    let dir = tempfile::tempdir().unwrap();
    let (model, seen) = noting(|r| {
        let list = &loader(r).description;
        assert!(
            list.contains("\nmcp__hub__tool_000: Does thing 0. More about it: blah"),
            "{list}"
        );
        assert!(list.lines().all(|l| l.len() < 250) && !list.contains("schema-text"));
        assert!(r.system.contains("Two servers."));
        match (last_user(r), results(r).len()) {
            ("first", 0) => {
                assert!(mcp(r).is_empty());
                Act::Call(vec![
                    // Two at once, one of them by its short name, and one that is not there.
                    (
                        "load_tools",
                        json!({"names": ["mcp__wiki__tool_007", "tool_004", "nothing"]}),
                    ),
                    ("load_tools", json!({"search": "THING 11"})),
                    ("load_tools", json!({"search": "zebra"})),
                    ("load_tools", json!({})),
                    // It cannot know what this one takes.
                    ("mcp__hub__tool_020", json!({"guess": 1})),
                ])
            }
            ("first", 5) => {
                assert_eq!(
                    mcp(r),
                    [
                        "mcp__wiki__tool_007",
                        "mcp__hub__tool_004",
                        "mcp__hub__tool_020"
                    ]
                );
                Act::Call(vec![
                    ("mcp__wiki__tool_007", json!({})),
                    ("mcp__hub__tool_020", json!({})),
                    ("load_tools", json!({"names": "mcp__wiki__tool_007"})),
                ])
            }
            _ => Act::Say("Done."),
        }
    });
    let mut o = opts(dir.path());
    o.extra_tools = Some(many(80));
    let files = FakeFiles::new(&[]);
    let mut ui = Ui::start(&files, &model, o.clone()).await;
    let (state, end) = ui.turn(ROOT, "first").await;
    assert_eq!(state, DONE, "{}", ui.errors());
    let out = outputs(&ui.tree.steps[2]);
    assert!(out[0].0, "{out:?}");
    assert!(
        out[0]
            .1
            .contains("from now on: mcp__wiki__tool_007, mcp__hub__tool_004.")
            && out[0].1.contains("no tool `nothing`"),
        "{}",
        out[0].1
    );
    assert!(
        out[1].0 && out[1].1.contains("\nmcp__wiki__tool_011: Does thing 11."),
        "{}",
        out[1].1
    );
    assert!(
        out[2].0 && out[2].1.contains("No tool that could be added"),
        "{}",
        out[2].1
    );
    assert!(!out[3].0);
    assert!(
        !out[4].0 && out[4].1.contains("schema-text"),
        "{}",
        out[4].1
    );
    let out = outputs(&ui.tree.steps[3]);
    assert_eq!(out[0], (true, "mcp__wiki__tool_007 ran".into()));
    assert_eq!(out[1], (true, "mcp__hub__tool_020 ran".into()));
    assert!(out[2].0, "{out:?}");

    // The next prompt begins with the very same tools, also after a restart, though the servers list them otherwise.
    assert_eq!(ui.turn(end.id, "second").await.0, DONE);
    ui.quit().await;
    let mut ui = Ui::start(&files, &model, o).await;
    assert_eq!(ui.turn(end.id, "third").await.0, DONE);
    let seen = seen.lock().unwrap();
    let last = seen.len() - 1;
    assert_eq!(seen[last], seen[2]);
    assert_eq!(seen[last - 1], seen[2]);
    // What was there is not touched by what is added.
    assert_eq!(seen[1][..seen[0].len()], seen[0][..]);
}

#[tokio::test]
async fn the_share_can_be_set_and_the_list_stays_small() {
    for (n, percent, context, ok) in [
        (10, 0, 150_000, true),
        (80, 100, 150_000, false),
        // More of the context is there for them.
        (80, 5, 1_000_000, false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let model = FakeModel::new(move |r| {
            assert_eq!(names(r).contains(&"load_tools".into()), ok, "{n} {percent}");
            assert_eq!(mcp(r).is_empty(), ok);
            Act::Say("Done.")
        });
        let mut o = opts(dir.path());
        o.extra_tools = Some(many(n));
        (o.limits.mcp_percent, o.context_tokens) = (percent, context);
        let mut ui = Ui::start(&FakeFiles::new(&[]), &model, o).await;
        assert_eq!(ui.turn(ROOT, "go").await.0, DONE);
    }
    // First the descriptions go, then the names.
    for (n, has, lacks) in [
        (120, "\nmcp__hub__tool_000\n", "Does thing"),
        (
            900,
            "\nmcp__hub__* (450 tools)\nmcp__wiki__* (450 tools)",
            "tool_000",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let model = FakeModel::new(move |r| {
            let list = &loader(r).description;
            assert!(list.contains(has) && !list.contains(lacks), "{list}");
            match results(r).len() {
                0 => Act::Call(vec![("load_tools", json!({"search": "thing"}))]),
                _ => Act::Say("Done."),
            }
        });
        let mut o = opts(dir.path());
        o.extra_tools = Some(many(n));
        o.context_tokens = 60_000;
        let mut ui = Ui::start(&FakeFiles::new(&[]), &model, o).await;
        assert_eq!(ui.turn(ROOT, "go").await.0, DONE, "{}", ui.errors());
        let out = outputs(&ui.tree.steps[2]);
        assert!(
            out[0].1.contains(&format!("and {} more", n - 20)),
            "{}",
            out[0].1
        );
    }
    let mut o = opts(tempfile::tempdir().unwrap().path());
    o.limits.mcp_percent = 101;
    let model = FakeModel::new(|_| Act::Say(""));
    let e = rw_engine::start(FakeFiles::new(&[]), model, o).unwrap_err();
    assert!(e.to_string().contains("mcp_percent"), "{e}");
}

/// How the command line plugs in MCP servers.
struct Real(Hub);

#[async_trait::async_trait]
impl ExtraTools for Real {
    fn specs(&self) -> Vec<ToolSpec> {
        self.0.tools()
    }
    async fn call(
        &self,
        tool: &str,
        args: &Value,
        cancel: CancellationToken,
    ) -> anyhow::Result<(String, bool)> {
        self.0.call(tool, args, cancel).await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_tool_of_a_real_server_is_asked_about_when_it_is_called() {
    let dir = tempfile::tempdir().unwrap();
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../mcp/tests/fake_server.py");
    let hub = Hub::connect(vec![ServerConfig {
        name: "f".into(),
        command: Some("python3".into()),
        args: vec![
            script.into(),
            "old".into(),
            dir.path().to_str().unwrap().into(),
        ],
        ..Default::default()
    }])
    .await;
    let real = Arc::new(Real(hub));
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![("load_tools", json!({"names": ["mcp__f__echo"]}))]),
        1 => Act::Call(vec![("mcp__f__echo", json!({"text": "hello"}))]),
        _ => Act::Say("Done."),
    });
    let mut o = opts(dir.path());
    o.extra_tools = Some(real.clone());
    o.limits.mcp_percent = 0;
    let mut ui = Ui::start(&FakeFiles::new(&[]), &model, o).await;
    ui.prompt(ROOT, "go").await;
    let e = ui.until(|e| matches!(e, Event::Ask { .. })).await;
    let Event::Ask { id, question, .. } = e else {
        unreachable!()
    };
    assert!(question.contains("mcp__f__echo"), "{question}");
    ui.send(Command::Answer { id, yes: true }).await;
    assert_eq!(ui.ended().await, DONE);
    assert_eq!(outputs(&ui.tree.steps[3])[0], (true, "hello".into()));
    ui.quit().await;
    real.0.shutdown().await;
}
