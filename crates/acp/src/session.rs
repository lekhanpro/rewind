//! One open session: takes what the editor sends and what the engine reports, one thing at a time.

use crate::calls::{self, Files};
use crate::editor::Editor;
use crate::rpc::{Fault, Outcome, Peer, lock};
use crate::text::{block, clean, iso, one_line, tail};
use crate::turn::OWN;
use crate::wire::{Block, Client};
use crate::{Model, Opened};
use rw_core::*;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

/// Output of running commands is sent at most this often, since each time replaces the last.
const PACE: Duration = Duration::from_millis(150);
const MAX_LIVE: usize = 8_000;
/// How long the engine gets to stop. It gives its runs ten seconds itself, and an apply is never cut off.
const STOP: Duration = Duration::from_secs(60);

pub const BUILD: &str = "build";
pub const PLAN: &str = "plan";
/// The option value that stands for leaving the effort to the model.
const USUAL: &str = "default";

/// What the editor wants from a session.
pub enum Inbox {
    Prompt {
        id: Value,
        prompt: Vec<Block>,
    },
    /// Ends the turn, and prompts that wait.
    Cancel,
    /// Takes back one request.
    CancelRequest(Value),
    SetMode {
        id: Value,
        mode: String,
    },
    SetOption {
        id: Value,
        config: String,
        value: Value,
    },
    Models(Vec<Model>),
    Close(oneshot::Sender<()>),
}

/// The way to the editor for one session.
#[derive(Clone)]
pub struct Out {
    pub peer: Peer,
    pub id: Arc<str>,
    pub client: Client,
    /// Of the messages that are not from the model.
    said: Arc<Mutex<u32>>,
}

impl Out {
    pub fn new(peer: Peer, id: &str, client: Client) -> Self {
        Self {
            peer,
            id: id.into(),
            client,
            said: Arc::default(),
        }
    }

    pub async fn update(&self, kind: &str, mut update: Value) {
        update["sessionUpdate"] = kind.into();
        let params = json!({"sessionId": &*self.id, "update": update});
        self.peer.notify("session/update", params).await
    }

    /// Something from Rewind itself, in Markdown. It becomes part of what the user sees of the conversation, but the
    /// model never gets it.
    pub async fn say(&self, text: &str) {
        let n = {
            let mut said = lock(&self.said);
            *said += 1;
            *said
        };
        // Older clients join it to what the model said just before.
        let content = json!({"type": "text", "text": format!("\n\n{text}\n\n")});
        let id = format!("rewind-{}-{n}", now_ms());
        self.update(
            "agent_message_chunk",
            json!({"messageId": id, "content": content}),
        )
        .await
    }

    /// Something the user can do without. `severity` is "info", "warning" or "error".
    pub async fn notice(&self, severity: &str, title: &str, text: &str) {
        let (title, text) = (one_line(title, 200), clean(text));
        if self.client.session.notices {
            let mut update = json!({"severity": severity, "title": title});
            if !text.trim().is_empty() {
                update["description"] = text.into();
            }
            return self.update("notice", update).await;
        }
        let gap = if text.trim().is_empty() { "" } else { "\n\n" };
        self.say(&format!("**{title}**{gap}{text}")).await
    }

    pub async fn plan(&self, items: &[Todo]) {
        let entries = calls::entries(items);
        if self.client.plan {
            let plan = json!({"type": "items", "planId": "todo", "entries": entries});
            self.update("plan_update", json!({ "plan": plan })).await
        } else {
            self.update("plan", json!({ "entries": entries })).await
        }
    }
}

/// When changes are copied into the user's folder.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Apply {
    Ask,
    /// After every turn, unless there is a conflict.
    Always,
    /// Only on `/apply`.
    Manual,
}

impl Apply {
    const ALL: [Self; 3] = [Self::Ask, Self::Always, Self::Manual];

    fn id(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Always => "always",
            Self::Manual => "manual",
        }
    }
}

/// The prompt that is being worked on.
#[derive(Default)]
pub struct Now {
    pub id: Value,
    pub cancelled: bool,
    /// The run that works on it, and not one of its agents.
    pub run: Option<RunId>,
}

/// A tool call under way.
struct Live {
    call: ToolCall,
    run: RunId,
    out: String,
    /// Has output that the editor does not know.
    news: bool,
    /// The agent that does the work of a `task`.
    child: Option<RunId>,
}

/// A call of the step under way that has ended, with what is shown of it.
struct Ended {
    id: String,
    name: String,
    content: Vec<Value>,
}

pub struct Session {
    pub out: Out,
    pub editor: Editor,
    pub project: PathBuf,
    commands: mpsc::Sender<Command>,
    events: mpsc::Receiver<Event>,
    inbox: mpsc::UnboundedReceiver<Inbox>,
    /// In a lock only so that the session can be shared.
    after: Mutex<Option<Pin<Box<dyn Future<Output = ()> + Send>>>>,

    pub tree: Tree,
    pub tip: StepId,
    pub plan: bool,
    pub apply: Apply,
    model: String,
    effort: Option<String>,
    models: Vec<Model>,
    pub actions: Vec<Action>,

    pub now: Option<Now>,
    pub queue: VecDeque<(Value, Vec<Block>)>,
    /// Settings that must wait until the engine has answered something else.
    later: VecDeque<Inbox>,
    /// A model was asked for by this request, with this name if it is a new one.
    switching: Option<(Value, Option<String>)>,
    /// An error of no run belongs to what was asked last, and is kept here.
    pub expecting: bool,
    pub why: Option<String>,
    /// Applies that can be taken back: the id and the number of files.
    pub applied: Vec<(String, u32)>,
    /// What the last plan of an apply said about commits, and what came of it.
    pub commits: CommitPlan,
    pub brought: Option<Brought>,
    /// Applies that were cut off, from an earlier time.
    pub broken: Vec<(String, u32)>,

    live: Vec<Live>,
    ended: Vec<Ended>,
    /// Agents of the run, with the last things they did.
    children: HashMap<RunId, VecDeque<String>>,
    /// Questions of runs that the user has not answered.
    asks: Vec<(RunId, tokio::task::JoinHandle<()>)>,
    flush: Option<Instant>,
    /// What a search for a step has ended with.
    pub found: Option<String>,
    /// How many problems were shown for the last step that had any.
    problems: Option<(StepId, usize)>,
    /// The engine has stopped.
    dead: bool,
    pub closing: bool,
    closed: Vec<oneshot::Sender<()>>,
}

enum Got {
    Event(Option<Event>),
    Inbox(Option<Inbox>),
    Flush,
}

impl Session {
    /// Waits for the engine to be ready.
    pub async fn new(
        peer: Peer,
        client: Client,
        editor: Editor,
        project: PathBuf,
        opened: Opened,
        inbox: mpsc::UnboundedReceiver<Inbox>,
    ) -> anyhow::Result<Self> {
        let mut events = opened.events;
        editor.begin(&opened.id);
        let tree = loop {
            match events.recv().await {
                Some(Event::Ready { tree, .. }) => break tree,
                Some(_) => {}
                None => {
                    opened.after.await;
                    anyhow::bail!("The session ended before it was ready.")
                }
            }
        };
        let tip = tree.steps.last().map_or(ROOT, |s| s.id);
        Ok(Self {
            out: Out::new(peer, &opened.id, client),
            editor,
            project,
            commands: opened.commands,
            events,
            inbox,
            after: Mutex::new(Some(opened.after)),
            tree,
            tip,
            plan: false,
            apply: Apply::Ask,
            model: opened.model,
            effort: opened.effort,
            models: vec![],
            actions: vec![],
            now: None,
            queue: VecDeque::new(),
            later: VecDeque::new(),
            switching: None,
            expecting: false,
            why: None,
            applied: vec![],
            commits: CommitPlan::default(),
            brought: None,
            broken: vec![],
            live: vec![],
            ended: vec![],
            children: HashMap::new(),
            asks: vec![],
            flush: None,
            found: None,
            problems: None,
            dead: false,
            closing: false,
            closed: vec![],
        })
    }

    /// Modes and settings, as they are part of the answer that opens a session.
    pub fn state(&self) -> Value {
        json!({"modes": self.modes(), "configOptions": self.options()})
    }

    pub async fn replay(&self) {
        let files = self.editor.files().cloned();
        crate::replay::replay(
            &self.out,
            files.as_deref(),
            &self.project,
            &self.tree,
            self.tip,
        )
        .await
    }

    pub async fn run(mut self) {
        self.send_commands().await;
        while !self.closing && !self.dead {
            if let Some((id, prompt)) = self.queue.pop_front() {
                self.prompt(id, prompt).await;
            } else if let Some(message) = self.later.pop_front() {
                self.message(message).await;
            } else {
                let got = self.next().await;
                self.handle(got).await;
            }
        }
        self.end().await
    }

    /// Lets the engine finish what must not be cut off, and then everything go.
    async fn end(&mut self) {
        for (id, _) in std::mem::take(&mut self.queue) {
            self.out
                .peer
                .answer(&id, Ok(json!({"stopReason": "cancelled"})))
                .await;
        }
        self.tidy().await;
        let _ = self.commands.try_send(Command::Quit);
        let (none, _) = mpsc::channel(1);
        // The engine also stops when nobody can send it anything.
        self.commands = none;
        let _ =
            tokio::time::timeout(STOP, async { while self.events.recv().await.is_some() {} }).await;
        let after = lock(&self.after).take();
        if let Some(after) = after {
            after.await;
        }
        self.inbox.close();
        // Whatever came in meanwhile gets an answer, too.
        while let Ok(message) = self.inbox.try_recv() {
            let gone = Fault::no_session(&self.out.id);
            match message {
                Inbox::Prompt { id, .. }
                | Inbox::SetMode { id, .. }
                | Inbox::SetOption { id, .. } => self.out.peer.answer(&id, Err(gone)).await,
                Inbox::Close(done) => self.closed.push(done),
                Inbox::Cancel | Inbox::CancelRequest(_) | Inbox::Models(_) => {}
            }
        }
        for done in self.closed.drain(..) {
            let _ = done.send(());
        }
    }

    pub async fn send(&self, command: Command) {
        // When the engine is gone, its last events tell so.
        let _ = self.commands.send(command).await;
    }

    /// The engine has not said yet whether it takes another model.
    pub fn switching(&self) -> bool {
        self.switching.is_some()
    }

    /// The engine has stopped.
    pub fn gone(&self) -> bool {
        self.dead
    }

    pub fn cancelled(&self) -> bool {
        self.closing || self.dead || self.now.as_ref().is_some_and(|n| n.cancelled)
    }

    /// Safe to drop at any time; nothing gets lost.
    async fn next(&mut self) -> Got {
        let flush = self.flush;
        tokio::select! {
            e = self.events.recv(), if !self.dead => Got::Event(e),
            m = self.inbox.recv(), if !self.closing => Got::Inbox(m),
            _ = tokio::time::sleep_until(flush.unwrap_or_else(Instant::now)), if flush.is_some() => Got::Flush,
        }
    }

    async fn handle(&mut self, got: Got) -> Option<Event> {
        match got {
            Got::Event(Some(e)) => {
                self.event(&e).await;
                return Some(e);
            }
            Got::Event(None) => self.dead = true,
            Got::Inbox(Some(m)) => self.message(m).await,
            // The connection has ended.
            Got::Inbox(None) => self.close().await,
            Got::Flush => self.flush().await,
        }
        None
    }

    /// Goes on with everything else until an event comes, or until `limit`.
    pub async fn event_until(&mut self, limit: Option<Instant>) -> Option<Event> {
        let got = tokio::select! {
            got = self.next() => got,
            _ = tokio::time::sleep_until(limit.unwrap_or_else(Instant::now)), if limit.is_some() => return None,
        };
        self.handle(got).await
    }

    /// Goes on with everything else until `work` is done. None when the turn is cancelled, or, if `impatient`, when
    /// the user has said something new.
    pub async fn during<T>(&mut self, work: impl Future<Output = T>, impatient: bool) -> Option<T> {
        tokio::pin!(work);
        loop {
            if self.cancelled() || impatient && !self.queue.is_empty() {
                return None;
            }
            let got = tokio::select! {
                done = &mut work => return Some(done),
                got = self.next() => got,
            };
            self.handle(got).await;
        }
    }

    // ------------------------------------------------------------ from the editor

    async fn message(&mut self, message: Inbox) {
        match message {
            Inbox::Prompt { id, prompt } => self.queue.push_back((id, prompt)),
            Inbox::Cancel => {
                self.cancel().await;
                for (id, _) in std::mem::take(&mut self.queue) {
                    self.out
                        .peer
                        .answer(&id, Ok(json!({"stopReason": "cancelled"})))
                        .await;
                }
            }
            Inbox::CancelRequest(id) => {
                if self.now.as_ref().is_some_and(|n| n.id == id) {
                    return self.cancel().await;
                }
                if let Some(i) = self.queue.iter().position(|q| q.0 == id) {
                    self.queue.remove(i);
                    self.out
                        .peer
                        .answer(&id, Ok(json!({"stopReason": "cancelled"})))
                        .await;
                }
            }
            Inbox::SetMode { id, mode } => {
                let set = self.set_mode(&mode);
                let answer = set.map(|()| json!({}));
                let changed = answer.is_ok();
                self.out.peer.answer(&id, answer).await;
                if changed {
                    self.send_options().await;
                }
            }
            Inbox::SetOption { id, config, value } => self.set_option(id, config, value).await,
            Inbox::Models(models) => {
                self.models = models;
                self.send_options().await;
            }
            Inbox::Close(done) => {
                self.closed.push(done);
                self.close().await;
            }
        }
    }

    async fn close(&mut self) {
        self.closing = true;
        self.cancel().await;
    }

    async fn cancel(&mut self) {
        let Some(now) = &mut self.now else { return };
        now.cancelled = true;
        if let Some(run) = now.run {
            self.send(Command::Cancel { run }).await;
        }
    }

    fn set_mode(&mut self, mode: &str) -> Result<(), Fault> {
        self.plan = match mode {
            BUILD => false,
            PLAN => true,
            _ => {
                return Err(Fault::params(format!(
                    "There is no mode {mode:?}, only build and plan."
                )));
            }
        };
        Ok(())
    }

    async fn set_option(&mut self, id: Value, config: String, value: Value) {
        let options = self.options();
        let options = options.as_array().map_or(&[][..], |o| o);
        let known = options.iter().find(|o| o["id"] == config.as_str());
        let fault = match known {
            None => Some(format!("There is no setting {config:?}.")),
            Some(o) => {
                let values = o["options"].as_array();
                let allowed = values.is_some_and(|v| v.iter().any(|v| v["value"] == value));
                (!allowed).then(|| format!("The setting {config:?} cannot be {value}."))
            }
        };
        if let Some(why) = fault {
            return self.out.peer.answer(&id, Err(Fault::params(why))).await;
        }
        let text = value.as_str().unwrap_or("").to_string();
        match config.as_str() {
            "mode" => {
                let _ = self.set_mode(&text);
                self.out
                    .peer
                    .answer(&id, Ok(json!({"configOptions": self.options()})))
                    .await;
                self.out
                    .update("current_mode_update", json!({"currentModeId": text}))
                    .await;
            }
            "apply" => {
                self.apply = Apply::ALL
                    .into_iter()
                    .find(|a| a.id() == text)
                    .unwrap_or(self.apply);
                self.out
                    .peer
                    .answer(&id, Ok(json!({"configOptions": self.options()})))
                    .await;
            }
            // The engine answers these, one at a time.
            _ if self.switching.is_some() || self.expecting => {
                self.later.push_back(Inbox::SetOption { id, config, value });
            }
            "model" => {
                let efforts = self.info(&text).map_or(&[][..], |m| &m.efforts);
                // What the new model does not have would be refused.
                let keep = self.effort.as_ref().is_none_or(|e| efforts.contains(e));
                let effort = (!keep).then(|| USUAL.to_string());
                self.switching = Some((id, Some(text.clone())));
                self.send(Command::SetModel {
                    model: Some(text),
                    effort,
                })
                .await;
            }
            _ => {
                self.switching = Some((id, None));
                self.send(Command::SetModel {
                    model: None,
                    effort: Some(text),
                })
                .await;
            }
        }
    }

    // ------------------------------------------------------------ settings

    fn modes(&self) -> Value {
        json!({
            "currentModeId": if self.plan { PLAN } else { BUILD },
            "availableModes": [
                {"id": BUILD, "name": "Build", "description": "Work on the task in a safe copy of the project"},
                {"id": PLAN, "name": "Plan", "description": "Only look around and answer with a plan"},
            ],
        })
    }

    fn info(&self, model: &str) -> Option<&Model> {
        self.models.iter().find(|m| m.id == model)
    }

    fn options(&self) -> Value {
        let modes = self.modes();
        let modes: Vec<_> = modes["availableModes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|m| json!({"value": m["id"], "name": m["name"], "description": m["description"]}))
            .collect();
        let mut models: Vec<_> = self
            .models
            .iter()
            .map(|m| {
                let mut out = json!({"value": m.id, "name": m.id});
                if !m.about.is_empty() {
                    out["description"] = one_line(&m.about, 200).into();
                }
                out
            })
            .collect();
        if self.info(&self.model).is_none() {
            models.insert(0, json!({"value": self.model, "name": self.model}));
        }
        let mut out = vec![
            json!({
                "id": "mode", "name": "Mode", "category": "mode", "type": "select",
                "description": "Whether the agent works on the task or only plans it",
                "currentValue": if self.plan { PLAN } else { BUILD }, "options": modes,
            }),
            json!({
                "id": "model", "name": "Model", "category": "model", "type": "select",
                "currentValue": self.model, "options": models,
            }),
        ];
        let mut efforts = self.info(&self.model).map_or(vec![], |m| m.efforts.clone());
        if let Some(e) = self.effort.as_ref().filter(|e| !efforts.contains(e)) {
            efforts.push(e.clone());
        }
        if !efforts.is_empty() {
            let usual = json!({"value": USUAL, "name": "Default"});
            let efforts = efforts
                .iter()
                .filter(|e| *e != USUAL)
                .map(|e| json!({"value": e, "name": e}));
            out.push(json!({
                "id": "effort", "name": "Effort", "category": "thought_level", "type": "select",
                "description": "How hard the model thinks",
                "currentValue": self.effort.as_deref().unwrap_or(USUAL),
                "options": std::iter::once(usual).chain(efforts).collect::<Vec<_>>(),
            }));
        }
        out.push(json!({
            "id": "apply", "name": "Apply changes", "type": "select",
            "description": "The agent works in a copy. This says when its changes go into your folder",
            "currentValue": self.apply.id(),
            "options": [
                {"value": "ask", "name": "Ask after each turn", "description": "Shows the changes and asks"},
                {"value": "always", "name": "Apply after each turn",
                    "description": "Without asking, unless there is a conflict or a file that runs by itself"},
                {"value": "manual", "name": "Only with /apply", "description": "Changes wait in the session"},
            ],
        }));
        out.into()
    }

    pub async fn send_options(&self) {
        self.out
            .update(
                "config_option_update",
                json!({"configOptions": self.options()}),
            )
            .await
    }

    async fn send_commands(&self) {
        let own = OWN.iter().map(|(name, hint, about)| (*name, *hint, *about));
        let taken = |a: &&Action| !OWN.iter().any(|o| o.0 == a.name);
        let more = self.actions.iter().filter(taken);
        let more = more.map(|a| (a.name.as_str(), a.args.as_str(), a.about.as_str()));
        let list: Vec<_> = own
            .chain(more)
            .map(|(name, hint, about)| {
                let mut out = json!({"name": name, "description": one_line(about, 300)});
                if !hint.is_empty() {
                    out["input"] = json!({"hint": one_line(hint, 100)});
                }
                out
            })
            .collect();
        self.out
            .update(
                "available_commands_update",
                json!({"availableCommands": list}),
            )
            .await
    }

    // ------------------------------------------------------------ from the engine

    fn is_main(&self, run: RunId) -> bool {
        self.now.as_ref().is_some_and(|n| n.run == Some(run))
    }

    async fn event(&mut self, event: &Event) {
        match event {
            Event::Text { run, text } if self.is_main(*run) => {
                self.chunk("agent_message_chunk", *run, text).await
            }
            Event::Thinking { run, text } if self.is_main(*run) => {
                self.chunk("agent_thought_chunk", *run, text).await
            }
            Event::RunStarted {
                run, race: None, ..
            } if !self.children.contains_key(run) => {
                self.expecting = false;
                if let Some(now) = &mut self.now {
                    now.run = Some(*run);
                }
                // Without a prompt nobody would see what it does.
                if self.now.as_ref().is_none_or(|n| n.cancelled) {
                    self.send(Command::Cancel { run: *run }).await;
                }
            }
            Event::RunChanged { run, state, note } => self.run_changed(*run, *state, note).await,
            Event::Delegated {
                parent,
                child,
                title,
            } => self.delegated(*parent, *child, title),
            Event::ToolStarted { run, call } => self.tool_started(*run, call).await,
            Event::ToolOutput { run, call_id, text } => {
                if let Some(l) = self
                    .live
                    .iter_mut()
                    .find(|l| l.run == *run && l.call.id == *call_id)
                {
                    l.out.push_str(text);
                    if l.out.len() > 4 * MAX_LIVE {
                        l.out = tail(&l.out, 2 * MAX_LIVE).to_string();
                    }
                    l.news = true;
                    self.flush.get_or_insert(Instant::now() + PACE);
                }
            }
            Event::ToolEnded {
                run,
                call_id,
                ok,
                output,
            } => self.tool_ended(*run, call_id, *ok, output).await,
            Event::StepAdded { step } => self.step_added(step).await,
            Event::Ask {
                id,
                run,
                question,
                detail,
                more,
            } => {
                let all = match more.is_empty() {
                    true => detail.clone(),
                    false => format!("{detail}\n\n{more}"),
                };
                self.ask(*id, *run, question, &all).await
            }
            Event::Question {
                id,
                run,
                question,
                detail,
                choices,
                ..
            } => self.choose(*id, *run, question, detail, choices).await,
            Event::Todos { run, items } if self.is_main(*run) => self.out.plan(items).await,
            Event::Context { run, used, limit } if self.is_main(*run) => {
                self.out
                    .update("usage_update", json!({"used": used, "size": limit}))
                    .await
            }
            Event::Compacted { run, before, after } => self.compacted(*run, *before, *after).await,
            Event::Waiting { until, reason, .. } => {
                let seconds = until.saturating_sub(now_ms()).div_ceil(1000);
                let text = format!("{reason}\n\nTrying again by itself in {seconds} seconds.");
                self.out
                    .notice("warning", "Waiting for the model's server", &text)
                    .await
            }
            Event::Diagnostics { step, items } if !items.is_empty() => {
                self.diagnostics(*step, items).await
            }
            Event::Checked {
                step,
                command,
                passed,
                note,
            } => {
                let title = if *passed {
                    "Check passed"
                } else {
                    "Check failed"
                };
                let mut text = calls::command(command);
                if !note.trim().is_empty() {
                    text += &format!("\n\n{}", clean(note));
                }
                self.card(json!({
                    "title": format!("{title}: {}", one_line(command, 200)),
                    "kind": "execute",
                    "status": if *passed { "completed" } else { "failed" },
                    "content": [calls::text(format!("{text}\n\nOn the files of step {step}."))],
                }))
                .await
            }
            Event::BisectEnded { step, note, .. } => {
                self.found = Some(note.clone());
                let found = step.and_then(|s| self.tree.get(s));
                let text = match found {
                    Some(s) => format!(
                        "Step {} broke it: **{}**\n\n{}",
                        s.id,
                        clean(&s.title),
                        block(&clean(note), "")
                    ),
                    None => clean(note),
                };
                self.out.say(&text).await
            }
            Event::CommitsPlanned { plan, .. } => self.commits = plan.clone(),
            Event::CommitsBrought { brought, .. } => self.brought = Some(brought.clone()),
            Event::Actions { list } => {
                self.actions = list.clone();
                self.send_commands().await
            }
            Event::ModelChanged { effort, .. } => {
                self.effort = effort.clone();
                match self.switching.take() {
                    Some((id, model)) => {
                        self.model = model.unwrap_or_else(|| self.model.clone());
                        self.out
                            .peer
                            .answer(&id, Ok(json!({"configOptions": self.options()})))
                            .await
                    }
                    None => self.send_options().await,
                }
            }
            Event::Notice { title, text } => {
                self.out
                    .say(&format!(
                        "**{}**\n\n{}",
                        clean(title),
                        block(&clean(text), "")
                    ))
                    .await
            }
            Event::Interrupted { id, files } => self.broken.push((id.clone(), *files)),
            Event::Error {
                run: Some(run),
                text,
            } => {
                if self.is_main(*run) {
                    self.why = Some(clean(text));
                } else if let Some(did) = self.children.get_mut(run) {
                    did.push_back(one_line(text, 200));
                }
            }
            Event::Error { run: None, text } => {
                if let Some((id, _)) = self.switching.take() {
                    let fault = Fault::from(anyhow::anyhow!(clean(text)));
                    self.out.peer.answer(&id, Err(fault)).await
                } else if self.expecting {
                    self.why = Some(clean(text));
                } else {
                    self.out.notice("error", "Something went wrong", text).await
                }
            }
            // Races are not started from here, and `turn` looks for the answers it waits for itself.
            _ => {}
        }
    }

    async fn chunk(&self, kind: &str, run: RunId, text: &str) {
        // Every reply of the model becomes a step, and so a message of its own.
        let id = format!(
            "{run}-{}-{}",
            self.tip,
            if kind == "agent_message_chunk" {
                "text"
            } else {
                "thought"
            }
        );
        let content = json!({"type": "text", "text": text});
        self.out
            .update(kind, json!({"messageId": id, "content": content}))
            .await
    }

    /// Something that looks like a tool call and is complete at once.
    pub async fn card(&self, mut card: Value) {
        let n = {
            let mut said = lock(&self.out.said);
            *said += 1;
            *said
        };
        card["toolCallId"] = format!("rewind-{}-{n}", now_ms()).into();
        self.out.update("tool_call", card).await
    }

    async fn run_changed(&mut self, run: RunId, state: RunState, note: &str) {
        match state {
            RunState::Done { .. } | RunState::Failed | RunState::Cancelled => {}
            // Such as which step a search has come to.
            RunState::Checking if self.is_main(run) => {
                return self
                    .chunk("agent_thought_chunk", run, &format!("{note}\n"))
                    .await;
            }
            _ => return,
        }
        // A question of a run that is over needs no answer.
        for (of, ask) in std::mem::take(&mut self.asks) {
            match of == run {
                true => take_back(ask).await,
                false => self.asks.push((of, ask)),
            }
        }
        // Calls it never came to end are over, too.
        for l in std::mem::take(&mut self.live) {
            if l.run != run {
                self.live.push(l);
            } else if self.is_main(run) && !calls::is_plan(&l.call) {
                let update = json!({"toolCallId": calls::id(run, &l.call.id), "status": "failed"});
                self.out.update("tool_call_update", update).await;
            }
        }
    }

    async fn tool_started(&mut self, run: RunId, call: &ToolCall) {
        let begin = calls::begin(run, call, &self.project);
        if let Some(did) = self.children.get_mut(&run) {
            did.push_back(begin["title"].as_str().unwrap_or("").to_string());
            while did.len() > 12 {
                did.pop_front();
            }
            if let Some(l) = self.live.iter_mut().find(|l| l.child == Some(run)) {
                l.news = true;
                self.flush.get_or_insert(Instant::now() + PACE);
            }
        } else if !calls::is_plan(call) {
            let mut begin = begin;
            begin["status"] = "in_progress".into();
            self.out.update("tool_call", begin).await;
        }
        self.live.push(Live {
            call: call.clone(),
            run,
            out: String::new(),
            news: false,
            child: None,
        });
    }

    fn delegated(&mut self, parent: RunId, child: RunId, title: &str) {
        self.children.insert(child, VecDeque::new());
        let free = |l: &&mut Live| l.run == parent && l.call.name == "task" && l.child.is_none();
        let named = |l: &&mut Live| {
            let args = calls::Args::of(&l.call);
            one_line(args.str(&["title", "description"]), 60) == one_line(title, 60)
        };
        let at = self
            .live
            .iter_mut()
            .filter(free)
            .position(|l| named(&l))
            .unwrap_or(0);
        if let Some(l) = self.live.iter_mut().filter(free).nth(at) {
            l.child = Some(child);
        }
    }

    /// Sends what running tools have put out since the last time.
    async fn flush(&mut self) {
        self.flush = None;
        for i in 0..self.live.len() {
            let l = &mut self.live[i];
            if !std::mem::take(&mut l.news) || self.children.contains_key(&l.run) {
                continue;
            }
            let content = match l.child.and_then(|c| self.children.get(&c)) {
                Some(did) => did.iter().map(|d| format!("- {d}\n")).collect(),
                None => {
                    let line = calls::command(calls::Args::of(&l.call).str(&["command"]));
                    format!("{line}\n\n{}", block(tail(&clean(&l.out), MAX_LIVE), ""))
                }
            };
            let update = json!({
                "toolCallId": calls::id(l.run, &l.call.id),
                "content": [calls::text(content)],
            });
            self.out.update("tool_call_update", update).await;
        }
    }

    async fn tool_ended(&mut self, run: RunId, call_id: &str, ok: bool, output: &str) {
        let Some(i) = self
            .live
            .iter()
            .position(|l| l.run == run && l.call.id == call_id)
        else {
            return;
        };
        let call = self.live.remove(i).call;
        for path in self.editor.news() {
            let text = "The agent reads what you typed, but commands and searches only see the saved file. Save it if they \
                should know.";
            let title = format!("{} has changes that are not saved", path.display());
            self.out.notice("info", &title, text).await;
        }
        let edit = match call.name.as_str() {
            "write" | "edit" if ok => {
                let path = calls::Args::of(&call).path(&self.project);
                let seen = path.and_then(|p| self.editor.edit(&p, |e| calls::fits(&call, e)));
                seen.or_else(|| calls::guess(&call, &self.project))
            }
            _ => None,
        };
        if self.children.contains_key(&run) || calls::is_plan(&call) && ok {
            return;
        }
        let mut update = json!({
            "toolCallId": calls::id(run, call_id),
            "status": if ok { "completed" } else { "failed" },
        });
        let content = match &edit {
            Some(edit) => {
                let line = calls::first_change(edit);
                update["locations"] = json!([calls::location(&self.project, &edit.path, line)]);
                let mut content = vec![calls::diff(&self.project, edit)];
                // Anything longer than a confirmation is worth reading.
                if output.trim().lines().count() > 1 {
                    content.extend(calls::result(&call, output));
                }
                content
            }
            None => calls::result(&call, output),
        };
        if !content.is_empty() {
            update["content"] = content.clone().into();
        }
        self.out.update("tool_call_update", update).await;
        self.ended.push(Ended {
            id: calls::id(run, call_id),
            name: call.name,
            content,
        });
    }

    async fn step_added(&mut self, step: &Step) {
        let first = step.kind == StepKind::User
            && !self.tree.steps.iter().any(|s| s.kind == StepKind::User);
        if self.tree.steps.len() == step.id as usize {
            self.tree.steps.push(step.clone());
        }
        // The first step of an agent also stands on the tip, but belongs to another run.
        let main = self
            .now
            .as_ref()
            .and_then(|n| n.run)
            .is_none_or(|run| run == step.run);
        if step.parent != Some(self.tip) || !main {
            return;
        }
        self.tip = step.id;
        if first {
            self.out
                .update(
                    "session_info_update",
                    json!({"title": one_line(&step.title, 200)}),
                )
                .await;
        }
        // Files that commands and agents have changed. Those of the edit tools are shown already.
        let ended = std::mem::take(&mut self.ended);
        let by_command = |e: &&Ended| matches!(e.name.as_str(), "bash" | "task");
        let (Some(last), Some(files)) =
            (ended.iter().rfind(by_command), self.editor.files().cloned())
        else {
            return;
        };
        let mut changed = Files::of(&*files, &self.project, step).await;
        let shown: Vec<_> = ended
            .iter()
            .filter(|e| !by_command(e))
            .flat_map(|e| &e.content)
            .filter_map(|c| c["path"].as_str())
            .map(PathBuf::from)
            .collect();
        changed
            .list
            .retain(|(path, _)| !shown.contains(&self.project.join(path)));
        if changed.list.is_empty() {
            return;
        }
        let mut content = last.content.clone();
        content.extend(changed.list.into_iter().map(|f| f.1));
        self.out
            .update(
                "tool_call_update",
                json!({"toolCallId": last.id, "content": content}),
            )
            .await
    }

    async fn compacted(&self, run: RunId, before: u64, after: u64) {
        let id = format!("{run}-{}", now_ms());
        if self.out.client.session.compaction {
            let update = json!({"compactionId": id, "status": "completed"});
            return self.out.update("compaction_update", update).await;
        }
        let text = format!(
            "The model gets a summary of the older turns from now on, to make room: about {after} tokens instead of \
             {before}. The session keeps everything."
        );
        self.out
            .notice("info", "Older turns were summarised", &text)
            .await
    }

    async fn diagnostics(&mut self, step: StepId, items: &[Diagnostic]) {
        // What is found later about the same files comes with everything before it.
        let known = match self.problems {
            Some((of, n)) if of == step => n.min(items.len()),
            _ => 0,
        };
        self.problems = Some((step, items.len()));
        let items = &items[known..];
        if items.is_empty() {
            return;
        }
        let line = |d: &Diagnostic| {
            let what = match d.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Hint => "hint",
            };
            let place = format!("{}:{}:{}", d.path.display(), d.line, d.column);
            format!(
                "{place} {what}: {} ({})",
                clean(&d.message),
                clean(&d.source)
            )
        };
        let lines: Vec<_> = items.iter().take(50).map(line).collect();
        let more = items.len().saturating_sub(50);
        let more = if more > 0 {
            format!("\n{more} more")
        } else {
            String::new()
        };
        let places: Vec<_> = items
            .iter()
            .take(50)
            .map(|d| calls::location(&self.project, &d.path, Some(d.line.max(1))))
            .collect();
        let errors = items
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .count();
        self.card(json!({
            "title": format!("New problems after step {step}: {errors} of {} are errors", items.len()),
            "kind": "read",
            "status": if errors > 0 { "failed" } else { "completed" },
            "content": [calls::text(block(&(lines.join("\n") + &more), ""))],
            "locations": places,
        }))
        .await
    }

    /// Puts a question of a run to the user, while everything else goes on.
    async fn ask(&mut self, id: u32, run: RunId, question: &str, detail: &str) {
        let of_child = self.children.contains_key(&run);
        let mut about = format!("**{}**", clean(question));
        if !detail.trim().is_empty() {
            about += &format!("\n\n{}", block(&clean(detail), ""));
        }
        // The question belongs to the call that is waiting for it, if the editor knows that one.
        let waiting = self
            .live
            .iter()
            .rfind(|l| l.run == run && !of_child && !calls::is_plan(&l.call));
        let call = waiting.map(|l| calls::id(run, &l.call.id));
        let own = call
            .is_none()
            .then(|| format!("ask-{run}-{id}-{}", now_ms()));
        let mut tool = json!({
            "toolCallId": own.clone().or(call),
            "content": [calls::text(about)],
        });
        if own.is_some() {
            tool["title"] = one_line(question, 300).into();
            tool["kind"] = "other".into();
            tool["status"] = "pending".into();
        }
        let options = json!([
            {"optionId": "yes", "name": "Allow", "kind": "allow_once"},
            {"optionId": "no", "name": "Do not allow", "kind": "reject_once"},
        ]);
        let params = json!({"sessionId": &*self.out.id, "toolCall": tool, "options": options});
        let (out, commands) = (self.out.clone(), self.commands.clone());
        let ask = tokio::spawn(async move {
            let yes =
                chosen(&out.peer.ask("session/request_permission", params).await) == Some("yes");
            let _ = commands.send(Command::Answer { id, yes }).await;
            if let Some(own) = own {
                let status = if yes { "completed" } else { "failed" };
                out.update(
                    "tool_call_update",
                    json!({"toolCallId": own, "status": status}),
                )
                .await;
            }
        });
        self.asks.push((run, ask));
    }

    /// A question with choices. Editors only know permissions, so each choice is one way to allow.
    async fn choose(
        &mut self,
        id: u32,
        run: RunId,
        question: &str,
        detail: &str,
        choices: &[Choice],
    ) {
        let mut about = format!("**{}**", clean(question));
        if !detail.trim().is_empty() {
            about += &format!("\n\n{}", block(&clean(detail), ""));
        }
        for c in choices.iter().filter(|c| !c.about.trim().is_empty()) {
            about += &format!("\n\n{}: {}", clean(&c.label), clean(&c.about));
        }
        let own = format!("ask-{run}-{id}-{}", now_ms());
        let mut options: Vec<_> = choices
            .iter()
            .enumerate()
            .map(|(n, c)| json!({"optionId": n.to_string(), "name": one_line(&c.label, 100), "kind": "allow_once"}))
            .collect();
        options.push(json!({"optionId": "no", "name": "No answer", "kind": "reject_once"}));
        let params = json!({
            "sessionId": &*self.out.id,
            "toolCall": {
                "toolCallId": &own,
                "title": one_line(question, 300),
                "kind": "other",
                "status": "pending",
                "content": [calls::text(about)],
            },
            "options": options,
        });
        let labels: Vec<String> = choices.iter().map(|c| c.label.clone()).collect();
        let (out, commands) = (self.out.clone(), self.commands.clone());
        let ask = tokio::spawn(async move {
            let answer = out.peer.ask("session/request_permission", params).await;
            let picked =
                chosen(&answer).and_then(|c| labels.get(c.parse::<usize>().ok()?).cloned());
            let status = if picked.is_some() {
                "completed"
            } else {
                "failed"
            };
            let command = match picked {
                Some(label) => Command::Reply {
                    id,
                    said: vec![label],
                },
                None => Command::Answer { id, yes: false },
            };
            let _ = commands.send(command).await;
            out.update(
                "tool_call_update",
                json!({"toolCallId": own, "status": status}),
            )
            .await;
        });
        self.asks.push((run, ask));
    }

    /// Everything of a turn that is over.
    pub async fn tidy(&mut self) {
        (self.now, self.why, self.found, self.expecting, self.flush) =
            (None, None, None, false, None);
        // The turn is over, so nothing of it may look as if it still went on.
        for l in std::mem::take(&mut self.live) {
            if !self.children.contains_key(&l.run) && !calls::is_plan(&l.call) {
                let id = calls::id(l.run, &l.call.id);
                let update = json!({"toolCallId": id, "status": "failed"});
                self.out.update("tool_call_update", update).await;
            }
        }
        self.ended.clear();
        self.children.clear();
        for (_, ask) in std::mem::take(&mut self.asks) {
            take_back(ask).await;
        }
    }

    /// What `Out` cannot know: that the session was worked in.
    pub async fn touched(&self) {
        self.out
            .update("session_info_update", json!({"updatedAt": iso(now_ms())}))
            .await
    }
}

/// Once this returns, the editor knows that nobody waits for its answer.
async fn take_back(ask: tokio::task::JoinHandle<()>) {
    ask.abort();
    let _ = ask.await;
}

/// The option the user picked. Anything that is not clearly a choice is none.
pub fn chosen(answer: &Outcome) -> Option<&str> {
    let outcome = answer.as_ref().ok()?.get("outcome")?;
    if outcome.get("outcome")?.as_str()? != "selected" {
        return None;
    }
    outcome.get("optionId")?.as_str()
}
