//! Other agents at work here: Claude Code, Codex and others, through `rw_guests`. A guest takes the place of the model in
//! a run, so it can be the main agent, a lane of a race, a helper or an agent of a workflow, and what it changes is in
//! the steps like everything else.

use crate::context;
use crate::run::{End, Run};
use crate::session::NewStep;
use crate::text::one_line;
use crate::{Engine, Sees, lock, title};
use anyhow::{Context, bail, ensure};
use rw_core::*;
use rw_guests::{
    Around, Consents, Den, Found, Guest, News, Patience, Program, Stop, Trouble, Trust,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

/// How a guest is named where a model could stand.
pub const PREFIX: &str = "guest:";
/// How long a guest that is done waits for the next prompt, which it then answers at once.
const STAYS: Duration = Duration::from_secs(600);

/// What guests need from the program around the engine.
#[derive(Clone)]
pub struct Guests {
    /// Where they live.
    pub den: Arc<dyn Den>,
    /// The user's home and variables.
    pub around: Around,
    /// Programs besides those that `rw_guests` knows.
    pub more: Vec<Program>,
    /// The file that keeps what the user agreed to.
    pub consents: PathBuf,
    /// A folder of ours for pipes, outside the project.
    pub corner: PathBuf,
    pub patience: Patience,
    pub trust: Trust,
}

impl std::fmt::Debug for Guests {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Guests")
    }
}

impl Guests {
    fn programs(&self) -> Vec<Program> {
        let known = rw_guests::known().into_iter();
        known.chain(self.more.iter().cloned()).collect()
    }
}

/// Which guest, and with which of its models.
#[derive(Clone, Debug, PartialEq)]
pub struct Seat {
    pub program: Program,
    pub model: Option<String>,
    pub effort: Option<String>,
}

impl Seat {
    /// From `claude` or `claude/opus`, with or without `guest:`.
    pub fn of(name: &str, guests: Option<&Guests>) -> anyhow::Result<Seat> {
        let guests = guests.context("Other agents cannot work here.")?;
        let name = name.strip_prefix(PREFIX).unwrap_or(name).trim();
        let (id, model) = name.split_once('/').unwrap_or((name, ""));
        let all = guests.programs();
        let names: Vec<_> = all.iter().map(|p| p.id.clone()).collect();
        let program = all.into_iter().find(|p| p.id == id);
        let program = program.with_context(|| {
            format!("There is no guest `{id}`. There are: {}.", names.join(", "))
        })?;
        Ok(Seat {
            program,
            model: Some(model.trim().to_string()).filter(|m| !m.is_empty()),
            effort: None,
        })
    }

    /// As the user asked for it.
    pub fn asked(&self) -> String {
        let id = &self.program.id;
        match &self.model {
            Some(model) => format!("{PREFIX}{id}/{model}"),
            None => format!("{PREFIX}{id}"),
        }
    }

    pub fn shown(&self) -> String {
        match &self.model {
            Some(model) => format!("{} ({model})", self.program.name),
            None => self.program.name.clone(),
        }
    }
}

/// Who does the work of a run.
pub enum Worker {
    Guest(Box<Seat>),
    Model {
        model: Arc<dyn Provider>,
        context_tokens: Option<usize>,
        sees: Sees,
        /// Its name and effort, as in `SetModel`.
        wish: (Option<String>, Option<String>),
    },
}

/// Guests that are done and stay for a while.
#[derive(Default)]
pub struct Desk {
    idle: Mutex<Vec<Idle>>,
    count: AtomicU64,
}

struct Idle {
    seat: Seat,
    guest: Guest,
    number: u64,
}

impl Desk {
    fn take(&self, seat: &Seat) -> Option<Guest> {
        let mut idle = lock(&self.idle);
        let at = idle.iter().position(|i| i.seat == *seat)?;
        Some(idle.remove(at).guest)
    }

    pub async fn close(&self) {
        let all = std::mem::take(&mut *lock(&self.idle));
        for mut i in all {
            i.guest.rest().await;
        }
    }
}

impl Engine {
    /// Some when `model` names a guest, or when only the effort of one changes.
    pub fn set_guest(
        &self,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Option<anyhow::Result<Event>> {
        let guests = self.opts.guests.as_ref();
        let mut now = lock(&self.model);
        let mut seat = match model {
            Some(name) => {
                let name = name.trim().strip_prefix(PREFIX)?;
                let seat = Seat::of(name, guests).and_then(|seat| {
                    let set = guests.context("Other agents cannot work here.")?;
                    let found = rw_guests::find(seat.program.clone(), &set.around);
                    ensure!(found.is_some(), "{} is not installed.", seat.program.name);
                    Ok(seat)
                });
                match seat {
                    Ok(seat) => seat,
                    Err(e) => return Some(Err(e)),
                }
            }
            None => now.guest.clone()?,
        };
        if let Some(effort) = effort.map(str::trim) {
            seat.effort =
                Some(effort.to_string()).filter(|e| !["", "default", "auto"].contains(&e.as_str()));
        }
        let event = Event::ModelChanged {
            model: seat.shown(),
            effort: seat.effort.clone(),
        };
        now.guest = Some(seat);
        Some(Ok(event))
    }

    /// The guest a helper is asked for by name. None when there is none of that name.
    pub fn guest_named(&self, name: &str) -> Option<anyhow::Result<Seat>> {
        let guests = self.opts.guests.as_ref()?;
        let id = name.strip_prefix(PREFIX).unwrap_or(name);
        let id = id.split('/').next().unwrap_or(id);
        let known = guests.programs().iter().any(|p| p.id == id);
        (known || name.starts_with(PREFIX)).then(|| Seat::of(name, Some(guests)))
    }

    /// Who is meant by the name of a model or guest. None for the one of the session.
    pub fn worker(
        &self,
        name: Option<&str>,
        effort: Option<&str>,
    ) -> anyhow::Result<Option<Worker>> {
        let name = name.map(str::trim).filter(|n| !n.is_empty());
        let effort = effort.map(str::trim).filter(|e| !e.is_empty());
        if name.is_none() && effort.is_none() {
            return Ok(None);
        }
        if let Some(name) = name.filter(|n| n.starts_with(PREFIX)) {
            let mut seat = Seat::of(name, self.opts.guests.as_ref())?;
            seat.effort = effort.map(String::from);
            return Ok(Some(Worker::Guest(Box::new(seat))));
        }
        let (asked, guest) = {
            let now = lock(&self.model);
            (now.asked.clone(), now.guest.clone())
        };
        if let (None, Some(mut seat)) = (name, guest) {
            seat.effort = effort.map(String::from);
            return Ok(Some(Worker::Guest(Box::new(seat))));
        }
        let models = self.opts.models.as_ref();
        let models = models.context("Other models cannot be used here.")?;
        let name = name.or(asked.as_deref());
        Ok(Some(Worker::Model {
            model: models.connect(name, effort)?,
            context_tokens: models.context_tokens(name),
            sees: models.sees(name),
            wish: (name.map(String::from), effort.map(String::from)),
        }))
    }

    pub async fn find_guest(&self, seat: &Seat) -> anyhow::Result<Found> {
        let set = self.opts.guests.clone();
        let set = set.context("Other agents cannot work here.")?;
        let program = seat.program.clone();
        let name = program.name.clone();
        let found = tokio::task::spawn_blocking(move || rw_guests::find(program, &set.around));
        found
            .await?
            .with_context(|| format!("{name} is not installed on this computer."))
    }

    /// The installed ones.
    async fn list_guests(&self) -> Vec<GuestInfo> {
        let Some(set) = self.opts.guests.clone() else {
            return vec![];
        };
        let look = move || {
            let consents = Consents::at(&set.consents);
            let all = rw_guests::find_all(&set.more, &set.around);
            let info = |f: &Found| GuestInfo {
                id: f.program.id.clone(),
                name: f.program.name.clone(),
                path: f.path.clone(),
                agreed: consents.has(f),
                cost: f.program.cost.clone(),
                sign_in: match f.program.sign_in.is_empty() {
                    true => String::new(),
                    false => f.sign_in_line(),
                },
                heads_up: f.heads_up(),
            };
            all.iter().map(info).collect()
        };
        tokio::task::spawn_blocking(look).await.unwrap_or_default()
    }

    pub async fn send_guests(&self) {
        let list = self.list_guests().await;
        self.emit(Event::Guests { list });
    }

    pub async fn forget_guest(&self, id: &str) {
        let Some(set) = &self.opts.guests else {
            return self.error(None, "Other agents cannot work here.");
        };
        // One that waits for the next prompt was started with that consent.
        let resting: Vec<Idle> = {
            let mut idle = lock(&self.desk.idle);
            let (gone, stay) = std::mem::take(&mut *idle)
                .into_iter()
                .partition(|i| i.seat.program.id == id);
            *idle = stay;
            gone
        };
        for mut i in resting {
            i.guest.rest().await;
        }
        match Consents::at(&set.consents).take_back(id) {
            Ok(true) => self.notice(
                "Guests",
                format!("You will be asked again before {id} starts."),
            ),
            Ok(false) => self.notice("Guests", format!("You had not agreed to {id}.")),
            Err(e) => self.error(None, format!("{e:#}")),
        }
        self.send_guests().await;
    }

    /// The answer to `/guests`.
    pub async fn about_guests(self: Arc<Self>, args: String) {
        let (word, rest) = args.split_once(char::is_whitespace).unwrap_or((&args, ""));
        match word {
            "" => {}
            "forget" => return self.forget_guest(rest.trim()).await,
            "off" => {
                let mut now = lock(&self.model);
                now.guest = None;
                let event = now.event();
                drop(now);
                self.keep_pick();
                return self.emit(event);
            }
            name => {
                let name = format!("{PREFIX}{}", name.trim_start_matches(PREFIX));
                if let Some(result) = self.set_guest(Some(&name), None) {
                    if result.is_ok() {
                        self.keep_pick();
                    }
                    self.report(result);
                }
                return;
            }
        }
        let list = self.list_guests().await;
        let mut text = String::new();
        for g in &list {
            let state = match g.agreed {
                true => "you agreed that it may start",
                false => "asks before the first start",
            };
            text.push_str(&format!(
                "{}  ({}, {state})\n    {}\n    {}\n",
                g.name,
                g.id,
                g.path.display(),
                g.cost,
            ));
            for line in &g.heads_up {
                text.push_str(&format!("    {line}\n"));
            }
            if !g.sign_in.is_empty() {
                text.push_str(&format!("    Sign in with: {}\n", g.sign_in));
            }
        }
        if list.is_empty() {
            let set = self.opts.guests.as_ref();
            let known = set.map(Guests::programs).unwrap_or_default();
            let names: Vec<_> = known.into_iter().map(|p| p.name).collect();
            text = format!(
                "None of these is installed: {}.\nOnce one is, it can work here, with all its changes in your steps.",
                names.join(", ")
            );
        } else {
            text.push_str(
                "\n/guests <name> lets one do the work instead of the model, /guests off ends that, and /guests forget <name> \
                 takes back that you agreed. What a guest changes is in your steps and can be rewound.",
            );
        }
        self.emit(Event::Guests { list });
        self.notice("Guests", text);
    }

    /// Those the user agreed to, for the model that may hand work to them.
    pub fn guests_note(&self) -> String {
        let Some(set) = &self.opts.guests else {
            return String::new();
        };
        // Without this file nobody has agreed to anything, and there is nothing to look for.
        if !set.consents.exists() {
            return String::new();
        }
        let consents = Consents::at(&set.consents);
        let all = rw_guests::find_all(&set.more, &set.around);
        let lines = all
            .iter()
            .filter(|f| consents.has(f))
            .map(|f| format!("- {PREFIX}{}: {}", f.program.id, f.program.name));
        lines.collect::<Vec<_>>().join("\n")
    }

    /// Keeps a guest for the next prompt, for a while.
    fn keep_guest(self: &Arc<Self>, seat: Seat, guest: Guest) {
        if !guest.is_running() {
            return;
        }
        let number = self.desk.count.fetch_add(1, Ordering::Relaxed);
        let old = {
            let mut idle = lock(&self.desk.idle);
            // Each takes memory, so one is enough.
            let old = std::mem::take(&mut *idle);
            idle.push(Idle {
                seat,
                guest,
                number,
            });
            old
        };
        let engine = Arc::downgrade(self);
        let stop = self.stop.clone();
        tokio::spawn(async move {
            for mut i in old {
                i.guest.rest().await;
            }
            tokio::select! {
                _ = stop.cancelled() => return,
                _ = tokio::time::sleep(STAYS) => {}
            }
            let Some(engine) = engine.upgrade() else {
                return;
            };
            let late = {
                let mut idle = lock(&engine.desk.idle);
                let at = idle.iter().position(|i| i.number == number);
                at.map(|at| idle.remove(at))
            };
            if let Some(mut late) = late {
                late.guest.rest().await;
            }
        });
    }
}

/// What a round with a guest leaves to do.
#[derive(Default)]
struct Visit {
    /// Passed on, but not yet part of the tree.
    said: Vec<String>,
    /// Did not reach it, so it is the next prompt.
    unheard: Vec<String>,
}

impl Run {
    pub fn work_with(&mut self, worker: Worker) {
        match worker {
            Worker::Guest(seat) => self.guest = Some(*seat),
            Worker::Model {
                model,
                context_tokens,
                sees,
                wish,
            } => {
                (self.guest, self.wish) = (None, wish);
                self.context_tokens = context_tokens.unwrap_or(self.context_tokens);
                self.sees = sees;
                self.set_model(model);
            }
        }
        self.tell_who();
    }

    /// For those that are not done by the model of the session.
    pub fn tell_who(&self) {
        let guest = self.guest.as_ref();
        self.engine.emit(Event::RunBy {
            run: self.id,
            who: guest.map_or_else(|| self.model.name(), Seat::shown),
            name: self.wish.0.clone().filter(|_| guest.is_none()),
            guest: guest.is_some(),
        });
    }

    /// The turns of a run in which a guest does the work.
    pub async fn visit(&mut self) -> anyhow::Result<End> {
        self.begin_own().await?;
        if self.cancel.is_cancelled() {
            return Ok(End::Cancelled);
        }
        let engine = self.engine.clone();
        let seat = self.guest.clone().context("internal error: no guest")?;
        let set = engine.opts.guests.clone();
        let set = set.context("Other agents cannot work here.")?;
        let found = engine.find_guest(&seat).await?;
        // Nobody should read and agree to a page first.
        if let Some(why) = &found.blocked {
            bail!("{} was not started. {why}", found.program.name);
        }
        if !self.agree(&set, &found).await? {
            return Ok(End::Cancelled);
        }
        self.state(RunState::Thinking, format!("Starting {}", seat.shown()));
        let main = self.agent.is_none() && !self.shared;
        let mut guest = match engine.desk.take(&seat).filter(|_| main) {
            Some(guest) => guest,
            None => self.invite(&set, found, &seat),
        };
        let result = self.rounds(&mut guest, &seat).await;
        if main && result.is_ok() {
            engine.keep_guest(seat, guest);
        } else {
            guest.rest().await;
        }
        result
    }

    fn invite(&self, set: &Guests, found: Found, seat: &Seat) -> Guest {
        let engine = Arc::downgrade(&self.engine);
        let cancel = self.cancel.clone();
        let options = rw_guests::Options {
            model: seat.model.clone(),
            effort: seat.effort.clone(),
            trust: set.trust,
            next_layer: Arc::new(move || {
                let taken = engine.upgrade().map(|e| lock(&e.session).take_layer());
                match taken {
                    Some(Ok(layer)) => layer,
                    other => {
                        if let (Some(Err(e)), Some(engine)) = (other, engine.upgrade()) {
                            engine.error(None, format!("{e:#}"));
                        }
                        cancel.cancel();
                        // Never given out otherwise, and refused when it is used twice.
                        0
                    }
                }
            }),
            corner: set.corner.clone(),
            patience: set.patience,
        };
        Guest::new(set.den.clone(), found, options)
    }

    /// Asks once for each program, and again when it would see more. False when cancelled.
    async fn agree(&mut self, set: &Guests, found: &Found) -> anyhow::Result<bool> {
        let consents = Consents::at(&set.consents);
        if consents.has(found) {
            return Ok(true);
        }
        let engine = self.engine.clone();
        // The lanes of a race ask once for all.
        let _asking = tokio::select! {
            _ = self.cancel.cancelled() => return Ok(false),
            asking = engine.approved.lock() => asking,
        };
        if consents.has(found) {
            return Ok(true);
        }
        let sheet = found.sheet(&set.around);
        let mut more = sheet.says.join("\n");
        if !sheet.source.is_empty() {
            more.push_str(&format!("\nSource: {}", sheet.source));
        }
        match self
            .ask_with(sheet.title, sheet.short.join("\n"), more)
            .await
        {
            None => Ok(false),
            Some(true) => {
                consents.give(found)?;
                engine.send_guests().await;
                Ok(true)
            }
            Some(false) => bail!(
                "{} was not started, because you did not agree to it. Choose a model with /model, or say \"go on\" to be asked \
                 again.",
                found.program.name
            ),
        }
    }

    async fn rounds(&mut self, guest: &mut Guest, seat: &Seat) -> anyhow::Result<End> {
        let mut first = true;
        loop {
            self.take_steers().await?;
            let work = self.guest_work(&seat.program.id, first);
            first = false;
            let mut visit = Visit::default();
            let result = self.host(guest, &work, &mut visit).await?;
            // It was passed on after the last step, and the guest still said nothing against it.
            for text in visit.said.drain(..) {
                self.add_said(text)?;
            }
            let end = match result {
                Ok(end) => {
                    self.spent += end.usage;
                    match end.stop {
                        Stop::Done => End::Done(String::new()),
                        Stop::Cancelled => End::Cancelled,
                        Stop::Unfinished(why) => End::Unfinished(why),
                    }
                }
                Err(Trouble::Cancelled) => End::Cancelled,
                Err(e) => bail!("{e}"),
            };
            if self.cancel.is_cancelled() {
                return Ok(End::Cancelled);
            }
            let more = !visit.unheard.is_empty();
            for text in visit.unheard {
                self.add_said(text)?;
            }
            if !matches!(end, End::Done(_)) {
                return Ok(end);
            }
            if more || self.take_steers().await? {
                continue;
            }
            if let Some(end) = self.finish_goal().await? {
                return Ok(end);
            }
        }
    }

    fn add_said(&mut self, text: String) -> anyhow::Result<()> {
        let title = title::of_prompt(&text);
        let engine = self.engine.clone();
        self.tip = engine.add_titled(self.tip, title, text, vec![], self.id)?;
        Ok(())
    }

    fn guest_work(&self, program: &str, first: bool) -> rw_guests::Work {
        let secrets = self.engine.secrets.as_ref();
        // Which looks through the conversation for them.
        let secrets = secrets.inspect(|_| drop(self.parts()));
        let session = lock(&self.engine.session);
        let plain = secrets.and_then(|s| s.in_plain(&session.tree));
        let tree = plain.as_ref().unwrap_or(&session.tree);
        let mut work = rw_guests::Work::at(tree, self.tip, program, self.shared && first);
        if let Some(agent) = &self.agent {
            // It knows only its task. One that goes on finds its own earlier work above it.
            let own = tree
                .path(self.tip)
                .into_iter()
                .filter(|id| *id > agent.base);
            let before = own.filter(|id| *id != self.tip).count();
            if first && before == 0 {
                work = rw_guests::Work::alone(tree.layers(self.tip), work.prompt);
                work.prompt = format!("{}\n\n{}", work.prompt, agent.about.trim());
            }
        }
        if let Message::User { text } = context::for_model(Message::User {
            text: work.prompt.clone(),
        }) {
            work.prompt = text;
        }
        work
    }

    /// One prompt for the guest, with everything it says meanwhile.
    async fn host(
        &mut self,
        guest: &mut Guest,
        work: &rw_guests::Work,
        visit: &mut Visit,
    ) -> anyhow::Result<Result<rw_guests::End, Trouble>> {
        let (tx, mut news) = mpsc::channel(256);
        let steering = guest.steering();
        let name = guest.name().to_string();
        let cancel = self.cancel.clone();
        let nudge = lock(&self.engine.runs)
            .get(&self.id)
            .map(|l| l.nudge.clone())
            .unwrap_or_default();
        let working = async move { guest.work(work, &tx, &cancel).await };
        tokio::pin!(working);
        let mut result = None;
        let mut asks = JoinSet::new();
        loop {
            tokio::select! {
                biased;
                some = news.recv() => match some {
                    Some(News::Ask(ask)) => {
                        self.state(RunState::Waiting, "");
                        let engine = self.engine.clone();
                        asks.spawn(engine.pass_on(self.id, ask, self.cancel.clone()));
                    }
                    Some(some) => self.news(some, &name, visit)?,
                    None => if let Some(result) = result.take() {
                        return Ok(result);
                    },
                },
                done = &mut working, if result.is_none() => result = Some(done),
                Some(_) = asks.join_next() => if asks.is_empty() && result.is_none() {
                    self.state(RunState::Working, "");
                },
                _ = nudge.notified(), if result.is_none() => {
                    let texts = lock(&self.engine.runs)
                        .get_mut(&self.id)
                        .map(|l| std::mem::take(&mut l.steers));
                    for text in texts.unwrap_or_default() {
                        self.engine.emit(Event::Queued { run: self.id, text: text.clone(), steered: true });
                        steering.say(text.clone());
                        visit.said.push(text);
                    }
                }
            }
        }
    }

    fn news(&mut self, news: News, name: &str, visit: &mut Visit) -> anyhow::Result<()> {
        if let Some(event) = news.event(self.id) {
            self.engine.emit(event);
        }
        match news {
            News::Text(_) | News::Thinking(_) => self.tell_began(),
            News::ToolStarted(_) => self.state(RunState::Working, ""),
            News::ToolEnded { .. } => self.state(RunState::Thinking, ""),
            News::Note(text) => self.engine.notice(name, text),
            News::Quiet { seconds } => self.engine.notice(
                name,
                format!(
                    "{name} has said nothing for {} minutes. It may think, or be stuck. You can wait, or stop it.",
                    seconds.div_ceil(60)
                ),
            ),
            News::Unheard(text) => {
                if let Some(at) = visit.said.iter().position(|s| *s == text) {
                    visit.said.remove(at);
                }
                visit.unheard.push(text);
            }
            News::Step(draft) => {
                for text in std::mem::take(&mut visit.said) {
                    self.add_said(text)?;
                }
                let title = match draft.messages.first() {
                    Some(Message::Assistant { text, calls, .. }) => title::of_reply(text, calls),
                    _ => one_line(name, 60),
                };
                let mut usage = draft.usage;
                usage += std::mem::take(&mut self.spent);
                self.tip = self.engine.add_step(NewStep {
                    parent: self.tip,
                    run: self.id,
                    kind: StepKind::Model,
                    title,
                    messages: draft.messages,
                    layer: draft.layer,
                    changes: draft.changes,
                    usage,
                    took_ms: draft.took_ms,
                    typed: None,
                })?;
                self.tell_use();
            }
            _ => {}
        }
        Ok(())
    }
}
