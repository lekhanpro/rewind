//! What the user and the project add in files: instructions, skills, commands, agents, hooks and notes, through
//! `rw_ext`.

use crate::agents::{EXPLORER, WORKER};
use crate::problems::last_result;
use crate::run::Run;
use crate::text::cut_middle;
use crate::{Engine, lock};
use anyhow::{Context, bail};
use rw_core::*;
use rw_ext::{Agent, Approval, Ext, Memory, Moment, Origin, Prompt, Rule, Trust, Verdict, render};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Begins a message that a hook has added.
pub const FROM_HOOK: &str = "[Added by a hook]";
const MAX_SKILLS: usize = 8_000;
const MAX_AGENTS: usize = 4_000;
/// How often hooks can send the model back to work in one run.
const MAX_AGAIN: u32 = 3;

pub struct Own {
    /// Loaded again before every run. Runs keep the one they began with.
    pub now: Mutex<Arc<Ext>>,
    pub trust: Trust,
    pub memory: Memory,
}

/// Hooks and tools of this crate read files and may take a moment.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> anyhow::Result<T> {
    tokio::task::spawn_blocking(work).await?
}

impl Own {
    pub fn load(places: rw_ext::Places) -> Self {
        Self {
            trust: Trust::open(&places),
            memory: Memory::open(&places),
            now: Mutex::new(Arc::new(Ext::load(places))),
        }
    }

    pub fn ext(&self) -> Arc<Ext> {
        lock(&self.now).clone()
    }
}

impl Engine {
    pub fn warn_about_files(&self) {
        let Some(own) = &self.own else { return };
        let warnings = own.ext().warnings.join("\n");
        if !warnings.is_empty() {
            self.notice("Some of your files were left out", warnings);
        }
    }

    /// Reads the files again and tells the interface when the list of actions changed.
    pub async fn reload(&self) -> Option<Arc<Ext>> {
        let own = self.own.as_ref()?;
        let old = own.ext();
        let places = old.places.clone();
        let new = blocking(move || Ok(Arc::new(Ext::load(places)))).await;
        own.trust.refresh();
        // Whatever went wrong, the old one is still good.
        let new = new.ok()?;
        *lock(&own.now) = new.clone();
        if new.actions() != old.actions() {
            self.send_actions();
        }
        if new.warnings != old.warnings {
            self.warn_about_files();
        }
        Some(new)
    }

    /// An agent described in a file.
    pub fn own_agent(&self, name: &str) -> anyhow::Result<Agent> {
        let ext = self.own.as_ref().map(|o| o.ext());
        if let Some(agent) = ext.as_ref().and_then(|e| e.agent(name)) {
            return Ok(agent.clone());
        }
        let names = ext
            .iter()
            .flat_map(|e| e.agents.iter().map(|a| a.name.clone()));
        let names: Vec<_> = ["explorer".into(), "worker".into()]
            .into_iter()
            .chain(names)
            .collect();
        bail!(
            "There is no agent `{name}`. There are: {}.",
            names.join(", ")
        )
    }

    /// What such an agent is told, with the skills it starts with.
    pub fn own_brief(&self, agent: &Agent, worker: bool) -> anyhow::Result<String> {
        let mut about = String::from(if worker { WORKER } else { EXPLORER });
        about.push_str("\n\n");
        about.push_str(&agent.prompt()?);
        let ext = self.own.as_ref().map(|o| o.ext());
        for name in &agent.skills {
            if let Some(ext) = &ext
                && let Ok(text) = ext.call_skill(&json!({"name": name}))
            {
                about.push_str(&format!("\n\n# Skill {name}\n\n{text}"));
            }
        }
        Ok(about)
    }

    /// Whether this is one of the actions from files, and the text for the model if so.
    pub fn own_action(&self, name: &str, args: &str) -> Option<anyhow::Result<String>> {
        let ext = self.own.as_ref()?.ext();
        let prompt = ext.prompt(name)?;
        Some(prompt.expand(args).map(|text| for_agent(prompt, text)))
    }

    /// Whether it has lines for the shell, or tools that it wants to use without a question.
    pub fn wants_more(&self, name: &str) -> bool {
        let ext = self.own.as_ref().map(|o| o.ext());
        let prompt = ext.as_ref().and_then(|e| e.prompt(name));
        prompt.is_some_and(|p| {
            !p.tools.is_empty() || p.lines("").is_ok_and(|lines| !lines.is_empty())
        })
    }

    pub fn detected_check(&self) -> Option<String> {
        let ext = self.own.as_ref()?.ext();
        ext.detected.check().map(String::from)
    }

    /// The answers to `/skills`, `/agents`, `/hooks` and `/memory`.
    pub fn own_notice(&self, what: &str, args: &str) -> anyhow::Result<String> {
        let Some(own) = self.own.as_ref() else {
            return Ok(format!("No {what} are set up here."));
        };
        let ext = own.ext();
        let place = |origin: Origin| match origin {
            Origin::User => "",
            Origin::Project => "  (project)",
        };
        let list = |lines: Vec<String>, none: &str| match lines.is_empty() {
            true => none.to_string(),
            false => lines.join("\n"),
        };
        let (word, rest) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
        Ok(match what {
            "skills" => {
                let lines = ext
                    .prompts
                    .iter()
                    .map(|p| format!("/{}{}\n    {}", p.name, place(p.origin), p.about));
                list(
                    lines.collect(),
                    "None yet. A skill is a folder with a SKILL.md in ~/.config/rewind/skills or .rewind/skills, a command \
                     a markdown file in the folder commands beside it.",
                )
            }
            "agents" => {
                let lines = ext
                    .agents
                    .iter()
                    .map(|a| format!("{}{}\n    {}", a.name, place(a.origin), a.about));
                let all = [
                    "explorer\n    Looks around and reports. Built in.".to_string(),
                    "worker\n    Changes files in a copy of its own, which is merged. Built in."
                        .into(),
                ];
                all.into_iter().chain(lines).collect::<Vec<_>>().join("\n")
            }
            "hooks" if word == "reset" => {
                for (fingerprint, _) in own.trust.list() {
                    own.trust.forget(&fingerprint)?;
                }
                "You will be asked about the hooks of this project again.".into()
            }
            "hooks" => {
                let lines = ext.hooks.list().iter().map(|h| {
                    let answer = h.approval(&ext.places);
                    let answer = answer.map_or(Some(true), |a| own.trust.answer(&a.fingerprint));
                    let state = match answer {
                        Some(true) => "on ",
                        Some(false) => "off",
                        None => "asks first",
                    };
                    let place = if h.sandbox {
                        "in the sandbox"
                    } else {
                        "outside the sandbox"
                    };
                    // What Rewind puts in front of a plugin's command says nothing to the user.
                    let line = h.line();
                    let line = match line.split_once('\n') {
                        Some((first, rest)) if first.starts_with("export CLAUDE_PLUGIN_ROOT=") => {
                            rest
                        }
                        _ => &line,
                    };
                    let packs = ext.places.packs.homes();
                    let pack = packs.iter().find(|(_, home)| h.file.starts_with(home));
                    let from = pack.map_or(String::new(), |(name, _)| format!(", from {name}"));
                    format!("{state}  {}  {line}  ({place}{from})", h.when.name())
                });
                list(
                    lines.collect(),
                    "None yet. They go into ~/.config/rewind/hooks.json.",
                )
            }
            _ => {
                let kept = match word {
                    "" => None,
                    "remove" | "forget" => Some(format!("Forgotten: {}", own.memory.remove(rest)?)),
                    "add" => Some(remembered(&own.memory, rest)?),
                    _ => Some(remembered(&own.memory, args)?),
                };
                match kept {
                    Some(text) => text,
                    None => {
                        let notes = own.memory.list()?.into_iter().enumerate();
                        let notes = notes.map(|(n, t)| format!("{}. {t}", n + 1));
                        list(
                            notes.collect(),
                            "Nothing yet. `/memory <text>` adds a note that every session in this project starts with.",
                        )
                    }
                }
            }
        })
    }
}

/// Keeps a note, and says how to take it back.
fn remembered(memory: &Memory, text: &str) -> anyhow::Result<String> {
    let kept = memory.add(text)?;
    let at = memory.list()?.iter().position(|n| *n == kept);
    let how = at.map_or(String::new(), |n| {
        format!(
            "\nEvery session in this project starts with it. /memory remove {} takes it away.",
            n + 1
        )
    });
    Ok(format!("Remembered: {kept}{how}"))
}

/// The tool to keep a note for later sessions.
fn remember() -> ToolSpec {
    ToolSpec {
        name: "remember".into(),
        description: "Keep a short note for later sessions in this project, such as a preference the user stated or a \
                      command that is hard to find. The user is asked first. Not for the state of this task."
            .into(),
        schema: json!({
            "type": "object",
            "properties": {"note": {"type": "string", "description": "One sentence, 500 characters at most."}},
            "required": ["note"],
            "additionalProperties": false,
        }),
    }
}

impl Run {
    /// Adds what the files say to the system prompt and the tools. `layered` is AGENTS.md as this run sees it.
    pub async fn read_own(&mut self, system: &mut String, layered: Option<&str>) {
        let engine = self.engine.clone();
        let Some(own) = &engine.own else { return };
        let Some(ext) = self.ext.clone() else { return };
        let mut rules = ext.rules.start.clone();
        // The files on disk count, except for this one, which `/init` and the user's prompts often change.
        let path = ext.places.project.join("AGENTS.md");
        let real = std::fs::read_to_string(&path).ok();
        if let Some(text) = layered.filter(|t| real.as_deref() != Some(t)) {
            rules.retain(|r| r.path != path);
            rules.push(Rule {
                path,
                origin: Origin::Project,
                text: cut_middle(text.trim().into(), 32_000),
                title: "AGENTS.md".into(),
            });
        }
        let memory = own.memory.text().unwrap_or_else(|e| {
            engine.error(Some(self.id), format!("Your notes were not read: {e:#}"));
            String::new()
        });
        let skills = ext.skills_note(MAX_SKILLS);
        if !skills.is_empty() {
            self.tools.push(ext.skill_tool());
        }
        let hooks = match &*engine.greeting.lock().await {
            Some(g) if !g.context.is_empty() && self.agent.is_none() => {
                format!("# From a hook at the start of the session\n\n{}", g.context)
            }
            _ => String::new(),
        };
        for part in [render(&rules), memory, skills, hooks] {
            if !part.trim().is_empty() {
                system.push_str("\n\n");
                system.push_str(part.trim());
            }
        }
        if self.agent.is_some() {
            return;
        }
        if !self.plan {
            self.tools.push(remember());
        }
        let agents = ext.agents_note(MAX_AGENTS);
        if !agents.is_empty()
            && let Some(task) = self.tools.iter_mut().find(|t| t.name == "task")
        {
            let more = format!(
                "\n\nBesides explorer and worker there are:\n{}",
                agents.trim_end()
            );
            task.description.push_str(&more);
        }
    }

    /// Reads the files anew and lets hooks see the prompt.
    pub async fn begin_own(&mut self) -> anyhow::Result<()> {
        let engine = self.engine.clone();
        let Some(own) = &engine.own else {
            return Ok(());
        };
        // An agent has what its parent has.
        if self.agent.is_none() {
            self.ext = Some(engine.reload().await.unwrap_or_else(|| own.ext()));
            self.ask_about_hooks().await?;
            self.hear_greeting().await?;
            self.begin_typed().await?;
            self.prompt_hooks().await?;
        }
        Ok(())
    }

    pub async fn skill(&mut self, args: Value) -> anyhow::Result<String> {
        let ext = self.ext.clone().context("There are no skills.")?;
        if args["file"].as_str().unwrap_or("").is_empty() {
            let skill = ext.wanted(&args)?;
            return self.fill(skill, args["args"].as_str().unwrap_or("")).await;
        }
        blocking(move || ext.call_skill(&args)).await
    }

    pub async fn remember(&mut self, args: &Value) -> anyhow::Result<String> {
        let note = args["note"].as_str().unwrap_or("").trim().to_string();
        anyhow::ensure!(!note.is_empty(), "`note` is empty.");
        let question = "Remember this for later sessions in this project?";
        // Each note is a question of its own, as it speaks to every session from now on.
        match self.ask(question.into(), note.clone()).await {
            Some(true) => {}
            Some(false) => bail!("The user does not want this remembered."),
            None => bail!(crate::tools::CANCELLED),
        }
        let own = self
            .engine
            .own
            .as_ref()
            .context("There is no memory here.")?;
        Ok(format!("Remembered: {}", own.memory.add(&note)?))
    }

    /// Instructions that lie nearer to a file the model has just worked on. Each is told once.
    pub fn nearer(&mut self, path: &str) -> String {
        let Some(ext) = &self.ext else {
            return String::new();
        };
        let rules = ext
            .rules
            .nearer(&ext.places, Path::new(path), &mut self.told);
        if rules.is_empty() {
            return String::new();
        }
        format!("\n\n[Instructions that apply here]\n{}", render(&rules))
    }

    /// Asks about hooks that have never been agreed to. Without anyone to answer they are left out.
    pub async fn ask_about_hooks(&mut self) -> anyhow::Result<()> {
        let engine = self.engine.clone();
        let (Some(own), Some(ext)) = (&engine.own, self.ext.clone()) else {
            return Ok(());
        };
        if !engine.opts.interactive || ext.hooks.pending(&ext.places, &own.trust).is_empty() {
            return Ok(());
        }
        // One lane asks for all.
        let _asking = tokio::select! {
            _ = self.cancel.cancelled() => return Ok(()),
            asking = engine.approved.lock() => asking,
        };
        for a in ext.hooks.pending(&ext.places, &own.trust) {
            match self.ask(format!("{}?", a.title), detail(&a)).await {
                Some(yes) => own.trust.record(&a, yes)?,
                None => return Ok(()),
            }
        }
        Ok(())
    }

    /// Runs the hooks for this moment, if there are any, in the open `layer` or in one that is thrown away.
    pub async fn hooks(&mut self, moment: Moment, layer: Option<LayerId>) -> Option<Verdict> {
        let engine = self.engine.clone();
        let (own, ext) = (engine.own.as_ref()?, self.ext.clone()?);
        if !ext.hooks.any(&moment, &ext.places) {
            return None;
        }
        let session = engine.hook_session(self.model.name(), self.plan);
        let extra = match layer {
            Some(_) => None,
            None => engine.open_layer(self.tip).await.ok(),
        };
        let files = layer.or(extra).map(|l| (&*engine.files, l));
        let run = ext.hooks.run(
            &moment,
            &session,
            &ext.places,
            &own.trust,
            files,
            &self.cancel,
        );
        let verdict = run.await;
        if let Some(extra) = extra {
            engine.abandon(extra, Some(self.id)).await;
        }
        for text in &verdict.notices {
            // Said once in a run; a hook on every tool would fill the screen.
            if self.noticed.insert(text.clone()) {
                engine.notice("Hook", text);
            }
        }
        Some(verdict)
    }

    /// Hooks on the prompt this run began with.
    async fn prompt_hooks(&mut self) -> anyhow::Result<()> {
        let Some(text) = self.prompt.take() else {
            return Ok(());
        };
        let Some(verdict) = self.hooks(Moment::Prompt { text }, None).await else {
            return Ok(());
        };
        if let Some(why) = verdict.block.or(verdict.stop) {
            bail!("A hook stopped this prompt: {why}");
        }
        self.add_from_hook(verdict.context)
    }

    fn add_from_hook(&mut self, texts: Vec<String>) -> anyhow::Result<()> {
        if !texts.is_empty() {
            let text = format!("{FROM_HOOK}\n{}", texts.join("\n"));
            self.tip = self.engine.add_message(self.tip, text, self.id)?;
        }
        Ok(())
    }

    /// Hooks at the end of the turn. True when the model has to go on.
    pub async fn finish_hooks(&mut self) -> anyhow::Result<bool> {
        let text = {
            let session = lock(&self.engine.session);
            let step = session.tree.get(self.tip);
            match step.and_then(|s| s.messages.first()) {
                Some(Message::Assistant { text, .. }) => text.clone(),
                _ => String::new(),
            }
        };
        let again = self.again > 0;
        let moment = match &self.agent {
            None => Moment::Finish { text, again },
            Some(agent) => Moment::AgentFinish {
                id: self.id.to_string(),
                kind: agent.kind(),
                text,
                again,
            },
        };
        let Some(verdict) = self.hooks(moment, None).await else {
            return Ok(false);
        };
        let Some(why) = verdict.go_on.filter(|_| verdict.stop.is_none()) else {
            return Ok(false);
        };
        if self.again >= MAX_AGAIN {
            let text = format!(
                "A hook wanted the model to go on for the {}th time: {why}",
                self.again + 1
            );
            self.engine.notice("Hook", text);
            return Ok(false);
        }
        self.again += 1;
        self.add_from_hook(vec![why])?;
        Ok(true)
    }

    /// Hooks after a step that may have changed files, before its layer closes. Adds what they say to the last result.
    pub async fn step_hooks(&mut self, layer: LayerId, title: &str, messages: &mut [Message]) {
        let changes = self.written.iter().map(|p| Change {
            path: PathBuf::from(p),
            kind: ChangeKind::Modified,
            added: 0,
            removed: 0,
            by_shell: false,
        });
        let moment = Moment::AfterStep {
            step: None,
            title: title.into(),
            changes: changes.collect(),
        };
        let Some(verdict) = self.hooks(moment, Some(layer)).await else {
            return;
        };
        self.stop = self.stop.take().or(verdict.stop);
        if let Some(output) = last_result(messages) {
            output.push_str(&from_hook(&verdict.context));
        }
    }
}

/// The text of a skill or command, with whom it wants for the work.
pub fn for_agent(prompt: &Prompt, text: String) -> String {
    match &prompt.agent {
        Some(agent) => format!("Use the agent `{agent}` for this.\n\n{text}"),
        None => text,
    }
}

/// What the user reads below the question.
pub fn detail(a: &Approval) -> String {
    let mut out = format!("{}\nfrom {}", a.what, a.from);
    if !a.files.is_empty() {
        out.push_str(&format!("\nuses {}", a.files.join(", ")));
    }
    for w in &a.warnings {
        out.push_str(&format!("\n{w}"));
    }
    out
}

pub fn from_hook(texts: &[String]) -> String {
    match texts.is_empty() {
        true => String::new(),
        false => format!("\n\n[From a hook]\n{}", texts.join("\n")),
    }
}
