//! Everything the interface knows. `update` takes events, `on_key` input, `tick` time; `draw` only reads the result.

use crate::{
    anim::{Ease, progress},
    clean::{Cleaner, clean, one_line},
    diff::{DiffLine, parse},
    draw::{Hits, talk::Row},
    editor::Editor,
    lanes::{Lanes, place},
    theme::Theme,
};
use ratatui::buffer::Buffer;
use rw_core::*;
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    path::Path,
    rc::Rc,
    time::Duration,
};
use tachyonfx::Effect;

pub(crate) const fn ms(v: u64) -> Duration {
    Duration::from_millis(v)
}

pub(crate) const INTRO: Duration = ms(660);
pub(crate) const BORN: Duration = ms(320);
pub(crate) const PULSE: Duration = ms(400);
pub(crate) const DISSOLVE: Duration = ms(200);
const HEAD: Duration = ms(190);
const TAIL: Duration = ms(380);
const LANE: Duration = ms(360);
/// An answer key pressed this soon after a question appeared was meant for something else.
pub(crate) const ASK_ARMS: Duration = ms(400);
const LIVE_TAIL: usize = 64 * 1024;

/// Where the playhead is: on a finished step, or at the moving end of a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum At {
    Step(StepId),
    Live(RunId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Talk,
    Race(u32),
}

pub struct LiveTool {
    pub call: ToolCall,
    pub out: String,
    cleaner: Cleaner,
    pub ended: Option<bool>,
    pub since: Duration,
}

pub struct Run {
    pub id: RunId,
    pub race: Option<u32>,
    pub lane: u32,
    pub from: StepId,
    /// Its newest step, or `from`.
    pub last: StepId,
    pub state: RunState,
    pub note: String,
    pub text: String,
    pub chars: usize,
    /// How many characters have been let through. Trails the real text by a moment so it flows.
    pub shown: f32,
    pub thinking: String,
    pub tools: Vec<LiveTool>,
    cleaners: [Cleaner; 2],
    pub since: Duration,
    pub ended: Option<Duration>,
    /// 0 to 1, how much is coming in. Drives the level meter.
    pub activity: f32,
}

impl Run {
    pub fn active(&self) -> bool {
        !matches!(
            self.state,
            RunState::Done { .. } | RunState::Failed | RunState::Cancelled
        )
    }
    pub fn passed(&self) -> Option<bool> {
        match self.state {
            RunState::Done { passed } => passed,
            RunState::Failed => Some(false),
            _ => None,
        }
    }
    pub fn seconds(&self, now: Duration) -> u64 {
        self.ended
            .unwrap_or(now)
            .saturating_sub(self.since)
            .as_secs()
    }
}

pub struct Race {
    pub from: StepId,
    pub runs: Vec<RunId>,
    pub check: Option<String>,
    pub text: String,
    pub over: Option<Duration>,
    pub winner: Option<StepId>,
}

pub struct Question {
    pub id: u32,
    pub run: RunId,
    pub text: String,
    pub detail: String,
    pub shown: Option<Duration>,
}

pub enum Overlay {
    Help,
    Apply {
        step: StepId,
        plan: Option<ApplyPlan>,
        sent: bool,
        error: Option<String>,
        scroll: usize,
    },
    Unapply {
        id: String,
        step: StepId,
        files: u32,
    },
}

#[derive(Clone, Copy, PartialEq)]
pub enum Tone {
    Plain,
    Good,
    Bad,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Armed {
    pub lanes: u32,
    pub check: Option<String>,
}

pub(crate) struct Transition {
    pub forward: bool,
    pub start: Duration,
    pub old: Option<Buffer>,
}

/// How one cell of the tape looks right now.
#[derive(Clone, Copy)]
pub(crate) struct Cell {
    pub lane: Ease,
    pub lit: Ease,
    pub born: Option<Duration>,
    pub pulse: Option<Duration>,
}

#[derive(Default)]
pub(crate) struct Tape {
    /// Columns per step. Below one, several steps share a column.
    pub zoom: Ease,
    /// Leftmost visible step.
    pub scroll: Ease,
    pub rows: Ease,
    pub settled: bool,
    pub manual: Option<usize>,
}

pub struct App {
    pub theme: Theme,
    pub reduced: bool,
    pub project: String,
    pub model: String,
    pub tree: Tree,
    pub runs: BTreeMap<RunId, Run>,
    pub races: BTreeMap<u32, Race>,
    pub at: At,
    pub view: View,
    pub overlay: Option<Overlay>,
    pub asks: VecDeque<Question>,
    pub editor: Editor,
    pub armed: Option<Armed>,
    pub queued: Option<(RunId, String)>,
    pub applied: Option<(StepId, String, u32)>,
    pub quit: bool,
    pub(crate) ready: bool,
    pub(crate) last_check: Option<String>,
    pub(crate) notice: Option<(String, Tone, Duration)>,
    pub(crate) quit_until: Duration,
    /// The key that opened the current overlay, given back to the prompt if the user was in fact typing a word.
    pub(crate) opened_by: Option<char>,
    pub(crate) whole: bool,
    pub(crate) show_files: bool,
    pub(crate) expand_all: bool,
    pub(crate) toggled: HashSet<String>,
    pub(crate) now: Duration,
    pub(crate) fx_dt: Duration,
    pub(crate) intro: Option<Duration>,
    pub(crate) lanes: Lanes,
    pub(crate) cells: Vec<Cell>,
    pub(crate) live_cells: HashMap<RunId, Cell>,
    pub(crate) head: Ease,
    pub(crate) tail: Ease,
    pub(crate) count: Ease,
    pub(crate) tape: Tape,
    pub(crate) transition: Option<Transition>,
    pub(crate) shot: Option<Buffer>,
    pub(crate) diff_fx: Option<Effect>,
    pub(crate) panel_fx: Option<Effect>,
    pub(crate) talk_scroll: usize,
    pub(crate) side_scroll: usize,
    pub(crate) file: usize,
    pub(crate) diffs: HashMap<(StepId, bool), Rc<Vec<DiffLine>>>,
    pub(crate) rows: HashMap<(StepId, usize), Rc<Vec<Row>>>,
    pub(crate) hits: Hits,
    main: At,
    /// The way back to the right after going left.
    ahead: HashMap<StepId, At>,
    /// A prompt was sent and its run has not shown up yet.
    pub(crate) sent: Option<(String, Option<Armed>)>,
    want_diff: Option<Duration>,
    asked: HashSet<(StepId, bool)>,
    early: BTreeMap<StepId, Step>,
    busy_until: Duration,
    dirty: bool,
    pub(crate) outbox: Vec<Command>,
}

impl App {
    pub fn new(theme: Theme, reduced: bool) -> Self {
        App {
            theme,
            reduced,
            project: String::new(),
            model: String::new(),
            tree: Tree::default(),
            runs: BTreeMap::new(),
            races: BTreeMap::new(),
            at: At::Step(ROOT),
            view: View::Talk,
            overlay: None,
            asks: VecDeque::new(),
            editor: Editor::default(),
            armed: None,
            queued: None,
            applied: None,
            quit: false,
            ready: false,
            last_check: None,
            notice: None,
            quit_until: Duration::ZERO,
            opened_by: None,
            whole: false,
            show_files: false,
            expand_all: false,
            toggled: HashSet::new(),
            now: Duration::ZERO,
            fx_dt: Duration::ZERO,
            intro: None,
            lanes: Lanes::default(),
            cells: vec![],
            live_cells: HashMap::new(),
            head: Ease::at(1.0),
            tail: Ease::at(1.0),
            count: Ease::at(0.0),
            tape: Tape::default(),
            transition: None,
            shot: None,
            diff_fx: None,
            panel_fx: None,
            talk_scroll: 0,
            side_scroll: 0,
            file: 0,
            diffs: HashMap::new(),
            rows: HashMap::new(),
            hits: Hits::default(),
            main: At::Step(ROOT),
            ahead: HashMap::new(),
            sent: None,
            want_diff: None,
            asked: HashSet::new(),
            early: BTreeMap::new(),
            busy_until: Duration::ZERO,
            dirty: true,
            outbox: vec![],
        }
    }

    /// Play the opening. Any key ends it.
    pub fn play_intro(&mut self) {
        if !self.reduced {
            self.intro = Some(self.now);
            self.moving(INTRO);
        }
    }

    // ------------------------------------------------------------ time

    /// Something moves for `dur` from now. Returns the time it may take, which is none with motion turned off.
    pub(crate) fn moving(&mut self, dur: Duration) -> Duration {
        self.dirty = true;
        let dur = if self.reduced { Duration::ZERO } else { dur };
        self.busy_until = self.busy_until.max(self.now + dur);
        dur
    }

    pub fn tick(&mut self, dt: Duration) {
        let was_busy = self.now < self.busy_until;
        self.now += dt;
        self.fx_dt += dt;
        if was_busy {
            self.dirty = true;
        }
        let mut flowing = false;
        for r in self.runs.values_mut() {
            r.activity *= (-dt.as_secs_f32() / 0.5).exp();
            let behind = r.chars as f32 - r.shown;
            if behind > 0.0 {
                let step = (behind * dt.as_secs_f32() / 0.09).max(90.0 * dt.as_secs_f32());
                r.shown = if self.reduced {
                    r.chars as f32
                } else {
                    (r.shown + step).min(r.chars as f32)
                };
                flowing = true;
            }
        }
        if flowing {
            self.moving(ms(20));
        }
        if self.runs.values().any(Run::active) {
            self.dirty = true;
        }
        if self.notice.as_ref().is_some_and(|n| n.2 <= self.now) {
            self.notice = None;
            self.dirty = true;
        }
        if self.intro.is_some_and(|s| self.now >= s + INTRO) {
            self.intro = None;
            self.dirty = true;
        }
        if self
            .transition
            .as_ref()
            .is_some_and(|t| self.now >= t.start + DISSOLVE)
        {
            self.transition = None;
            self.dirty = true;
        }
        if self.want_diff.is_some_and(|t| self.now >= t) {
            self.want_diff = None;
            self.ask_for_diff();
        }
    }

    /// When the next tick is due. None: nothing moves, wait for input.
    pub fn next_frame(&self) -> Option<Duration> {
        let (fast, slow) = (ms(16), if self.reduced { ms(1000) } else { ms(66) });
        let live = self.runs.values().any(Run::active).then_some(slow);
        let notice = self
            .notice
            .as_ref()
            .map(|n| n.2.saturating_sub(self.now) + ms(1));
        let diff = self
            .want_diff
            .map(|t| t.saturating_sub(self.now).max(ms(1)));
        let busy = (self.now < self.busy_until).then_some(fast);
        [busy, live, notice, diff].into_iter().flatten().min()
    }

    /// Whether the screen is out of date. Asking resets it.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    pub(crate) fn touch(&mut self) {
        self.dirty = true;
    }

    pub fn take_commands(&mut self) -> Vec<Command> {
        std::mem::take(&mut self.outbox)
    }

    pub(crate) fn say(&mut self, text: impl Into<String>, tone: Tone) {
        self.notice = Some((text.into(), tone, self.now + ms(6000)));
        self.moving(ms(240));
    }

    // ------------------------------------------------------------ events

    pub fn update(&mut self, event: Event) {
        self.dirty = true;
        match event {
            Event::Ready {
                project,
                model,
                tree,
            } => {
                self.project = home_short(&project);
                self.model = one_line(&model);
                self.tree = tree;
                self.tree.steps.iter_mut().for_each(clean_step);
                let last = self.tree.steps.len().saturating_sub(1) as StepId;
                (self.at, self.main) = (At::Step(last), At::Step(last));
                self.ready = true;
                self.tape = Tape::default();
                self.rows.clear();
                self.cells.clear();
                self.layout();
                self.head = Ease::at(self.head.to);
                self.tail = self.head;
                self.count = Ease::at(self.count.to);
                self.want_diff = Some(self.now);
            }
            Event::RunStarted {
                run,
                from,
                race,
                lane,
            } => self.run_started(run, from, race, lane),
            Event::RunChanged { run, state, note } => self.run_changed(run, state, note),
            Event::Text { run, text } => {
                if let Some(r) = self.runs.get_mut(&run) {
                    r.cleaners[0].push(&text, &mut r.text);
                    r.chars = r.text.chars().count();
                    r.activity = (r.activity + 0.35).min(1.0);
                }
            }
            Event::Thinking { run, text } => {
                if let Some(r) = self.runs.get_mut(&run) {
                    r.cleaners[1].push(&text, &mut r.thinking);
                    keep_tail(&mut r.thinking);
                    r.activity = (r.activity + 0.2).min(1.0);
                }
            }
            Event::ToolStarted { run, call } => {
                let since = self.now;
                if let Some(r) = self.runs.get_mut(&run) {
                    r.tools.push(LiveTool {
                        call,
                        out: String::new(),
                        cleaner: Cleaner::default(),
                        ended: None,
                        since,
                    });
                    r.activity = 1.0;
                }
            }
            Event::ToolOutput { run, call_id, text } => {
                if let Some(r) = self.runs.get_mut(&run) {
                    r.activity = (r.activity + 0.3).min(1.0);
                    if let Some(t) = r.tools.iter_mut().find(|t| t.call.id == call_id) {
                        t.cleaner.push(&text, &mut t.out);
                        keep_tail(&mut t.out);
                    }
                }
            }
            Event::ToolEnded {
                run,
                call_id,
                ok,
                output,
            } => {
                let tool = self
                    .runs
                    .get_mut(&run)
                    .and_then(|r| r.tools.iter_mut().find(|t| t.call.id == call_id));
                if let Some(t) = tool {
                    t.ended = Some(ok);
                    if t.out.is_empty() {
                        t.out = clean(&output);
                        keep_tail(&mut t.out);
                    }
                }
            }
            Event::StepAdded { step } => {
                self.early.insert(step.id, step);
                while let Some(s) = self.early.remove(&(self.tree.steps.len() as StepId)) {
                    self.step_added(s);
                }
            }
            Event::Ask {
                id,
                run,
                question,
                detail,
            } => {
                self.asks.push_back(Question {
                    id,
                    run,
                    text: one_line(&question),
                    detail: clean(&detail),
                    shown: None,
                });
                self.show_ask();
            }
            Event::RaceEnded { race, winner } => self.race_ended(race, winner),
            Event::Diff { step, whole, text } => {
                if self.diffs.len() > 300 {
                    self.diffs.clear();
                    self.asked.clear();
                }
                self.diffs.insert((step, whole), Rc::new(parse(&text)));
                if self.side_step() == Some(step) && self.whole == whole {
                    self.sweep_diff();
                }
            }
            Event::ApplyPlanned { step, plan } => {
                if let Some(Overlay::Apply {
                    step: s, plan: p, ..
                }) = &mut self.overlay
                    && *s == step
                {
                    *p = Some(plan);
                    self.open_panel();
                }
            }
            Event::Applied { step, id, files } => {
                // The engine gives no id when there was nothing to copy, so there is nothing to take back either.
                if !id.is_empty() {
                    self.applied = Some((step, id, files));
                }
                if matches!(self.overlay, Some(Overlay::Apply { .. })) {
                    self.close_panel();
                }
                let s = if files == 1 { "" } else { "s" };
                self.say(
                    format!(
                        "{files} file{s} copied to {}. u puts them back",
                        self.project
                    ),
                    Tone::Good,
                );
            }
            Event::Unapplied { .. } => {
                self.applied = None;
                self.say(format!("{} is as it was before", self.project), Tone::Good);
            }
            Event::Error { run, text } => {
                let text = one_line(&text);
                if let Some(Overlay::Apply { error, sent, .. }) = &mut self.overlay
                    && run.is_none()
                {
                    (*error, *sent) = (Some(text), false);
                    return;
                }
                if run.is_none()
                    && let Some((prompt, armed)) = self.sent.take()
                    && self.editor.is_empty()
                {
                    self.editor.set(&prompt);
                    self.armed = armed;
                }
                self.say(text, Tone::Bad);
            }
            _ => {}
        }
    }

    fn run_started(&mut self, id: RunId, from: StepId, race: Option<u32>, lane: u32) {
        let run = Run {
            id,
            race,
            lane,
            from,
            last: from,
            state: RunState::Thinking,
            note: String::new(),
            text: String::new(),
            chars: 0,
            shown: 0.0,
            thinking: String::new(),
            tools: vec![],
            cleaners: Default::default(),
            since: self.now,
            ended: None,
            activity: 0.6,
        };
        self.runs.insert(id, run);
        let here = match self.at {
            At::Step(s) => s == from || self.tree.get(from).and_then(|f| f.parent) == Some(s),
            At::Live(_) => false,
        };
        let mut follow = self.sent.is_some() || here;
        if let Some(n) = race {
            let first = !self.races.contains_key(&n);
            let (text, armed) = self.sent.clone().unwrap_or_default();
            let entry = self.races.entry(n).or_insert_with(|| Race {
                from,
                runs: vec![],
                check: armed.and_then(|a| a.check),
                text: one_line(&text),
                over: None,
                winner: None,
            });
            entry.runs.push(id);
            follow &= first;
            if follow {
                self.view = View::Race(n);
            }
        } else if follow {
            self.view = View::Talk;
        }
        if follow {
            self.sent = None;
            self.main = At::Live(id);
            self.select(At::Live(id));
        } else {
            self.layout();
        }
    }

    fn run_changed(&mut self, id: RunId, state: RunState, note: String) {
        let now = self.now;
        let Some(r) = self.runs.get_mut(&id) else {
            return;
        };
        let was = r.active();
        (r.state, r.note) = (state, one_line(&note));
        if r.active() {
            r.ended = None;
            return;
        }
        r.ended.get_or_insert(now);
        let last = r.last;
        // Left-over live text of a run that broke off stays readable, but nothing is still running in it.
        r.tools.iter_mut().for_each(|t| {
            t.ended.get_or_insert(false);
        });
        self.asks.retain(|a| a.run != id);
        self.show_ask();
        if !was {
            return;
        }
        for at in [&mut self.at, &mut self.main] {
            if *at == At::Live(id) {
                *at = At::Step(last);
            }
        }
        self.live_cells.remove(&id);
        if state == (RunState::Done { passed: Some(true) })
            && let Some(c) = self.cells.get_mut(last as usize)
        {
            c.pulse = Some(now);
            self.moving(PULSE);
        }
        self.layout();
        if let Some((_, text)) = self.queued.take_if(|q| q.0 == id) {
            if matches!(state, RunState::Done { .. }) {
                self.sent = Some((text.clone(), None));
                self.outbox.push(Command::Prompt { at: last, text });
            } else if self.editor.is_empty() {
                self.editor.set(&text);
            }
        }
        self.settle_diff();
    }

    fn step_added(&mut self, mut step: Step) {
        clean_step(&mut step);
        let (id, run) = (step.id, step.run);
        let parent = step.parent.unwrap_or(ROOT);
        let first_child = self.tree.children(parent).next().is_none();
        let kind = step.kind;
        self.tree.steps.push(step);
        let mut follow = self.at == At::Step(parent)
            && (self.sent.is_some() || (kind == StepKind::User && first_child))
            && kind == StepKind::User;
        let born = self.live_cells.get(&run).map(|c| c.lane.get(self.now));
        if let Some(r) = self.runs.get_mut(&run) {
            follow |= !r.active() && self.at == At::Step(r.last) && r.last == parent;
            r.last = id;
            r.text.clear();
            r.thinking.clear();
            r.tools.clear();
            r.cleaners = Default::default();
            (r.chars, r.shown) = (0, 0.0);
        }
        if follow {
            (self.at, self.main) = (At::Step(id), At::Step(id));
        }
        self.layout();
        if let Some(lane) = born {
            let to = self.lanes.lane[id as usize] as f32;
            self.cells[id as usize].lane = Ease::at(lane);
            let dur = self.moving(LANE);
            self.cells[id as usize].lane.go(to, self.now, dur);
        }
        self.cells[id as usize].born = Some(self.now);
        self.moving(BORN);
        self.settle_diff();
    }

    fn race_ended(&mut self, race: u32, winner: Option<StepId>) {
        let Some(r) = self.races.get_mut(&race) else {
            return;
        };
        (r.over, r.winner) = (Some(self.now), winner);
        let runs = r.runs.clone();
        let here = self.run_at().is_some_and(|id| runs.contains(&id));
        let lane = winner
            .and_then(|w| self.runs.values().find(|r| r.last == w))
            .map(|r| r.lane + 1);
        match (winner, lane) {
            (Some(w), lane) if (w as usize) < self.tree.steps.len() => {
                if here {
                    self.main = At::Step(w);
                    self.select(At::Step(w));
                }
                self.cells[w as usize].pulse = Some(self.now);
                self.moving(PULSE);
                self.say(
                    lane.map_or("Race over".into(), |l| {
                        format!("Lane {l} wins. a reviews it")
                    }),
                    Tone::Good,
                );
            }
            _ => self.say("No lane passed the check", Tone::Bad),
        }
    }

    // ------------------------------------------------------------ the playhead

    /// The step the playhead builds on.
    pub fn anchor(&self) -> StepId {
        match self.at {
            At::Step(s) => s,
            At::Live(r) => self.runs.get(&r).map_or(ROOT, |r| r.last),
        }
    }

    /// The run being looked at, live or finished.
    pub fn run_at(&self) -> Option<RunId> {
        match self.at {
            At::Live(r) => Some(r),
            At::Step(s) => self
                .tree
                .get(s)
                .map(|s| s.run)
                .filter(|r| self.runs.contains_key(r)),
        }
    }

    pub(crate) fn live(&self) -> impl Iterator<Item = &Run> {
        self.runs.values().filter(|r| r.active())
    }

    pub(crate) fn index(&self, at: At) -> Option<usize> {
        match at {
            At::Step(s) => Some(s as usize).filter(|&s| s < self.tree.steps.len()),
            At::Live(id) => self
                .live()
                .position(|r| r.id == id)
                .map(|i| self.tree.steps.len() + i),
        }
    }

    pub(crate) fn item(&self, index: usize) -> At {
        let steps = self.tree.steps.len();
        match index.checked_sub(steps).and_then(|i| self.live().nth(i)) {
            Some(r) => At::Live(r.id),
            None => At::Step(index as StepId),
        }
    }

    /// Move the playhead, with everything that follows it.
    pub fn select(&mut self, at: At) {
        if self.index(at).is_none() {
            return;
        }
        if at != self.at {
            let place = |s: &Self, at| {
                s.index(at)
                    .and_then(|i| Some((*s.lanes.depth.get(i)?, s.lanes.lane[i])))
            };
            let forward = place(self, at) >= place(self, self.at);
            self.at = at;
            if self.transition.is_none() && !self.reduced {
                self.transition = Some(Transition {
                    forward,
                    start: self.now,
                    old: self.shot.clone(),
                });
                self.moving(DISSOLVE);
            }
            (self.talk_scroll, self.side_scroll, self.file) = (0, 0, 0);
            self.diff_fx = None;
        }
        self.layout();
        self.settle_diff();
    }

    /// Place every cell again and let whatever changed ease to its new spot.
    fn layout(&mut self) {
        let steps = self.tree.steps.len();
        let mut parents: Vec<_> = self
            .tree
            .steps
            .iter()
            .map(|s| s.parent.map(|p| p as usize))
            .collect();
        parents.extend(self.live().map(|r| Some(r.last as usize)));
        self.lanes = place(&parents, self.index(self.main).unwrap_or(0));

        let here = self.index(self.at).unwrap_or(0);
        let mut lit = vec![0.3f32; parents.len()];
        let racing: HashSet<RunId> = self
            .races
            .values()
            .filter(|r| r.over.is_none())
            .flat_map(|r| r.runs.iter().copied())
            .collect();
        for i in 0..lit.len() {
            let run = match self.item(i) {
                At::Step(s) => self.tree.steps[s as usize].run,
                At::Live(r) => r,
            };
            let ahead = parents[i].is_some_and(|p| p == here || lit.get(p) == Some(&0.55));
            if i > here && ahead && self.lanes.lane[i] == self.lanes.lane[here] {
                lit[i] = 0.55;
            } else if racing.contains(&run) {
                lit[i] = 0.75;
            }
        }
        let mut at = Some(here);
        while let Some(i) = at.filter(|&i| i < lit.len()) {
            lit[i] = 1.0;
            at = parents[i].filter(|&p| p < i);
        }

        let now = self.now;
        let dur = if self.reduced { Duration::ZERO } else { LANE };
        let mut moved = false;
        let ids: Vec<_> = (steps..parents.len()).map(|i| self.item(i)).collect();
        for i in 0..parents.len() {
            let fresh = Cell {
                lane: Ease::at(self.lanes.lane[i] as f32),
                lit: Ease::at(lit[i]),
                born: None,
                pulse: None,
            };
            let cell = match i.checked_sub(steps).map(|k| ids[k]) {
                Some(At::Live(r)) => self.live_cells.entry(r).or_insert(fresh),
                _ => {
                    if self.cells.len() <= i {
                        self.cells.push(fresh);
                    }
                    &mut self.cells[i]
                }
            };
            moved |= cell.lane.go(self.lanes.lane[i] as f32, now, dur);
            moved |= cell.lit.go(lit[i], now, dur);
        }
        let x = self.lanes.depth.get(here).map_or(1, |d| d + 1) as f32;
        moved |= self.head.go(x, now, dur.min(HEAD));
        if self.tail.go(x, now, dur.min(TAIL)) {
            self.moving(TAIL);
        }
        moved |= self.count.go(self.anchor() as f32, now, dur.min(HEAD));
        if moved {
            self.moving(LANE);
        }
    }

    pub(crate) fn back(&mut self) {
        let to = match self.at {
            At::Live(_) => Some(self.anchor()),
            At::Step(s) => self.tree.get(s).and_then(|s| s.parent),
        };
        if let Some(to) = to {
            self.ahead.insert(to, self.at);
            self.select(At::Step(to));
        }
    }

    pub(crate) fn next_of(&self, at: At) -> Option<At> {
        let At::Step(s) = at else { return None };
        if let Some(&a) = self.ahead.get(&s)
            && self.index(a).is_some()
            && (a != At::Step(s))
        {
            return Some(a);
        }
        let steps = self.tree.children(s).map(|c| At::Step(c.id));
        let live = self.live().filter(|r| r.last == s).map(|r| At::Live(r.id));
        steps
            .chain(live)
            .min_by_key(|&a| self.index(a).map_or(usize::MAX, |i| self.lanes.lane[i]))
    }

    pub(crate) fn forward(&mut self) {
        if let Some(to) = self.next_of(self.at) {
            self.select(to);
        }
    }

    pub(crate) fn go_to_start(&mut self) {
        let path = self.tree.path(self.anchor());
        for w in path.windows(2) {
            self.ahead.insert(w[0], At::Step(w[1]));
        }
        if let At::Live(_) = self.at {
            self.ahead.insert(self.anchor(), self.at);
        }
        self.select(At::Step(ROOT));
    }

    pub(crate) fn go_to_end(&mut self) {
        let mut at = self.at;
        for _ in 0..=self.lanes.length {
            match self.next_of(at) {
                Some(n) => at = n,
                None => break,
            }
        }
        self.select(at);
    }

    /// To the nearest step on the next track up or down.
    pub(crate) fn change_lane(&mut self, down: bool) {
        let Some(here) = self.index(self.at) else {
            return;
        };
        let (lane, depth) = (self.lanes.lane[here], self.lanes.depth[here]);
        let best = (0..self.lanes.lane.len())
            .filter(|&i| {
                if down {
                    self.lanes.lane[i] > lane
                } else {
                    self.lanes.lane[i] < lane
                }
            })
            .min_by_key(|&i| {
                let d = self.lanes.depth[i];
                (
                    self.lanes.lane[i].abs_diff(lane),
                    d.abs_diff(depth),
                    d > depth,
                )
            });
        if let Some(i) = best {
            self.select(self.item(i));
        }
    }

    /// Whether a prompt here would branch off rather than carry on.
    pub(crate) fn forks(&self) -> bool {
        matches!(self.at, At::Step(s) if self.tree.children(s).next().is_some()
            || self.live().any(|r| r.last == s))
    }

    // ------------------------------------------------------------ files

    /// The step whose changes the side pane shows.
    pub fn side_step(&self) -> Option<StepId> {
        let here = self.anchor();
        match self.at {
            At::Step(_) if !self.whole => Some(here),
            // While a run is busy, the last thing it changed says more than an empty pane.
            _ => self
                .tree
                .path(here)
                .into_iter()
                .rev()
                .find(|&s| !self.tree.steps[s as usize].changes.is_empty()),
        }
        .filter(|&s| self.tree.get(s).is_some())
    }

    pub(crate) fn settle_diff(&mut self) {
        self.want_diff = Some(self.now + if self.reduced { Duration::ZERO } else { ms(70) });
        self.dirty = true;
    }

    fn ask_for_diff(&mut self) {
        let Some(step) = self.side_step() else { return };
        let s = &self.tree.steps[step as usize];
        if s.layer.is_some() && !s.changes.is_empty() {
            self.ask_diff(step, self.whole);
        }
    }

    pub(crate) fn ask_diff(&mut self, step: StepId, whole: bool) {
        if self.asked.insert((step, whole)) {
            self.outbox.push(Command::Diff { step, whole });
        }
    }

    /// The nearest step at or before the playhead that has files of its own.
    pub(crate) fn layer_step(&self) -> Option<StepId> {
        let path = self.tree.path(self.anchor());
        path.into_iter()
            .rev()
            .find(|&s| self.tree.steps[s as usize].layer.is_some())
    }

    pub(crate) fn show_ask(&mut self) {
        let now = self.now;
        if let Some(q) = self.asks.front_mut()
            && q.shown.is_none()
        {
            q.shown = Some(now);
            self.moving(ms(200));
        }
    }

    // ------------------------------------------------------------ effects

    fn sweep_diff(&mut self) {
        if !self.reduced {
            let ground = self.theme.ground;
            self.diff_fx = Some(tachyonfx::fx::sweep_in(
                tachyonfx::Motion::LeftToRight,
                18,
                4,
                ground,
                (
                    tachyonfx::Duration::from_millis(280),
                    tachyonfx::Interpolation::QuadOut,
                ),
            ));
            self.moving(ms(320));
        }
    }

    pub(crate) fn open_panel(&mut self) {
        if !self.reduced {
            let ground = self.theme.ground;
            self.panel_fx = Some(tachyonfx::fx::sweep_in(
                tachyonfx::Motion::UpToDown,
                10,
                0,
                ground,
                (
                    tachyonfx::Duration::from_millis(220),
                    tachyonfx::Interpolation::QuadOut,
                ),
            ));
        }
        self.moving(ms(260));
    }

    pub(crate) fn close_panel(&mut self) {
        self.overlay = None;
        self.opened_by = None;
        self.panel_fx = None;
        if !self.reduced {
            self.transition = Some(Transition {
                forward: false,
                start: self.now,
                old: self.shot.clone(),
            });
        }
        self.moving(DISSOLVE);
    }

    pub(crate) fn since(&self, start: Option<Duration>, dur: Duration) -> f32 {
        match start {
            Some(s) if !self.reduced => progress(self.now, s, dur),
            _ => 1.0,
        }
    }

    pub(crate) fn expanded(&self, call: &str) -> bool {
        self.expand_all != self.toggled.contains(call)
    }
}

fn keep_tail(s: &mut String) {
    if s.len() > LIVE_TAIL * 2 {
        let mut cut = s.len() - LIVE_TAIL;
        while !s.is_char_boundary(cut) {
            cut += 1;
        }
        s.drain(..cut);
    }
}

fn clean_step(s: &mut Step) {
    s.title = one_line(&s.title);
    for m in &mut s.messages {
        match m {
            Message::User { text }
            | Message::Assistant { text, .. }
            | Message::Tool { output: text, .. } => *text = clean(text),
        }
    }
}

fn home_short(p: &Path) -> String {
    let short = std::env::var_os("HOME")
        .and_then(|h| p.strip_prefix(h).ok().map(|r| format!("~/{}", r.display())));
    one_line(&short.unwrap_or_else(|| p.display().to_string()))
}
