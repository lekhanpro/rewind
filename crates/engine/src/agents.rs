//! The `task` tool: runs started by another run to do a part of its work. An explorer looks around in the open layer
//! of its parent. A worker has layers of its own, on top of the last step of its parent, and what it changed is
//! merged into the open layer of the parent at the end.

use crate::guests::Seat;
use crate::run::{Lane, Run};
use crate::text::{cut_middle, one_line};
use crate::tools::search::quote_path;
use crate::tools::{self, Cx, Task, Tool};
use crate::{Engine, lock};
use anyhow::{Context, bail, ensure};
use futures::FutureExt;
use futures::future::BoxFuture;
use rw_core::*;
use rw_ext::{Agent, Origin};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tokio::task::JoinSet;

/// In one reply. How many work at the same time is a setting.
const MAX_CALLS: usize = 32;
const MAX_REPORT: usize = 24_000;
const MAX_CONFLICT: usize = 6_000;

/// What leads are called, unless the program has other names for them.
pub const COMPANY: [&str; 6] = ["Mochi", "Biscuit", "Pip", "Tako", "Axo", "Boo"];

/// The name of a lead, which is free again when it is done.
struct Name(Arc<Engine>, String);

impl Drop for Name {
    fn drop(&mut self) {
        lock(&self.0.leads).retain(|n| *n != self.1);
    }
}

impl Engine {
    fn name_lead(self: &Arc<Self>) -> anyhow::Result<Name> {
        let mut busy = lock(&self.leads);
        let free = self.opts.company.iter().find(|n| !busy.contains(n));
        let name = free.with_context(|| {
            let n = busy.len();
            format!("There are {n} leads at work, and there cannot be more. Give this to one of them or to a worker.")
        })?;
        busy.push(name.clone());
        Ok(Name(self.clone(), name.clone()))
    }
}

/// What makes a run an agent of another run.
pub struct Brief {
    /// The last step of the parent. The agent knows only what comes after it.
    pub base: StepId,
    /// The open layer of the parent, for one that only looks around.
    pub shared: Option<LayerId>,
    /// It only looks around, in the files of `shared` or of its own steps.
    pub looks: bool,
    /// It may start explorers and workers.
    pub leads: bool,
    /// Tells the workflow it belongs to how it is doing.
    pub say: Option<rw_flow::Say>,
    /// Added to its system prompt.
    pub about: String,
    /// The file that describes it, which may take tools away.
    pub own: Option<Agent>,
}

impl Brief {
    /// The name of its kind.
    pub fn kind(&self) -> String {
        match &self.own {
            Some(own) => own.name.clone(),
            None if self.looks => "explorer".into(),
            None if self.leads => "lead".into(),
            None => "worker".into(),
        }
    }

    pub fn limit(&self, tools: &mut Vec<ToolSpec>) {
        // Leads have helpers and helpers have none, so that it cannot go on for ever.
        tools.retain(|t| {
            (t.name != "task" || self.leads)
                && t.name != rw_flow::TOOL
                && (!self.looks || tools::only_looks(&t.name) || t.name == "skill")
                && self.own.as_ref().is_none_or(|a| a.allows(&t.name))
        });
    }
}

pub const EXPLORER: &str = "

# Your part

Another agent asked you to find something out. You only have tools to look around, whatever is said above about editing \
and running. Nobody can answer questions. Your last reply is all it gets, so make it a complete report: the answer first, \
then what it rests on, with exact paths, line numbers and names.";

pub const WORKER: &str = "

# Your part

Another agent asked you to do a part of its work. You have a copy of the project of your own, and what you change in it \
is merged into the other one's when you are done. Keep to the files your part needs, since others may be working at the \
same time. Nobody can answer questions. Your last reply is all the other agent gets: what you did, how you checked it, \
and what it still has to know.";

fn lead(name: &str) -> String {
    format!(
        "

# Your part

You are {name}, and you lead one part of a larger piece of work. Other leads work on other parts at the same time. You \
have a copy of the project of your own, and what changes in it is merged with theirs when you are done. Keep to the files \
that your part owns.

Divide your part into pieces and start a `worker` for each with `task`, several in one reply, where the pieces touch \
different files. Use an `explorer` to find something out. Four helpers at a time are plenty, and what is quickly done you \
do yourself. Helpers know nothing of this conversation, so tell each its files, its goal and what counts as done. You \
answer for the result: read what they changed, make it fit together and run the tests. Nobody can answer questions. Your \
last reply is all the others get: what was done, how you checked it, and what they still have to know."
    )
}

/// What an agent of this kind is.
pub struct Part {
    pub leads: bool,
    /// It changes files.
    pub worker: bool,
    pub about: String,
    pub own: Option<Agent>,
    pub guest: Option<Seat>,
}

impl Engine {
    /// `plan` allows only those that leave everything as it is.
    pub fn part(&self, kind: &str, plan: bool) -> anyhow::Result<Part> {
        let part = |worker, about: &str| Part {
            leads: false,
            worker,
            about: about.into(),
            own: None,
            guest: None,
        };
        Ok(match kind {
            "explorer" | "explore" | "Explore" => part(false, EXPLORER),
            "worker" | "general-purpose" => part(true, WORKER),
            // What it is told has its name in it.
            "lead" => Part {
                leads: true,
                ..part(true, "")
            },
            other => match self.own_agent(other) {
                Ok(agent) => {
                    let changes = ["write", "edit", "bash"].iter().any(|t| agent.allows(t));
                    let worker = changes && !agent.plan && !plan;
                    Part {
                        leads: false,
                        worker,
                        about: self.own_brief(&agent, worker)?,
                        own: Some(agent),
                        guest: None,
                    }
                }
                Err(e) => match self.guest_named(other) {
                    Some(seat) => Part {
                        guest: Some(seat?),
                        ..part(true, WORKER)
                    },
                    None => return Err(e),
                },
            },
        })
    }
}

impl Engine {
    /// The user's choice for helpers, if it can be had. Otherwise the model of the session does their work, and the user is
    /// told so once.
    fn helper_model(&self) -> Option<String> {
        let models = self.opts.models.as_ref()?;
        let name = models.helper()?;
        match models.connect(Some(&name), None) {
            Ok(_) => Some(name),
            Err(e) => {
                let why = format!(
                    "{name} cannot work for helpers, so {} does: {e:#}",
                    lock(&self.model).model.name()
                );
                if lock(&self.noted).insert(why.clone()) {
                    self.notice("Helpers", why);
                }
                None
            }
        }
    }
}

/// One agent about to start, or why it cannot.
struct Begun {
    worker: bool,
    /// Of a lead.
    name: Option<String>,
    work: BoxFuture<'static, Lane>,
}

type Started = anyhow::Result<Begun>;

impl Run {
    /// Runs all these `task` calls at the same time and merges the results in order.
    pub async fn tasks(
        &mut self,
        layer: LayerId,
        calls: &[ToolCall],
        truncated: bool,
        touched: &mut bool,
    ) -> Vec<(bool, String)> {
        let engine = self.engine.clone();
        let mut started: Vec<Started> = vec![];
        for (n, call) in calls.iter().enumerate() {
            engine.emit(Event::ToolStarted {
                run: self.id,
                call: call.clone(),
            });
            started.push(if n >= MAX_CALLS {
                Err(anyhow::anyhow!(
                    "One reply can start {MAX_CALLS} agents at most. Start this one in a later reply."
                ))
            } else {
                // In a layer of its own, since a worker cannot start once this one has changes.
                match self.before(call, None).await {
                    Ok((call, ..)) => self.start_agent(layer, &call, truncated, *touched),
                    Err(e) => Err(e),
                }
            });
        }
        // Ends them all if this run is dropped.
        let mut working = JoinSet::new();
        let mut kinds = vec![];
        for (n, s) in started.into_iter().enumerate() {
            kinds.push(s.map(|Begun { worker, name, work }| {
                working.spawn(async move { (n, work.await) });
                (worker, name)
            }));
        }
        let mut lanes: HashMap<usize, Lane> = HashMap::new();
        while let Some(done) = working.join_next().await {
            lanes.extend(done.ok());
        }
        let mut out = vec![];
        for (n, (call, kind)) in calls.iter().zip(kinds).enumerate() {
            let result = match (kind, lanes.remove(&n)) {
                (Err(e), _) => Err(e),
                (Ok((worker, name)), Some(lane)) => {
                    let said = self.finish_agent(layer, lane, worker, touched).await;
                    match name {
                        Some(name) => said.map(|text| format!("{name} reports:\n\n{text}")),
                        None => said,
                    }
                }
                (Ok(_), None) => Err(anyhow::anyhow!("internal error: the agent is gone")),
            };
            // A guest sees the files as they are, and may repeat what it was given.
            let engine = self.engine.clone();
            let result = result
                .map(|text| engine.unspoken(text))
                .map_err(|e| anyhow::anyhow!(engine.unspoken(format!("{e:#}"))));
            out.push(self.settle(call, result));
        }
        out
    }

    fn start_agent(
        &mut self,
        layer: LayerId,
        call: &ToolCall,
        truncated: bool,
        touched: bool,
    ) -> Started {
        // The same answer as for any other tool it does not have.
        self.source("task")?;
        let engine = self.engine.clone();
        let Tool::Task(Task {
            title,
            prompt,
            agent,
        }) = tools::parse(call, truncated, &engine.opts.project)?
        else {
            bail!("internal error: not a task")
        };
        let agent = agent.as_deref().map(str::trim).filter(|a| !a.is_empty());
        let Part {
            leads,
            worker,
            mut about,
            own,
            guest,
        } = engine.part(agent.unwrap_or("explorer"), self.plan)?;
        ensure!(
            !(worker && self.plan),
            "In plan mode only agents that look around can be used."
        );
        ensure!(
            !leads || self.agent.is_none(),
            "Only the one who directs the team can start leads. Use workers and explorers."
        );
        // Its layers stand on finished steps.
        ensure!(
            !(worker && touched),
            "Not started: this reply already changed files, which a worker could not see. Start it in a reply of its own."
        );
        let name = leads.then(|| engine.name_lead()).transpose()?;
        let id = engine.next_run.fetch_add(1, Ordering::Relaxed);
        // A slash at the start would be taken for a command.
        let prompt = prompt.trim();
        let prompt = match prompt.starts_with('/') {
            true => format!("Your task: {prompt}"),
            false => prompt.to_string(),
        };
        let from = engine.add_message(self.tip, prompt, id)?;
        lock(&engine.given).insert(from);
        engine.emit(Event::Delegated {
            parent: self.id,
            child: id,
            title: one_line(&title, 80),
        });
        if let Some(Name(_, name)) = &name {
            about = lead(name);
            engine.emit(Event::Lead {
                run: id,
                name: name.clone(),
            });
        }
        let mut run = engine.launch(id, from, None, 0, &self.cancel);
        run.ext = self.ext.clone();
        run.told = self.told.clone();
        let mut other = guest.is_some();
        run.guest = guest;
        if let Some(own) = &own {
            run.max_turns = run.max_turns.min(own.max_turns.unwrap_or(u32::MAX));
        }
        if let Some(models) = engine.opts.models.as_ref().filter(|_| !other) {
            // A project could name one that costs more. Short names such as `opus` are those of other programs.
            let mine = own.as_ref().filter(|a| a.origin == Origin::User);
            let wish = mine.and_then(|a| a.model.as_deref());
            let wish = wish.filter(|m| m.contains(['/', '-']));
            let effort = mine.and_then(|a| a.effort.as_deref());
            let helper = match wish {
                // A lead decides as much as the one who directs it, so it has the same model.
                None if leads => None,
                None => engine.helper_model(),
                Some(_) => None,
            };
            if wish.is_some() || effort.is_some() || helper.is_some() {
                let now = lock(&engine.model).asked.clone();
                let name = wish.or(helper.as_deref()).or(now.as_deref());
                let model = models.connect(name, effort);
                run.context_tokens = models.context_tokens(name).unwrap_or(run.context_tokens);
                run.sees = models.sees(name);
                let who = own.as_ref().map_or("helper", |a| &a.name);
                let model = model.with_context(|| format!("the agent {who} cannot start"))?;
                run.set_model(model);
                run.wish = (name.map(String::from), effort.map(String::from));
                other = true;
            }
        }
        if other {
            run.tell_who();
        }
        run.agent = Some(Brief {
            base: self.tip,
            shared: (!worker).then_some(layer),
            looks: !worker,
            leads,
            say: None,
            about,
            own,
        });
        let called = name.as_ref().map(|n| n.1.clone());
        let work = async move {
            let engine = run.engine.clone();
            if let Some(_name) = name {
                // It mostly waits for its helpers. With a place of its own it could keep one from them for ever.
                return run.finish(None).await;
            }
            let free = engine.helpers.try_acquire();
            let _place = match free {
                Ok(place) => Some(place),
                Err(_) => {
                    run.state(RunState::Thinking, "Waits until another agent is done");
                    tokio::select! {
                        biased;
                        _ = run.cancel.cancelled() => None,
                        place = engine.helpers.acquire() => place.ok(),
                    }
                }
            };
            run.finish(None).await
        };
        Ok(Begun {
            worker,
            name: called,
            work: work.boxed(),
        })
    }

    async fn finish_agent(
        &mut self,
        layer: LayerId,
        lane: Lane,
        worker: bool,
        touched: &mut bool,
    ) -> anyhow::Result<String> {
        let report = {
            let session = lock(&self.engine.session);
            let said = session.tree.get(lane.tip).and_then(|s| s.messages.first());
            match said {
                Some(Message::Assistant { text, .. }) => text.trim().to_string(),
                _ => String::new(),
            }
        };
        let report = cut_middle(report, MAX_REPORT);
        let done = matches!(lane.state, RunState::Done { .. });
        if !done {
            let why = match lane.state {
                RunState::Cancelled => "The user stopped the agent".to_string(),
                _ => format!("The agent failed: {}", lane.note),
            };
            let kept = if worker {
                " None of its changes were taken over."
            } else {
                ""
            };
            bail!(
                "{}.{kept}\nThe last it said: {report}",
                why.trim_end_matches('.')
            );
        }
        if !worker {
            return Ok(report);
        }
        let merged = self.merge(layer, lane.tip, touched).await?;
        Ok(format!("{report}\n\n[{merged}]"))
    }

    /// Copies what a worker changed into the open layer `into`. A file that is no longer as the worker found it is left
    /// alone. Says what happened to each file.
    async fn merge(
        &mut self,
        into: LayerId,
        tip: StepId,
        touched: &mut bool,
    ) -> anyhow::Result<String> {
        let engine = self.engine.clone();
        let (theirs, paths) = {
            let session = lock(&engine.session);
            let tree = &session.tree;
            let steps = tree.path(tip).into_iter().filter(|id| *id > self.tip);
            let steps: Vec<_> = steps.filter_map(|id| tree.get(id)).collect();
            let paths = steps.iter().flat_map(|s| &s.changes);
            let paths: BTreeSet<PathBuf> = paths.map(|c| c.path.clone()).collect();
            (steps.iter().rev().find_map(|s| s.layer), paths)
        };
        let (Some(theirs), false) = (theirs, paths.is_empty()) else {
            return Ok("It changed no files.".into());
        };
        let chain = lock(&engine.session).tree.layers(tip);
        self.merge_layer(into, theirs, &paths, (self.tip, chain), "agent", touched)
            .await
    }

    /// The same for `paths` in the committed layer `theirs`, at the end of `chain`. The work on it began with the files of
    /// `from`.
    pub async fn merge_layer(
        &mut self,
        into: LayerId,
        theirs: LayerId,
        paths: &BTreeSet<PathBuf>,
        (from, chain): (StepId, Vec<LayerId>),
        whose: &'static str,
        touched: &mut bool,
    ) -> anyhow::Result<String> {
        let engine = self.engine.clone();
        let before = engine.open_layer(from).await?;
        let mut merge = Merge {
            engine: &engine,
            cancel: self.cancel.clone(),
            into,
            theirs,
            whose,
            before,
            taken: vec![],
            gone: vec![],
            conflicts: vec![],
        };
        // From here on the layer may have changed, even when this fails halfway.
        *touched = true;
        let result = merge.all(paths, chain).await;
        let Merge {
            taken,
            gone,
            conflicts,
            ..
        } = merge;
        engine.abandon(before, Some(self.id)).await;
        result.context("The changes could not be merged completely")?;
        self.written.extend(taken.iter().cloned());
        let mut out = String::new();
        let mut line = |what: &str, paths: &[String]| {
            if !paths.is_empty() {
                out.push_str(&format!("{what}: {}. ", paths.join(", ")));
            }
        };
        line("Its changes to these files are now in yours", &taken);
        line("Deleted, as it did", &gone);
        if !conflicts.is_empty() {
            out.push_str(&format!(
                "CONFLICTS, where your version was kept and you have to bring the two together:\n{}",
                conflicts.join("\n")
            ));
        }
        if out.is_empty() {
            out = "Its changes were the same as what you have".into();
        }
        Ok(out.trim_end().into())
    }
}

struct Merge<'a> {
    engine: &'a Engine,
    cancel: CancellationToken,
    into: LayerId,
    theirs: LayerId,
    /// "agent" or "program".
    whose: &'static str,
    /// The files as the worker found them.
    before: LayerId,
    taken: Vec<String>,
    gone: Vec<String>,
    conflicts: Vec<String>,
}

impl Merge<'_> {
    async fn all(&mut self, paths: &BTreeSet<PathBuf>, chain: Vec<LayerId>) -> anyhow::Result<()> {
        let paths: Vec<&str> = paths.iter().filter_map(|p| p.to_str()).collect();
        let kinds = self.engine.kinds(&paths, chain, &self.cancel).await?;
        let mut run = vec![];
        for (path, kind) in paths.iter().zip(kinds) {
            if kind == Kind::Link {
                self.conflicts.push(format!(
                    "- {path}: the {} made it a link, which is not carried over",
                    self.whose
                ));
                continue;
            }
            match self.one(path, kind == Kind::Program, &mut run).await {
                Ok(()) => {}
                Err(e) => self.conflicts.push(format!("- {path}: {e:#}")),
            }
        }
        if !run.is_empty() {
            let result = self.exec(self.into, run.join(" && ")).await?;
            ensure!(result.code == Some(0), "{}", result.output.trim());
        }
        Ok(())
    }

    async fn one(
        &mut self,
        path: &str,
        program: bool,
        run: &mut Vec<String>,
    ) -> anyhow::Result<()> {
        let files = &self.engine.files;
        let theirs = files.read(self.theirs, path).await?;
        let before = files.read(self.before, path).await?;
        let ours = files.read(self.into, path).await?;
        let quoted = quote_path(path);
        if ours != before && ours != theirs {
            self.conflicts.push(match theirs.map(String::from_utf8) {
                None => format!(
                    "- {path}: the {} deleted it, and yours has changed",
                    self.whose
                ),
                Some(Err(_)) => format!("- {path}: both changed, and it is not text"),
                Some(Ok(text)) => format!(
                    "- {path}: both changed. The {}'s version:\n{}",
                    self.whose,
                    cut_middle(text, MAX_CONFLICT)
                ),
            });
            return Ok(());
        }
        match theirs {
            None if ours.is_some() => {
                run.push(format!("rm -f -- {quoted}"));
                self.gone.push(path.into());
            }
            None => {}
            Some(data) => {
                if ours.as_ref() != Some(&data) {
                    files.write(self.into, path, &data).await?;
                    self.taken.push(path.into());
                }
                if program {
                    run.push(format!("{{ [ -x {quoted} ] || chmod +x -- {quoted}; }}"));
                }
            }
        }
        Ok(())
    }

    async fn exec(&self, layer: LayerId, command: String) -> anyhow::Result<ExecResult> {
        self.engine.exec_in(layer, command, &self.cancel).await
    }
}

impl Engine {
    /// Links and programs, which the contents do not tell.
    pub async fn kinds(
        &self,
        paths: &[&str],
        chain: Vec<LayerId>,
        cancel: &CancellationToken,
    ) -> anyhow::Result<Vec<Kind>> {
        let looks = paths.iter().map(|p| {
            let p = quote_path(p);
            format!("if [ -L {p} ]; then echo L; elif [ -f {p} ] && [ -x {p} ]; then echo X; else echo F; fi")
        });
        let look = looks.collect::<Vec<_>>().join("\n");
        let layer = self.open_on(chain).await?;
        let result = self.exec_in(layer, look, cancel).await;
        self.abandon(layer, None).await;
        let result = result?;
        let kinds = result.output.lines().map(|l| match l {
            "L" => Kind::Link,
            "X" => Kind::Program,
            _ => Kind::File,
        });
        let kinds: Vec<_> = kinds.collect();
        ensure!(
            kinds.len() == paths.len(),
            "cannot look at its files: {}",
            result.output.trim()
        );
        Ok(kinds)
    }

    /// A small command of our own.
    pub async fn exec_in(
        &self,
        layer: LayerId,
        command: String,
        cancel: &CancellationToken,
    ) -> anyhow::Result<ExecResult> {
        let cx = Cx {
            files: &*self.files,
            limits: &self.opts.limits,
            layer,
            hosts: &[],
            cancel,
        };
        cx.exec(command, 60, false, |_| {}).await
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    File,
    Program,
    Link,
}
