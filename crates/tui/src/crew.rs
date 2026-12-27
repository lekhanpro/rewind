//! The crew view in the app: feeds it with what the engine says, and does what the user wants there.

use crate::{
    app::{App, At, Tone, ms},
    draw::Hits,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent};
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
};
use rw_core::{Command, Event as Core, StepId, Usage};
use rw_crew::{AgentId, Crew, Event, Kind, Reply, Request, View};
use std::{collections::HashMap, io::Write, path::PathBuf, time::Duration};

/// Where rw-crew counts the engine's questions from. Those of `Core::Question` get the same place, so that one number
/// always means one question.
const OURS: u64 = 1 << 40;
/// Diffs of single steps that make up the changes of an agent.
type Parts = (AgentId, Vec<(StepId, Option<String>)>);

/// The crew, its view, and what the two are waiting for.
pub(crate) struct Desk {
    pub crew: Crew,
    pub view: View,
    pub open: bool,
    /// The time of day when the app's own clock was zero.
    base: u64,
    /// The model of each run that is not done by the one of the session, for its price. None for a guest.
    names: HashMap<u32, Option<String>>,
    /// The run that directs each workflow, by the name of that on disk.
    directs: HashMap<String, u32>,
    /// Where the crew of this session is kept.
    file: Option<PathBuf>,
    parts: Vec<Parts>,
    /// Workflows that are being put back: which job, and to when.
    backs: HashMap<u32, (u64, u64)>,
    /// How wide the strip was drawn, which decides what fits in it.
    width: u16,
    /// It shows something that waits for an answer.
    more: bool,
    /// Its first line, about who is at work, is left out.
    short: bool,
}

impl Desk {
    pub fn new(file: Option<PathBuf>) -> Self {
        Desk {
            crew: Crew::default(),
            view: View::new(rw_crew::Theme::dark()),
            open: false,
            base: rw_core::now_ms(),
            names: HashMap::new(),
            directs: HashMap::new(),
            file,
            parts: vec![],
            backs: HashMap::new(),
            width: 0,
            more: false,
            short: false,
        }
    }

    pub fn ms(&self, now: Duration) -> u64 {
        self.base + now.as_millis() as u64
    }

    /// The agent behind a run, if it is one of the crew.
    pub fn agent_of(&self, run: u32) -> Option<&rw_crew::Agent> {
        self.crew.agent_of(run)
    }

    pub fn in_flow(&self, run: u32) -> bool {
        let job = self.agent_of(run).and_then(|a| self.crew.job(a.job));
        job.is_some_and(|j| j.kind == Kind::Workflow)
    }

    /// A question was answered outside the crew view.
    pub fn answered(&mut self, now: Duration, id: u32) {
        let at = self.ms(now);
        self.crew.apply(
            at,
            Event::Answered {
                id: OURS + id as u64,
            },
        );
    }

    /// Every event of the engine comes by here first. `cost` knows the price of a model as `SetModel` takes it, and with
    /// None that of the session.
    pub fn hear(
        &mut self,
        now: Duration,
        event: &Core,
        cost: &dyn Fn(Option<&str>, &Usage) -> Option<f64>,
    ) {
        let at = self.ms(now);
        match event {
            Core::WorkflowStarted { id, run, .. } => {
                self.directs.insert(id.clone(), *run);
            }
            Core::Ready { tree, .. } => {
                let file = self.file.as_ref();
                let saved = file.and_then(|f| std::fs::read(f).ok()).unwrap_or_default();
                self.crew.recall(&String::from_utf8_lossy(&saved), tree);
            }
            Core::RunBy {
                run, name, guest, ..
            } => {
                // The model the session started with goes by no name.
                let name = name.clone().filter(|_| !guest);
                self.names.insert(*run, name);
            }
            Core::Diff {
                step,
                whole: false,
                text,
            } => return self.part(at, *step, text),
            Core::WorkflowRewound { flow } => {
                if let Some((job, to)) = self.backs.remove(flow) {
                    self.crew.apply(at, Event::Rewound { job, to });
                }
            }
            _ => {}
        }
        let names = &self.names;
        let price = |run: u32, usage: &Usage| match names.get(&run) {
            None => cost(None, usage),
            Some(Some(name)) => cost(Some(name), usage),
            Some(None) => None,
        };
        self.crew.hear(at, event, &price);
    }

    /// Writes down what is new. The error is for the user, who hears of it once.
    pub fn keep(&mut self) -> Result<(), String> {
        let new = self.crew.unsaved();
        if new.is_empty() {
            return Ok(());
        }
        let Some(file) = self.file.take() else {
            return Ok(());
        };
        let mut options = std::fs::File::options();
        let open = options.create(true).append(true).open(&file);
        let written = open.and_then(|mut f| f.write_all(new.as_bytes()));
        written.map_err(|e| {
            format!(
                "What the agents do cannot be kept in {}: {e}",
                file.display()
            )
        })?;
        self.file = Some(file);
        Ok(())
    }

    fn part(&mut self, at: u64, step: StepId, text: &str) {
        for (_, parts) in &mut self.parts {
            for p in parts.iter_mut().filter(|p| p.0 == step) {
                p.1 = Some(text.into());
            }
        }
        let all = std::mem::take(&mut self.parts).into_iter();
        let (done, open): (Vec<Parts>, _) = all.partition(|(_, p)| p.iter().all(|p| p.1.is_some()));
        self.parts = open;
        for (agent, parts) in done {
            let text = parts
                .into_iter()
                .filter_map(|p| p.1)
                .collect::<Vec<_>>()
                .join("\n");
            self.crew.apply(at, Event::Diff { agent, text });
        }
    }

    /// How many rows the strip above the prompt needs. `alone`: a question stands where the prompt would, so only the
    /// line about the crew is shown. `short`: without that line.
    fn strip_height(&mut self, width: u16, screen: u16, alone: bool, short: bool) -> u16 {
        (self.width, self.short) = (width, short);
        let less = short as u16;
        let rows = match rw_crew::strip_height(&self.crew, width) {
            0 => 0,
            _ if screen < 12 => 0,
            _ if alone => 1 - less,
            n if screen < 16 => (n - less).min(1),
            n => n - less,
        };
        self.more = rows > 1 - less;
        rows
    }

    /// Jobs that somebody works on.
    fn at_work(&self) -> impl Iterator<Item = &rw_crew::Job> {
        let works =
            |j: &&rw_crew::Job| !j.state.over() || self.crew.of(j.id).any(|a| a.state.active());
        self.crew.jobs.iter().filter(works)
    }
}

impl App {
    fn crew_look(&mut self) {
        let t = self.theme;
        let own = rw_crew::Theme::on(t.ground, t.ink, t.hot, t.light);
        // Words are as easy to read there as here.
        self.desk.view.theme = rw_crew::Theme {
            faint: t.faint,
            dim: t.dim,
            ..own
        };
        (self.desk.view.still, self.desk.view.rewinds) = (self.reduced, true);
    }

    pub(crate) fn draw_crew(&mut self, area: Rect, buf: &mut Buffer) -> Option<Position> {
        self.crew_look();
        // A terminal without pictures has them in characters, which need more room than they are worth.
        let pet = self.buddy.as_ref().filter(|_| self.cell.is_some());
        self.desk.view.seat = pet.map(|b| b.size(self.cell));
        let now = self.desk.ms(self.now);
        let cursor = self.desk.view.draw(&self.desk.crew, area, buf, now);
        for (agent, at) in self.desk.view.seats() {
            let run = self.desk.crew.agent(*agent).and_then(|a| a.run);
            // Those from before the program was opened again are only names.
            if let Some(run) = run.filter(|r| self.runs.get(r).is_some_and(|r| r.buddy.is_some())) {
                self.hits.copies.push(run);
                self.pictures.copies.push((run, *at));
            }
        }
        cursor
    }

    pub(crate) fn draw_strip(&mut self, area: Rect, buf: &mut Buffer) {
        if area.height == 0 {
            return;
        }
        self.crew_look();
        let now = self.desk.ms(self.now);
        if !self.desk.short {
            return rw_crew::strip(&self.desk.crew, &self.desk.view, area, buf, now);
        }
        // Drawn one row higher on a sheet of its own, of which the first row is left out.
        let whole = Rect {
            y: 0,
            height: area.height + 1,
            ..area
        };
        let mut sheet = Buffer::empty(whole);
        rw_crew::strip(&self.desk.crew, &self.desk.view, whole, &mut sheet, now);
        for y in 0..area.height {
            for x in area.x..area.right() {
                buf[(x, area.y + y)] = sheet[(x, y + 1)].clone();
            }
        }
    }

    /// How many rows the strip needs. It never shows what is said elsewhere: not on the tape, not for work that the
    /// status line speaks of, and nothing about work that has ended, except for a choice that is still open.
    pub(crate) fn strip_rows(&mut self, width: u16, screen: u16, alone: bool) -> u16 {
        self.settle_crew();
        if self.travel.is_some() {
            self.desk.more = false;
            return 0;
        }
        let short = self.desk.at_work().next().is_none() || self.crew_in_view().is_some();
        self.desk.strip_height(width, screen, alone, short)
    }

    /// The one job at work, when it is the race or workflow that the conversation is about.
    pub(crate) fn crew_in_view(&self) -> Option<&rw_crew::Job> {
        let mut all = self.desk.at_work();
        let job = all.next().filter(|_| all.next().is_none())?;
        let here = match self.race_view.and_then(|r| self.races.get(&r)) {
            Some(race) => self
                .desk
                .crew
                .of(job.id)
                .any(|a| a.run.is_some_and(|r| race.runs.contains(&r))),
            None => {
                let run = match self.at {
                    At::Live(run) => run,
                    At::Step(_) => return None,
                };
                let flow = job.flow.as_ref();
                flow.is_some_and(|f| self.desk.directs.get(&f.0) == Some(&run))
            }
        };
        here.then_some(job)
    }

    /// What ended and is in the conversation is no news. A race that nobody won, or that went on while the user was
    /// elsewhere, stays until somebody chose.
    pub(crate) fn settle_crew(&mut self) {
        let ended = |i| match i {
            rw_crew::Item::Ended(j) => Some(j),
            _ => None,
        };
        let mut waits = self.desk.crew.waiting().filter_map(ended).peekable();
        if waits.peek().is_none() {
            return;
        }
        let path = match self.travel {
            None => self.tree.path(self.anchor()),
            Some(_) => vec![],
        };
        let known: Vec<_> = waits
            .filter(|j| match j.kind {
                Kind::Race => {
                    let mut lanes = self.desk.crew.of(j.id).filter_map(|a| a.last_step());
                    self.race_view.is_none() && lanes.any(|s| path.contains(&s))
                }
                _ => !j.can_go_on(),
            })
            .map(|j| j.id)
            .collect();
        let at = self.desk.ms(self.now);
        if known.is_empty() {
            return;
        }
        for job in known {
            self.desk.crew.apply(at, Event::Seen { job });
        }
        self.keep_crew();
    }

    pub(crate) fn crew_next(&self) -> Option<Duration> {
        let wait = self
            .desk
            .view
            .next_frame(&self.desk.crew, self.desk.ms(self.now));
        wait.filter(|_| self.desk.open).map(ms)
    }

    pub(crate) fn open_crew(&mut self) {
        self.desk.open = true;
        self.close_popup();
        self.page = None;
        self.selection = None;
        self.end_travel(false);
        self.moving(ms(160));
    }

    pub(crate) fn close_crew(&mut self) {
        self.desk.open = false;
        self.show_ask();
        self.changed();
        self.moving(ms(160));
    }

    /// While the crew view is open: a question of somebody who is not in it, such as the conversation itself. It is
    /// shown below the view.
    pub(crate) fn outside_ask(&mut self) -> bool {
        let desk = &self.desk;
        let Some(i) = self
            .asks
            .iter()
            .position(|q| desk.agent_of(q.run).is_none())
        else {
            return false;
        };
        if i > 0
            && let Some(q) = self.asks.remove(i)
        {
            self.asks.push_front(q);
        }
        self.show_ask();
        true
    }

    pub(crate) fn crew_key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::ALT) && key.code == KeyCode::Char('c') {
            return self.close_crew();
        }
        let now = self.desk.ms(self.now);
        let wishes = self.desk.view.key(&self.desk.crew, key, now);
        self.crew_do(wishes);
    }

    pub(crate) fn crew_mouse(&mut self, m: MouseEvent) {
        let now = self.desk.ms(self.now);
        let wishes = self.desk.view.mouse(&self.desk.crew, m, now);
        self.crew_do(wishes);
        self.touch();
    }

    /// Keys for the strip. False when it is some other key.
    pub(crate) fn strip_key(&mut self, key: KeyEvent) -> bool {
        if !key.modifiers.contains(KeyModifiers::ALT) {
            return false;
        }
        if key.code == KeyCode::Char('c') {
            self.open_crew();
            return true;
        }
        // Only what can be seen there can be answered there.
        if !self.desk.more || self.page.is_some() {
            return false;
        }
        let (now, width) = (self.desk.ms(self.now), self.desk.width);
        let Some(did) = rw_crew::strip_key(&self.desk.crew, &mut self.desk.view, key, now, width)
        else {
            return false;
        };
        self.crew_do(did.requests);
        if did.open {
            self.open_crew();
        }
        true
    }

    pub(crate) fn keep_crew(&mut self) {
        if let Err(text) = self.desk.keep() {
            self.say(text, Tone::Bad);
        }
    }

    fn crew_do(&mut self, wishes: Vec<Request>) {
        self.touch();
        for wish in wishes {
            if self.crew_one(&wish) {
                let at = self.desk.ms(self.now);
                self.desk.crew.sent(at, &wish);
            }
        }
        self.keep_crew();
    }

    /// False when it could not be done, so that the view does not say it was.
    fn crew_one(&mut self, wish: &Request) -> bool {
        match wish {
            Request::Close => self.close_crew(),
            Request::Answer { question, reply } => return self.crew_answer(*question, reply),
            Request::Open { agent, step } => return self.crew_show(*agent, *step),
            Request::Keep(agent) => {
                let Some(a) = self.desk.crew.agent(*agent) else {
                    return false;
                };
                let title = a.title.clone();
                let Some(step) = a.last_step() else {
                    self.say(format!("{title} has nothing to keep yet"), Tone::Plain);
                    return false;
                };
                if !self.crew_show(*agent, Some(step)) {
                    return false;
                }
                let job = self.desk.crew.agent(*agent).map(|a| a.job);
                if let Some(job) = job {
                    let at = self.desk.ms(self.now);
                    self.desk.crew.apply(at, Event::Seen { job });
                }
                self.say(
                    format!(
                        "{title} is kept, and you go on from it. /apply copies it into your folder"
                    ),
                    Tone::Good,
                );
            }
            Request::Diff(agent) => return self.crew_diff(*agent),
            Request::Rewind(back) => {
                let crew = &self.desk.crew;
                let Some(flow) = crew.of(back.job).find_map(|a| crew.agent_number(a.id)) else {
                    return false;
                };
                let keep = back.keep.iter().filter_map(|a| crew.agent_number(*a));
                let keep = keep.map(|n| n.1).collect();
                let flow = flow.0;
                self.outbox.push(Command::RewindWorkflow { flow, keep });
                self.desk.backs.insert(flow, (back.job, back.to));
            }
            _ => match wish.commands(&self.desk.crew) {
                Some(commands) => self.outbox.extend(commands),
                None => return false,
            },
        }
        true
    }

    fn crew_answer(&mut self, question: u64, reply: &Reply) -> bool {
        let Some(id) = question
            .checked_sub(OURS)
            .and_then(|id| u32::try_from(id).ok())
        else {
            return false;
        };
        let wish = Request::Answer {
            question,
            reply: reply.clone(),
        };
        let Some(command) = wish.commands(&self.desk.crew) else {
            return false;
        };
        self.outbox.extend(command);
        self.asks.retain(|q| q.id != id);
        if !self.desk.open {
            self.show_ask();
        }
        true
    }

    /// Leaves the crew view for the conversation of one agent. What is asked there goes on from that place.
    fn crew_show(&mut self, agent: AgentId, step: Option<StepId>) -> bool {
        let Some(a) = self.desk.crew.agent(agent) else {
            return false;
        };
        let last = a.last_step();
        let live = a
            .run
            .filter(|r| self.runs.get(r).is_some_and(|r| r.active()));
        let to = match (live, step) {
            (Some(run), s) if s.is_none() || s == last => At::Live(run),
            (_, Some(s)) => At::Step(s),
            (_, None) => {
                self.say("It has not begun yet", Tone::Plain);
                return false;
            }
        };
        self.desk.open = false;
        self.race_view = None;
        self.select(to);
        self.show_ask();
        if self.at == to && self.forks() {
            self.say("What you ask now starts a new branch here", Tone::Plain);
        }
        self.at == to
    }

    /// What one agent changed, without what was there before it.
    fn crew_diff(&mut self, agent: AgentId) -> bool {
        let Some(a) = self.desk.crew.agent(agent) else {
            return false;
        };
        let steps: Vec<StepId> = a
            .steps
            .iter()
            .filter(|s| !s.changes.is_empty())
            .filter_map(|s| s.step)
            .collect();
        let (Some(&first), Some(last)) = (steps.first(), a.last_step()) else {
            return false;
        };
        let before = self.tree.path(first);
        let clean = before
            .iter()
            .all(|&s| s == first || self.tree.get(s).is_some_and(|s| s.layer.is_none()));
        if clean {
            self.outbox.push(Command::Diff {
                step: last,
                whole: true,
            });
        } else {
            self.outbox.extend(
                steps
                    .iter()
                    .map(|&step| Command::Diff { step, whole: false }),
            );
            self.desk
                .parts
                .push((agent, steps.into_iter().map(|s| (s, None)).collect()));
        }
        true
    }
}

/// The strip can be clicked.
pub(crate) fn on_strip(hits: &Hits, x: u16, y: u16) -> bool {
    hits.strip.contains(Position { x, y })
}

/// More than a yes or no: one of several answers, or words.
#[derive(Clone, Debug, Default)]
pub struct Open {
    pub choices: Vec<rw_core::Choice>,
    pub several: bool,
    pub typed: bool,
    pub(crate) picked: Vec<usize>,
    /// What is being typed, once the user began to.
    pub(crate) text: Option<String>,
}
