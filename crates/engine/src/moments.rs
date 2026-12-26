//! Hooks at moments that belong to the session and not to one run: when it starts and ends, and when the user is needed.
//! And the lines for the shell in skills and commands, which run before their text goes to the model.

use crate::run::Run;
use crate::text::{cut_middle, one_line, plain};
use crate::tools::{CANCELLED, Cx};
use crate::{Engine, Later, lock};
use anyhow::{Context, ensure};
use rw_core::*;
use rw_ext::{Moment, Prompt, Session, Verdict, allows};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

/// Of what one line for the shell printed.
const MAX_OUTPUT: usize = 10_000;

/// What the hooks at the start of the session said.
#[derive(Default)]
pub struct Greeting {
    /// For the system prompt.
    pub context: String,
    /// One of them wants the first run to end.
    pub stop: Option<String>,
}

/// A skill or command from a file that the user has started. Its text is made when the run has begun, as somebody may
/// have to be asked first.
pub struct Typed {
    pub name: String,
    pub args: String,
}

impl Engine {
    pub fn hook_session(&self, model: String, plan: bool) -> Session {
        let session = self.opts.session_file.parent().and_then(Path::file_name);
        Session {
            id: session.unwrap_or_default().to_string_lossy().into_owned(),
            model,
            plan,
        }
    }

    /// Runs hooks beside all runs, on the files where the last work ended. None when there are none for it.
    async fn moment(&self, moment: Moment, cancel: &CancellationToken) -> Option<Verdict> {
        let own = self.own.as_ref()?;
        let ext = own.ext();
        if !ext.hooks.any(&moment, &ext.places) {
            return None;
        }
        let session = self.hook_session(lock(&self.model).name(), false);
        let at = *lock(&self.last);
        let layer = self.open_layer(at).await.ok();
        let files = layer.map(|l| (&*self.files, l));
        let hooks = &ext.hooks;
        let run = hooks.run(&moment, &session, &ext.places, &own.trust, files, cancel);
        let verdict = run.await;
        if let Some(layer) = layer {
            self.abandon(layer, None).await;
        }
        for text in &verdict.notices {
            self.notice("Hook", text);
        }
        Some(verdict)
    }

    /// The hooks for the start of the session, once. When it is opened they only run if nobody has to be asked first, and
    /// else with the first prompt, which `asked` stands for.
    pub async fn greet(&self, asked: bool) {
        let mut greeting = self.greeting.lock().await;
        let Some(own) = self.own.as_ref().filter(|_| greeting.is_none()) else {
            return;
        };
        let source = if self.resumed { "resume" } else { "startup" };
        let moment = Moment::Start { source };
        let ext = own.ext();
        if !asked && ext.hooks.waits(&moment, &ext.places, &own.trust) {
            return;
        }
        let verdict = self.moment(moment, &self.stop).await.unwrap_or_default();
        *greeting = Some(Greeting {
            context: verdict.context.join("\n"),
            stop: verdict.stop,
        });
    }

    /// The hooks for its end, if those for its start had their turn.
    pub async fn say_goodbye(&self, by_user: bool) {
        // One that is still at it ends now, as everything does.
        let greeting = tokio::time::timeout(Duration::from_secs(2), self.greeting.lock());
        let began = greeting.await.is_ok_and(|g| g.is_some());
        if began {
            let reason = if by_user {
                "prompt_input_exit"
            } else {
                "other"
            };
            // They have a time limit of their own, and the session itself is over by now.
            let cancel = CancellationToken::new();
            self.moment(Moment::End { reason }, &cancel).await;
        }
    }

    fn listens(&self, kind: &'static str) -> bool {
        let moment = Moment::Notify {
            kind,
            text: String::new(),
        };
        let ext = self.own.as_ref().map(|o| o.ext());
        ext.is_some_and(|e| e.hooks.any(&moment, &e.places))
    }

    /// A question was put to the user. Hooks hear of it when it stands for a while.
    pub fn asked(&self, event: &Event) {
        if let Event::Ask { id, question, .. } | Event::Question { id, question, .. } = event
            && self.listens("permission_prompt")
        {
            let (id, text) = (*id, question.clone());
            let _ = self.later.send(Later::Asked { id, text });
        }
    }

    pub fn tell_question(self: &Arc<Self>, id: u32, text: String) {
        let engine = self.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = engine.stop.cancelled() => return,
                _ = tokio::time::sleep(engine.opts.notify_after) => {}
            }
            let open =
                lock(&engine.asks).contains_key(&id) || lock(&engine.questions).contains_key(&id);
            if open {
                let kind = "permission_prompt";
                engine
                    .moment(Moment::Notify { kind, text }, &engine.stop)
                    .await;
            }
        });
    }

    /// When hooks should hear that nothing goes on any more. None when none wants to.
    pub fn idle_from_now(&self) -> Option<Instant> {
        let free = lock(&self.open).is_empty() && lock(&self.looping).is_none();
        let free = free && self.listens("idle_prompt");
        free.then(|| Instant::now() + self.opts.idle_after)
    }

    pub fn tell_idle(self: &Arc<Self>) {
        let engine = self.clone();
        tokio::spawn(async move {
            let text = "The agent is done and waits for you".into();
            let kind = "idle_prompt";
            engine
                .moment(Moment::Notify { kind, text }, &engine.stop)
                .await;
        });
    }
}

impl Run {
    /// What the hooks at the start of the session said, in the first run that comes here.
    pub async fn hear_greeting(&mut self) -> anyhow::Result<()> {
        let engine = self.engine.clone();
        let mut greeting = tokio::select! {
            _ = self.cancel.cancelled() => return Ok(()),
            greeting = async {
                engine.greet(true).await;
                engine.greeting.lock().await
            } => greeting,
        };
        let stop = greeting.as_mut().and_then(|g| g.stop.take());
        if let Some(why) = stop {
            anyhow::bail!("A hook ended the run: {why}");
        }
        Ok(())
    }

    /// Hooks before older steps are summarised. False when that must not be. What they want in the summary is kept for it.
    pub async fn may_summarise(&mut self, wish: Option<String>) -> anyhow::Result<bool> {
        let auto = wish.is_none();
        let wish = wish.filter(|w| !w.trim().is_empty());
        let Some(verdict) = self.hooks(Moment::Compact { auto, wish }, None).await else {
            return Ok(true);
        };
        if let Some(why) = verdict.block {
            ensure!(auto, "A hook stopped the summary: {why}");
            self.engine.notice(
                "Hook",
                format!("Older steps are not summarised, as a hook does not want it: {why}"),
            );
            return Ok(false);
        }
        self.cover = verdict.context.join("\n");
        Ok(true)
    }

    /// Puts the skill or command that the user has started into the conversation.
    pub async fn begin_typed(&mut self) -> anyhow::Result<()> {
        let Some(typed) = self.typed.take() else {
            return Ok(());
        };
        let Typed { name, args } = typed;
        let ext = self.ext.clone().context("There are no commands here.")?;
        let prompt = ext.prompt(&name);
        let prompt = prompt.with_context(|| format!("There is no /{name} any more."))?;
        let text = self.fill(prompt, &args).await;
        if self.cancel.is_cancelled() {
            return Ok(());
        }
        let text = crate::own::for_agent(prompt, text?);
        let engine = self.engine.clone();
        let files = engine.attach(self.tip, &text, &args).await;
        let title = one_line(&format!("/{name} {args}"), 60);
        self.tip = engine.add_titled(self.tip, title, text.clone(), files, self.id)?;
        self.from = self.tip;
        self.prompt = Some(text);
        Ok(())
    }

    /// The text of a skill or command, with the output of its lines for the shell in it, if the user agrees to that. Else
    /// it asks the model to run them, which can do so by itself.
    pub async fn fill(&mut self, prompt: &Prompt, args: &str) -> anyhow::Result<String> {
        if !self.agree_to(prompt).await? {
            return prompt.expand(args);
        }
        self.granted.extend(prompt.tools.iter().cloned());
        let lines = prompt.lines(args)?;
        if lines.is_empty() {
            return prompt.expand(args);
        }
        let engine = self.engine.clone();
        // One that is thrown away, so that a text that is only read changes nothing.
        let layer = engine.open_layer(self.tip).await?;
        let outputs = self.run_lines(layer, lines).await;
        engine.abandon(layer, Some(self.id)).await;
        self.state(RunState::Thinking, "");
        prompt.expand_with(args, outputs?)
    }

    async fn run_lines(&self, layer: LayerId, lines: Vec<String>) -> anyhow::Result<Vec<String>> {
        let limits = &self.engine.opts.limits;
        let cx = Cx {
            files: &*self.engine.files,
            limits,
            layer,
            cancel: &self.cancel,
        };
        let mut out = vec![];
        for line in lines {
            self.state(
                RunState::Working,
                format!("Running {}", one_line(&line, 80)),
            );
            let result = cx.exec(line, limits.command_secs, false, |_| {}).await;
            ensure!(!self.cancel.is_cancelled(), CANCELLED);
            out.push(match result {
                Ok(r) => {
                    let text = cut_middle(plain(&r.output).trim().into(), MAX_OUTPUT);
                    let end = match r.code {
                        Some(0) => String::new(),
                        _ if r.timed_out => {
                            format!("[stopped after {} seconds]", limits.command_secs)
                        }
                        Some(code) => format!("[exit code {code}]"),
                        None => "[killed]".into(),
                    };
                    format!("{text}\n{end}").trim().into()
                }
                Err(e) => format!("[this could not run: {e:#}]"),
            });
        }
        Ok(out)
    }

    /// Whether the user lets this file run its lines and use its tools without a question. Asked once, until it wants
    /// something else.
    async fn agree_to(&mut self, prompt: &Prompt) -> anyhow::Result<bool> {
        let engine = self.engine.clone();
        let (Some(own), Some(ext)) = (&engine.own, self.ext.clone()) else {
            return Ok(false);
        };
        let Some(a) = prompt.approval(&ext.places)? else {
            return Ok(true);
        };
        if let Some(yes) = own.trust.answer(&a.fingerprint) {
            return Ok(yes);
        }
        if !engine.opts.interactive {
            let text = format!(
                "/{} was used without what it wants, as nobody has agreed to it: {}",
                prompt.name,
                one_line(&a.what, 200)
            );
            if self.noticed.insert(text.clone()) {
                engine.notice("Not run", text);
            }
            return Ok(false);
        }
        // One lane asks for all.
        let _asking = tokio::select! {
            _ = self.cancel.cancelled() => anyhow::bail!(CANCELLED),
            asking = engine.approved.lock() => asking,
        };
        if let Some(yes) = own.trust.answer(&a.fingerprint) {
            return Ok(yes);
        }
        let yes = self
            .ask(format!("{}?", a.title), crate::own::detail(&a))
            .await;
        let yes = yes.context(CANCELLED)?;
        own.trust.record(&a, yes)?;
        Ok(yes)
    }

    /// Whether a skill of this turn may use this tool without a question.
    pub fn is_granted(&self, tool: &str, host: Option<&str>) -> bool {
        self.granted.iter().any(|rule| allows(rule, tool, host))
    }
}
