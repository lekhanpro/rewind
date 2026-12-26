//! A host with the real engine and the real layers, and a model that does what the prompt says. Also a small example of
//! how to write one.

#[path = "../../../cli/src/rooms.rs"]
mod rooms;

use anyhow::{Result, ensure};
use async_trait::async_trait;
use rw_acp::{Ask, Host, Known, Model, Opened, ServerConfig};
use rw_core::*;
use rw_engine::{Approval, ExtraTools, Models, Options, Places};
use rw_layers::Layers;
use rw_llm::scripted::{Pace, Scripted, Turn, replies_since_user};
use rw_mcp::Hub;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tokio::sync::mpsc;

/// A prompt with `do` and a JSON array says what each reply is, such as
/// `do [{"say": "hi", "call": [["bash", {"command": "ls"}]]}, {"say": "done"}]`. Anything else is only answered.
fn script(req: &Request) -> Turn {
    let said = req.messages.iter().rev().find_map(|m| match m {
        // Not what the engine tells about edits of the user.
        Message::User { text } if !text.starts_with("[Rewind: ") => Some(text.as_str()),
        _ => None,
    });
    // What was not answered before comes first in the same message.
    let said = said.and_then(|s| s.rsplit("\n\n").next()).unwrap_or("");
    let turns: Option<Vec<Value>> = said.split_once("do [").and_then(|(_, rest)| {
        let text = format!("[{rest}");
        serde_json::Deserializer::from_str(&text)
            .into_iter()
            .next()?
            .ok()
    });
    let Some(turns) = turns else {
        // Prompts of the protocol's test kit that want to see something done.
        let done = replies_since_user(&req.messages) > 0;
        if let Some(name) = said
            .strip_prefix("Create a file named ")
            .and_then(|r| r.split(' ').next())
            .filter(|_| !done)
        {
            return Turn::default().call(
                "write",
                serde_json::json!({"path": name, "content": "hello\n"}),
            );
        }
        if said.contains("step-by-step plan") && !done {
            let items = serde_json::json!([{"text": "Look around", "state": "active"}, {"text": "Refactor", "state": "open"}]);
            return Turn::default().call("todo", serde_json::json!({ "items": items }));
        }
        let long = said.contains("detailed") || said.contains("long");
        let words = if long {
            "One more thing about it. ".repeat(500)
        } else {
            format!("You said: {said}")
        };
        return Turn::say(words);
    };
    let Some(t) = turns.get(replies_since_user(&req.messages)) else {
        return Turn::say("Done.");
    };
    let str = |k: &str| t[k].as_str().unwrap_or("").to_string();
    let mut turn = Turn::say(str("say")).think(str("think"));
    // `system` answers with a word of the system prompt, `tools` with the names of the tools.
    if let Some(word) = t["system"].as_str() {
        turn = Turn::say(format!("{word}: {}", req.system.contains(word)));
    }
    if t["tools"].is_boolean() {
        turn = Turn::say(
            req.tools
                .iter()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>()
                .join(" "),
        );
    }
    if t["fail"].is_string() {
        turn = Turn::fail(str("fail"));
    }
    for call in t["call"].as_array().into_iter().flatten() {
        turn = turn.call(call[0].as_str().unwrap(), call[1].clone());
    }
    turn
}

struct Switch(Pace);

impl Models for Switch {
    fn connect(&self, model: Option<&str>, effort: Option<&str>) -> Result<Arc<dyn Provider>> {
        let model = model.unwrap_or("small");
        ensure!(model != "broken", "There is no key for {model}.");
        ensure!(
            model == "large" || effort.is_none(),
            "{model} has no effort levels."
        );
        Ok(Arc::new(Scripted::new(script).named(model).pace(self.0)))
    }
}

/// The tools of MCP servers.
struct Servers(Hub);

#[async_trait]
impl ExtraTools for Servers {
    fn specs(&self) -> Vec<ToolSpec> {
        self.0.tools()
    }
    fn about(&self) -> String {
        self.0.prompt()
    }
    fn approval(&self, tool: &str) -> Option<Approval> {
        Some(Approval {
            key: tool.into(),
            question: format!("Allow the tool {tool} for this session?"),
        })
    }
    fn report(&self, _args: &str) -> String {
        format!("{:?}", self.0.status())
    }
    async fn call(
        &self,
        tool: &str,
        args: &Value,
        cancel: CancellationToken,
    ) -> Result<(String, bool)> {
        self.0.call(tool, args, cancel).await
    }
}

pub struct TestHost {
    /// Holds a folder for each session.
    data: PathBuf,
    home: PathBuf,
    pace: Pace,
    max_turns: u32,
    next: AtomicU32,
    /// Python programs act as guests, see `crates/guests/tests/fake/play.py`.
    guest: bool,
}

impl TestHost {
    pub fn new(root: &Path, pace: Pace) -> Self {
        let (data, home) = (root.join("data"), root.join("home"));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        Self {
            data,
            home,
            pace,
            max_turns: 100,
            next: AtomicU32::new(1),
            guest: false,
        }
    }

    #[allow(dead_code)]
    pub fn max_turns(mut self, n: u32) -> Self {
        self.max_turns = n;
        self
    }

    /// The fake guest works in place of the model.
    #[allow(dead_code)]
    pub fn with_guest(mut self) -> Self {
        self.guest = true;
        self
    }

    fn guests(&self, layers: &Layers, dir: &Path) -> Result<rw_engine::Guests> {
        use rw_guests::{Around, Consents, Place, Program};
        let fakes = Path::new(env!("CARGO_MANIFEST_DIR")).join("../guests/tests/fake");
        let fakes = fakes.canonicalize()?;
        let script = fakes.join("acp.py").to_str().unwrap().to_string();
        let mut program = Program::custom("Fake", &["python3".into(), "-B".into(), script], &[])?;
        program.places.push(Place {
            usual: fakes.to_str().unwrap().into(),
            moved_by: None,
            locked: vec![".".into()],
            thrown_away: false,
        });
        let around = Around {
            home: self.home.clone(),
            vars: vec![("PATH".into(), "/usr/bin".into())],
        };
        let consents = self.home.join("guests.json");
        let found = rw_guests::find(program.clone(), &around).unwrap();
        Consents::at(&consents).give(&found)?;
        Ok(rw_engine::Guests {
            den: Arc::new(rooms::Rooms {
                layers: layers.clone(),
                limits: Default::default(),
            }),
            around,
            more: vec![program],
            consents,
            corner: dir.join("corner"),
            patience: Default::default(),
            trust: Default::default(),
        })
    }

    fn engine(
        &self,
        ask: &Ask,
        dir: &Path,
        hub: Option<Arc<Servers>>,
    ) -> Result<(mpsc::Sender<Command>, mpsc::Receiver<Event>)> {
        let layers = Layers::open(&ask.project, &dir.join("files"), Default::default())?;
        // Its real place, which is also what `pwd` tells the model.
        let mut opts = Options::new(ask.project.canonicalize()?, dir.join("steps.jsonl"));
        opts.interactive = true;
        opts.max_turns = self.max_turns;
        opts.extra_instructions = ask.instructions.clone();
        opts.places = Some(Places::new(
            &ask.project,
            &self.home,
            self.home.join("config"),
            self.data.join("own"),
        )?);
        opts.models = Some(Arc::new(Switch(self.pace)));
        opts.extra_tools = hub.map(|h| h as Arc<dyn ExtraTools>);
        opts.repair = Some(Arc::new(Fix(layers.clone())));
        if self.guest {
            opts.guests = Some(self.guests(&layers, dir)?);
            opts.guest = Some("own-fake".into());
        }
        let model = Switch(self.pace).connect(None, None)?;
        rw_engine::start(ask.editor.over(Arc::new(layers)), model, opts)
    }
}

struct Fix(Layers);

#[async_trait]
impl rw_engine::Repair for Fix {
    async fn interrupted(&self) -> Result<Vec<(String, u32)>> {
        self.0.interrupted().await
    }
    async fn restore(&self, id: &str) -> Result<()> {
        self.0.restore(id).await
    }
}

#[async_trait]
impl Host for TestHost {
    async fn open(&self, ask: Ask) -> Result<Option<Opened>> {
        let id = match &ask.session {
            Some(id) => {
                if id.contains('/') || !self.data.join(id).join("steps.jsonl").is_file() {
                    return Ok(None);
                }
                id.clone()
            }
            None => format!("{}-{}", now_ms(), self.next.fetch_add(1, Ordering::Relaxed)),
        };
        let dir = self.data.join(&id);
        std::fs::create_dir_all(&dir)?;
        let real = ask.project.canonicalize()?;
        std::fs::write(dir.join("project"), real.to_str().unwrap())?;
        let servers: Vec<ServerConfig> = ask.servers.clone();
        let hub = (!servers.is_empty()).then(|| Arc::new(Servers(Hub::start(servers))));
        if let Some(hub) = &hub {
            let _ = tokio::time::timeout(Duration::from_secs(3), hub.0.settled()).await;
        }
        let (commands, events) = self.engine(&ask, &dir, hub.clone())?;
        Ok(Some(Opened {
            id,
            commands,
            events,
            model: "small".into(),
            effort: None,
            after: Box::pin(async move {
                if let Some(hub) = hub {
                    hub.0.shutdown().await;
                }
                std::fs::write(dir.join("closed"), "").unwrap();
            }),
        }))
    }

    async fn sessions(&self, project: Option<&Path>) -> Result<Vec<Known>> {
        let mut out = vec![];
        for entry in std::fs::read_dir(&self.data)?.flatten() {
            let Ok(of) = std::fs::read_to_string(entry.path().join("project")) else {
                continue;
            };
            let Ok(tree) = rw_engine::load_tree(&entry.path().join("steps.jsonl")) else {
                continue;
            };
            let Some(first) = tree
                .steps
                .get(1)
                .filter(|_| project.is_none_or(|p| p == Path::new(&of)))
            else {
                continue;
            };
            out.push(Known {
                id: entry.file_name().into_string().unwrap(),
                project: of.into(),
                title: first.title.clone(),
                at: tree.steps.last().unwrap().at,
            });
        }
        out.sort_by(|a, b| (b.at, &b.id).cmp(&(a.at, &a.id)));
        Ok(out)
    }

    async fn models(&self, _: &Path) -> Result<Vec<Model>> {
        let model = |id: &str, efforts: &[&str]| Model {
            id: id.into(),
            about: format!("The {id} one"),
            efforts: efforts.iter().map(|e| e.to_string()).collect(),
        };
        Ok(vec![
            model("small", &[]),
            model("large", &["low", "high"]),
            model("broken", &[]),
        ])
    }
}
