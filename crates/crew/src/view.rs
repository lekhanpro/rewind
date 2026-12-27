//! What the user looks at, and what keys and the mouse do. Nothing here changes the crew: wishes go out as
//! [`Request`]s.

use crate::{
    draw::{self, Hit, Hits},
    list::{self, Key, Row},
    request::{Reply, Request, Target},
    state::{Agent, AgentId, Ask, Crew, Item, Job, JobId, Kind, State},
    theme::Theme,
    time::Rewind,
};
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
};
use std::collections::HashMap;

/// A question that has only just come up is not answered by a key that was meant for something else.
const ARM: u64 = 400;
/// From this width on the list and the chosen agent stand side by side.
pub(crate) const SPLIT: u16 = 110;

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Ease {
    from: f32,
    pub to: f32,
    start: u64,
    dur: u64,
}

impl Ease {
    pub fn get(&self, now: u64) -> f32 {
        let t = if self.dur == 0 {
            1.0
        } else {
            (now.saturating_sub(self.start) as f32 / self.dur as f32).min(1.0)
        };
        self.from + (self.to - self.from) * (1.0 - (1.0 - t).powi(3))
    }
    fn go(&mut self, to: f32, now: u64, dur: u64) {
        if self.to != to {
            *self = Ease {
                from: self.get(now),
                to,
                start: now,
                dur,
            };
        }
    }
    fn moves(&self, now: u64) -> bool {
        self.from != self.to && now < self.start + self.dur
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Confirm {
    Stop(JobId),
    Rewind(Rewind),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum For {
    Agent(AgentId),
    Question(u64),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Draft {
    pub to: For,
    pub text: String,
    /// In bytes.
    pub at: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pair {
    pub a: AgentId,
    pub b: AgentId,
    /// The other one is still being chosen.
    pub picking: bool,
    /// Which of the two the keys mean.
    pub right: bool,
}

#[derive(Clone, Debug)]
pub struct View {
    pub theme: Theme,
    /// No motion at all.
    pub still: bool,
    /// The program around can put a whole workflow back to an earlier moment. Off, one agent can still be opened there.
    pub rewinds: bool,
    /// How much room a character takes. None: there are only words.
    pub seat: Option<(u16, u16)>,
    pub(crate) chosen: Option<Key>,
    /// The chosen agent has the whole screen.
    pub(crate) open: bool,
    /// Its changes instead of its words.
    pub(crate) diff: bool,
    /// The moment looked at, while going through time.
    pub(crate) time: Option<u64>,
    pub(crate) pair: Option<Pair>,
    pub(crate) draft: Option<Draft>,
    pub(crate) confirm: Option<Confirm>,
    pub(crate) find: Option<String>,
    /// The search is being typed.
    pub(crate) finding: bool,
    pub(crate) folds: HashMap<Key, bool>,
    /// How far a long question was read, in pages. 0: only its first lines are shown.
    pub(crate) part: usize,
    /// The answers marked so far, where more than one is allowed.
    pub(crate) marks: Vec<usize>,
    /// Which of the waiting things is shown.
    pub(crate) front: usize,
    front_key: Option<(u8, u64)>,
    front_since: u64,
    /// The first row of the list in view.
    pub(crate) list_top: usize,
    /// Lines above the end; for a diff and an overview, below the start.
    pub(crate) scroll: usize,
    pub(crate) hover: Option<(u16, u16)>,
    pub(crate) was: Option<Key>,
    pub(crate) moved: u64,
    pub(crate) band: Ease,
    pub(crate) score: Ease,
    hits: Hits,
    dragging: bool,
}

impl View {
    pub fn new(theme: Theme) -> Self {
        View {
            theme,
            still: false,
            rewinds: false,
            seat: None,
            chosen: None,
            open: false,
            diff: false,
            time: None,
            pair: None,
            draft: None,
            confirm: None,
            find: None,
            finding: false,
            folds: HashMap::new(),
            part: 0,
            marks: vec![],
            front: 0,
            front_key: None,
            front_since: 0,
            list_top: 0,
            scroll: 0,
            hover: None,
            was: None,
            moved: 0,
            band: Ease::default(),
            score: Ease::default(),
            hits: Hits::default(),
            dragging: false,
        }
    }

    /// Open the view at this agent.
    pub fn choose(&mut self, agent: AgentId) {
        self.chosen = Some(Key::Agent(agent));
        (self.scroll, self.diff, self.time, self.pair) = (0, false, None, None);
    }

    /// The agent the keys are about, if one is chosen.
    pub fn agent(&self) -> Option<AgentId> {
        match (self.pair, self.chosen) {
            (Some(p), _) => Some(if p.right { p.b } else { p.a }),
            (_, Some(Key::Agent(a))) => Some(a),
            _ => None,
        }
    }

    pub(crate) fn front<'a>(&self, crew: &'a Crew) -> Option<Item<'a>> {
        crew.waiting().nth(self.front)
    }

    /// The job that the keys and the score are about.
    pub(crate) fn job(&self, crew: &Crew) -> Option<JobId> {
        match self.chosen {
            Some(Key::Job(j) | Key::Phase(j, _) | Key::Done(j, _) | Key::Planned(j, _)) => Some(j),
            Some(Key::Agent(a)) => crew.agent(a).map(|a| a.job),
            _ => None,
        }
        .or(crew.jobs.last().map(|j| j.id))
    }

    /// Draw one frame. `now` is in milliseconds since the epoch. Returns where the text cursor belongs.
    pub fn draw(
        &mut self,
        crew: &Crew,
        area: Rect,
        buf: &mut Buffer,
        now: u64,
    ) -> Option<Position> {
        self.prepare(crew, area, now);
        self.hits = draw::paint(crew, self, area, buf, now);
        self.list_top = self.hits.list_top;
        self.scroll = self.scroll.min(self.hits.most_scroll);
        self.hits.cursor
    }

    /// Where the characters of the leads belong, as of the last frame.
    pub fn seats(&self) -> &[(AgentId, Rect)] {
        &self.hits.seats
    }

    /// How long nothing will change by itself, in milliseconds. None: until the next event or key.
    pub fn next_frame(&self, crew: &Crew, now: u64) -> Option<u64> {
        let motion =
            self.band.moves(now) || self.score.moves(now) || now < self.moved + draw::SLIDE;
        if motion && !self.still {
            return Some(16);
        }
        // Only what is at work breathes; for the rest a clock is enough.
        let busy = crew
            .agents
            .iter()
            .any(|a| matches!(a.state, State::Thinking | State::Working));
        if busy && !self.still && self.time.is_none() {
            return Some(66);
        }
        let ticks = crew.waiting().next().is_some() || crew.jobs.iter().any(|j| !j.state.over());
        ticks.then(|| 1000 - now % 1000)
    }

    /// Everything that follows from what has happened since the last frame.
    fn prepare(&mut self, crew: &Crew, area: Rect, now: u64) {
        if self.chosen.is_none_or(|k| !k.exists(crew)) {
            let first = crew.waiting().find_map(|i| match i {
                Item::Question(q) => Some(Key::Agent(q.agent)),
                Item::Failed(a) | Item::Answered(a) => Some(Key::Agent(a.id)),
                Item::Ended(_) => None,
            });
            let busy = || {
                crew.agents
                    .iter()
                    .rfind(|a| a.state.active() && a.parent.is_none())
                    .map(|a| Key::Agent(a.id))
            };
            let job = || crew.jobs.last().map(|j| Key::Job(j.id));
            self.chosen = first.or_else(busy).or_else(job);
            (self.was, self.moved) = (self.chosen, 0);
        }
        // The front stays the same thing when others come or go.
        let place = crew.waiting().position(|i| Some(i.key()) == self.front_key);
        self.front =
            place.unwrap_or_else(|| self.front.min(crew.waiting().count().saturating_sub(1)));
        let key = self.front(crew).map(|i| i.key());
        if key != self.front_key {
            (self.front_key, self.front_since, self.part) = (key, now, 0);
            self.marks.clear();
        }
        if let Some(Draft {
            to: For::Question(id),
            ..
        }) = self.draft
            && !crew.questions.iter().any(|q| q.id == id)
        {
            self.draft = None;
        }
        if self
            .pair
            .is_some_and(|p| crew.agent(p.a).is_none() || crew.agent(p.b).is_none())
        {
            self.pair = None;
        }
        let long = |ms| if self.still { 0 } else { ms };
        let height = draw::inbox::height(crew, self, area);
        self.band.go(height as f32, now, long(200));
        self.score
            .go(self.time.is_some() as u8 as f32, now, long(260));
    }

    // ------------------------------------------------------------ keys

    pub fn key(&mut self, crew: &Crew, key: KeyEvent, now: u64) -> Vec<Request> {
        if key.kind == KeyEventKind::Release {
            return vec![];
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if self.draft.is_some() {
            return self.write(crew, key.code, ctrl);
        }
        if self.finding {
            return self.search(key.code);
        }
        if ctrl || key.modifiers.contains(KeyModifiers::ALT) {
            return vec![];
        }
        self.press(crew, key.code, now)
    }

    pub fn paste(&mut self, text: &str) {
        let text = crate::text::clean(text);
        if let Some(d) = &mut self.draft {
            d.text.insert_str(d.at, &text);
            d.at += text.len();
        } else if let (true, Some(f)) = (self.finding, &mut self.find) {
            f.push_str(&text.replace('\n', " "));
        }
    }

    fn press(&mut self, crew: &Crew, code: KeyCode, now: u64) -> Vec<Request> {
        if let Some(c) = self.confirm.clone() {
            match code {
                KeyCode::Char('y') | KeyCode::Enter => {
                    (self.confirm, self.time) = (None, None);
                    return vec![match c {
                        Confirm::Stop(j) => Request::Stop(Target::Job(j)),
                        Confirm::Rewind(r) => Request::Rewind(r),
                    }];
                }
                KeyCode::Char('n') | KeyCode::Esc => self.confirm = None,
                _ => {}
            }
            return vec![];
        }
        match code {
            KeyCode::Esc | KeyCode::Char('q') => return self.back(),
            KeyCode::Char('/') => (self.find, self.finding) = (Some(String::new()), true),
            _ if self.pair.is_some() => return self.pair_key(crew, code),
            KeyCode::Left => self.go(crew, -1, now),
            KeyCode::Right => self.go(crew, 1, now),
            KeyCode::Home if self.time.is_some() => {
                self.time = self
                    .job(crew)
                    .and_then(|j| crew.moments(j).first().copied())
            }
            KeyCode::End if self.time.is_some() => self.time = None,
            KeyCode::Up if self.open => self.roll(1),
            KeyCode::Down if self.open => self.roll(-1),
            KeyCode::Up | KeyCode::Char('k') => self.step(crew, -1, now),
            KeyCode::Down | KeyCode::Char('j') => self.step(crew, 1, now),
            KeyCode::PageUp => self.roll(self.hits.pane.height.max(4) as isize - 2),
            KeyCode::PageDown => self.roll(2 - self.hits.pane.height.max(4) as isize),
            KeyCode::Tab if self.time.is_none() => self.next_front(crew, 1, now),
            KeyCode::BackTab if self.time.is_none() => self.next_front(crew, -1, now),
            KeyCode::Enter if self.time.is_some() => return self.go_back(crew),
            KeyCode::Enter if !self.marks.is_empty() => return self.send_marks(crew),
            KeyCode::Enter => self.enter(),
            KeyCode::Char('o') => {
                if let Some(a) = self.agent().and_then(|a| crew.agent(a)) {
                    let step = match self.time {
                        Some(t) => a
                            .steps
                            .iter()
                            .rev()
                            .filter(|s| s.at <= t)
                            .find_map(|s| s.step),
                        None => a.last_step(),
                    };
                    return vec![Request::Open { agent: a.id, step }];
                }
            }
            // The past can be looked at, not changed.
            _ if self.time.is_some() => {}
            KeyCode::Char(c @ ('y' | 'n' | 'i' | '1'..='9')) => return self.answer(crew, c, now),
            KeyCode::Char(c) => return self.command(crew, c),
            _ => {}
        }
        vec![]
    }

    /// One thing at a time, the newest first.
    fn back(&mut self) -> Vec<Request> {
        let undone = self.pair.take().is_some() || self.time.take().is_some();
        if undone {
        } else if !self.marks.is_empty() {
            self.marks.clear();
        } else if self.diff || self.open {
            // The changes were opened last.
            self.open &= self.diff;
            (self.diff, self.scroll) = (false, 0);
        } else if self.find.take().is_none() {
            return vec![Request::Close];
        }
        vec![]
    }

    fn command(&mut self, crew: &Crew, c: char) -> Vec<Request> {
        let agent = self.agent().and_then(|a| crew.agent(a));
        let Some(job) = self.job(crew).and_then(|j| crew.job(j)) else {
            return vec![];
        };
        let flow = job.kind == Kind::Workflow;
        match (c, agent) {
            ('s', Some(a)) if a.state != State::Planned => {
                self.draft = Some(Draft {
                    to: For::Agent(a.id),
                    text: String::new(),
                    at: 0,
                });
            }
            ('d', Some(a)) if self.diff || !a.files.is_empty() => {
                (self.diff, self.scroll) = (!self.diff, 0);
                if self.diff && a.diff.is_none() {
                    return vec![Request::Diff(a.id)];
                }
            }
            ('x', Some(a)) if a.state.active() || a.state == State::Paused => {
                return vec![Request::Stop(Target::Agent(a.id))];
            }
            ('x', None) if !job.state.over() => self.confirm = Some(Confirm::Stop(job.id)),
            ('p', _) if flow && (job.state == State::Paused || job.can_go_on()) => {
                return vec![Request::Resume(Target::Job(job.id))];
            }
            ('p', _) if flow && !job.state.over() => {
                return vec![Request::Pause(Target::Job(job.id))];
            }
            ('r', _) if job.can_go_on() => return vec![Request::Resume(Target::Job(job.id))],
            ('r', _) => {
                return again(crew, job, agent)
                    .map(Request::Retry)
                    .into_iter()
                    .collect();
            }
            ('c', Some(a)) => {
                if let Some(b) = other(crew, a.id, a.id, 1) {
                    self.pair = Some(Pair {
                        a: a.id,
                        b,
                        picking: true,
                        right: true,
                    });
                }
            }
            ('a', Some(a)) if job.kind == Kind::Race && a.state.good() && !a.kept => {
                return vec![Request::Keep(a.id)];
            }
            _ => {}
        }
        vec![]
    }

    fn pair_key(&mut self, crew: &Crew, code: KeyCode) -> Vec<Request> {
        let Some(p) = &mut self.pair else {
            return vec![];
        };
        if p.picking {
            match code {
                KeyCode::Up | KeyCode::Left => p.b = other(crew, p.a, p.b, -1).unwrap_or(p.b),
                KeyCode::Down | KeyCode::Right => p.b = other(crew, p.a, p.b, 1).unwrap_or(p.b),
                KeyCode::Enter => {
                    (p.picking, p.right) = (false, false);
                    self.scroll = 0;
                    let ask = |id| {
                        crew.agent(id)
                            .is_some_and(|a| a.diff.is_none() && !a.files.is_empty())
                    };
                    return [p.a, p.b]
                        .into_iter()
                        .filter(|&a| ask(a))
                        .map(Request::Diff)
                        .collect();
                }
                _ => {}
            }
            return vec![];
        }
        match code {
            KeyCode::Left => p.right = false,
            KeyCode::Right | KeyCode::Tab => p.right = true,
            KeyCode::Up => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::Down => self.scroll += 1,
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(10),
            KeyCode::PageDown => self.scroll += 10,
            KeyCode::Char(c @ ('a' | 's')) => {
                let out = self.command(crew, c);
                if !out.is_empty() {
                    self.pair = None;
                }
                return out;
            }
            _ => {}
        }
        vec![]
    }

    /// One of the keys that belong to the thing on top of the inbox.
    fn answer(&mut self, crew: &Crew, c: char, now: u64) -> Vec<Request> {
        let Some(item) = self.front(crew) else {
            return vec![];
        };
        if now < self.front_since + ARM {
            return vec![];
        }
        match (item, c) {
            (Item::Question(q), _) => {
                // What was not shown cannot be allowed.
                if self.hits.cut && c != 'n' {
                    self.part += 1;
                    return vec![];
                }
                let reply = match (&q.ask, c) {
                    (Ask::YesNo, 'y') => Reply::Yes,
                    (_, 'n') => Reply::No,
                    (Ask::Choose(all), '1'..='9') => {
                        let i = c as usize - '1' as usize;
                        if i >= all.list.len() {
                            return vec![];
                        }
                        if all.several {
                            match self.marks.iter().position(|m| *m == i) {
                                Some(at) => drop(self.marks.remove(at)),
                                None => self.marks.push(i),
                            }
                            return vec![];
                        }
                        Reply::Choice(i)
                    }
                    (Ask::Choose(all), 'i') if !all.typed => return vec![],
                    (_, 'i') => {
                        self.draft = Some(Draft {
                            to: For::Question(q.id),
                            text: String::new(),
                            at: 0,
                        });
                        return vec![];
                    }
                    _ => return vec![],
                };
                vec![Request::Answer {
                    question: q.id,
                    reply,
                }]
            }
            (Item::Failed(a) | Item::Answered(a), 'n') => {
                vec![Request::Seen(Target::Agent(a.id))]
            }
            (Item::Answered(a), 'y') => {
                self.pick(Key::Agent(a.id), now);
                vec![Request::Seen(Target::Agent(a.id))]
            }
            (Item::Ended(j), 'y') if j.can_go_on() => {
                vec![Request::Resume(Target::Job(j.id))]
            }
            (Item::Ended(j), 'y') if j.kind == Kind::Race => {
                j.winner.map(Request::Keep).into_iter().collect()
            }
            (Item::Ended(j), 'y') => {
                self.chosen = Some(Key::Job(j.id));
                vec![Request::Seen(Target::Job(j.id))]
            }
            (Item::Ended(j), 'n') => vec![Request::Seen(Target::Job(j.id))],
            _ => vec![],
        }
    }

    fn send_marks(&mut self, crew: &Crew) -> Vec<Request> {
        let Some(Item::Question(q)) = self.front(crew) else {
            return vec![];
        };
        let mut all = std::mem::take(&mut self.marks);
        all.sort_unstable();
        vec![Request::Answer {
            question: q.id,
            reply: Reply::Several(all),
        }]
    }

    /// An answer from the strip, where the first thing is shown and nothing may be cut off.
    pub(crate) fn quick(
        &mut self,
        crew: &Crew,
        c: char,
        now: u64,
        width: u16,
    ) -> Option<Vec<Request>> {
        let item = crew.waiting().next()?;
        if now < item.since() + ARM || !draw::fits_strip(crew, &item, width) {
            return Some(vec![]);
        }
        (self.front, self.front_key, self.front_since) = (0, Some(item.key()), 0);
        self.hits.cut = false;
        Some(self.answer(crew, c, now))
    }

    fn next_front(&mut self, crew: &Crew, by: isize, now: u64) {
        let n = crew.waiting().count();
        if n == 0 {
            return;
        }
        // The first press goes to the thing that is shown.
        let key = |v: &Self| match v.front(crew) {
            Some(Item::Question(q)) => Some(Key::Agent(q.agent)),
            Some(Item::Failed(a) | Item::Answered(a)) => Some(Key::Agent(a.id)),
            Some(Item::Ended(j)) => Some(Key::Job(j.id)),
            None => None,
        };
        if key(self) == self.chosen {
            self.front = (self.front as isize + by).rem_euclid(n as isize) as usize;
            self.front_key = self.front(crew).map(|i| i.key());
            (self.front_since, self.part) = (now, 0);
            self.marks.clear();
        }
        if let Some(k) = key(self) {
            self.pick(k, now);
        }
    }

    fn enter(&mut self) {
        match self.chosen {
            Some(k @ (Key::Done(..) | Key::Planned(..) | Key::Phase(..) | Key::Earlier)) => {
                let open = self.folds.entry(k).or_default();
                *open = !*open;
            }
            Some(_) => (self.open, self.scroll) = (!self.open, 0),
            None => {}
        }
    }

    pub(crate) fn pick(&mut self, k: Key, now: u64) {
        if self.chosen != Some(k) {
            (self.was, self.chosen, self.moved) = (self.chosen, Some(k), now);
            (self.scroll, self.diff) = (0, false);
        }
    }

    fn step(&mut self, crew: &Crew, by: isize, now: u64) {
        let keys: Vec<Key> = list::rows(crew, self, now)
            .iter()
            .filter_map(Row::key)
            .collect();
        let at = keys.iter().position(|k| Some(*k) == self.chosen);
        let to = match at {
            Some(i) => i
                .saturating_add_signed(by)
                .min(keys.len().saturating_sub(1)),
            None => 0,
        };
        if let Some(&k) = keys.get(to) {
            self.pick(k, now);
        }
    }

    fn roll(&mut self, up: isize) {
        // Words are read from their end, everything else from its beginning.
        let up = if self.hits.from_end { up } else { -up };
        self.scroll = self.scroll.saturating_add_signed(up);
    }

    /// To the moment before or after, at least one column away.
    fn go(&mut self, crew: &Crew, by: isize, now: u64) {
        let Some(job) = self.job(crew).and_then(|j| crew.job(j)) else {
            return;
        };
        let (t0, t1) = crew.span(job, now);
        let here = self.time.unwrap_or(t1);
        let gap = (t1 - t0) / (self.hits.track.width.max(40) as u64);
        let all = crew.moments(job.id);
        let next = if by < 0 {
            all.iter().rev().find(|&&t| t + gap < here).copied()
        } else {
            all.iter().find(|&&t| t > here + gap).copied()
        };
        match (by < 0, next) {
            (true, Some(t)) => self.time = Some(t),
            (true, None) => self.time = self.time.or(all.first().copied()),
            (false, Some(t)) if self.time.is_some() => self.time = Some(t),
            _ => self.time = None,
        }
        self.pair = None;
        self.open = false;
    }

    /// The whole job can be put back to a moment. The engine has to know it from this session.
    pub(crate) fn puts_back(&self, crew: &Crew, job: &Job) -> bool {
        let known = job.flow.is_none() || crew.flow_number(job.id).is_some();
        self.rewinds && job.kind == Kind::Workflow && known
    }

    /// Enter, in the past.
    fn go_back(&mut self, crew: &Crew) -> Vec<Request> {
        let (Some(t), Some(job)) = (self.time, self.job(crew).and_then(|j| crew.job(j))) else {
            return vec![];
        };
        if self.puts_back(crew, job) {
            self.confirm = Some(Confirm::Rewind(crew.rewind(job.id, t)));
            return vec![];
        }
        let Some(a) = self.agent().and_then(|a| crew.agent(a)) else {
            return vec![];
        };
        let step = a
            .steps
            .iter()
            .rev()
            .filter(|s| s.at <= t)
            .find_map(|s| s.step);
        step.map(|s| Request::Open {
            agent: a.id,
            step: Some(s),
        })
        .into_iter()
        .collect()
    }

    fn search(&mut self, code: KeyCode) -> Vec<Request> {
        let Some(f) = &mut self.find else {
            return vec![];
        };
        match code {
            KeyCode::Char(c) => f.push(c),
            KeyCode::Backspace if f.is_empty() => (self.find, self.finding) = (None, false),
            KeyCode::Backspace => drop(f.pop()),
            KeyCode::Esc => (self.find, self.finding) = (None, false),
            KeyCode::Enter | KeyCode::Up | KeyCode::Down => {
                self.finding = false;
                if f.is_empty() {
                    self.find = None;
                }
            }
            _ => {}
        }
        vec![]
    }

    fn write(&mut self, crew: &Crew, code: KeyCode, ctrl: bool) -> Vec<Request> {
        let Some(d) = &mut self.draft else {
            return vec![];
        };
        let before = |d: &Draft| d.text[..d.at].chars().next_back().map_or(0, char::len_utf8);
        match code {
            KeyCode::Esc => self.draft = None,
            KeyCode::Char('u') if ctrl => {
                d.text.drain(..d.at);
                d.at = 0;
            }
            KeyCode::Char('w') if ctrl => {
                let head = d.text[..d.at].trim_end();
                let to = head.rfind(' ').map_or(0, |i| i + 1);
                d.text.drain(to..d.at);
                d.at = to;
            }
            KeyCode::Char('j') if ctrl => {
                d.text.insert(d.at, '\n');
                d.at += 1;
            }
            KeyCode::Char(_) if ctrl => {}
            KeyCode::Char(c) => {
                d.text.insert(d.at, c);
                d.at += c.len_utf8();
            }
            KeyCode::Backspace => {
                let n = before(d);
                d.text.drain(d.at - n..d.at);
                d.at -= n;
            }
            KeyCode::Left => d.at -= before(d),
            KeyCode::Right => d.at += d.text[d.at..].chars().next().map_or(0, char::len_utf8),
            KeyCode::Home => d.at = 0,
            KeyCode::End => d.at = d.text.len(),
            KeyCode::Enter if !d.text.trim().is_empty() => {
                let (to, text) = (d.to, d.text.trim().to_string());
                self.draft = None;
                return match to {
                    For::Agent(agent) => vec![Request::Say { agent, text }],
                    For::Question(question) if crew.questions.iter().any(|q| q.id == question) => {
                        vec![Request::Answer {
                            question,
                            reply: Reply::Text(text),
                        }]
                    }
                    For::Question(_) => vec![],
                };
            }
            _ => {}
        }
        vec![]
    }

    // ------------------------------------------------------------ mouse

    pub fn mouse(&mut self, crew: &Crew, m: MouseEvent, now: u64) -> Vec<Request> {
        let (x, y) = (m.column, m.row);
        self.hover = Some((x, y));
        let hit = self.hits.at(x, y);
        match m.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let up = m.kind == MouseEventKind::ScrollUp;
                if self.hits.list.contains(Position { x, y }) && self.pair.is_none() {
                    self.step(crew, if up { -1 } else { 1 }, now);
                } else {
                    self.roll(if up { 3 } else { -3 });
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                self.dragging = matches!(hit, Some(Hit::Track));
                match hit {
                    Some(Hit::Press(code)) => {
                        let typing = self.draft.is_some() || self.finding;
                        return if typing {
                            self.key(crew, code.into(), now)
                        } else {
                            self.press(crew, code, now)
                        };
                    }
                    Some(Hit::Row(k)) if Some(k) == self.chosen && self.time.is_none() => {
                        self.enter()
                    }
                    Some(Hit::Row(k)) => self.pick(k, now),
                    Some(Hit::Track) => self.drag(crew, x, now),
                    Some(Hit::Line(i)) if self.draft.is_none() => {
                        if let (Some(a), Some(place)) = (self.agent(), self.hits.places.get(i)) {
                            let text = format!("{place}: ");
                            self.draft = Some(Draft {
                                to: For::Agent(a),
                                at: text.len(),
                                text,
                            });
                        }
                    }
                    _ => {}
                }
            }
            MouseEventKind::Drag(MouseButton::Left) if self.dragging => self.drag(crew, x, now),
            MouseEventKind::Up(_) => self.dragging = false,
            _ => {}
        }
        vec![]
    }

    fn drag(&mut self, crew: &Crew, x: u16, now: u64) {
        let Some(job) = self.job(crew).and_then(|j| crew.job(j)) else {
            return;
        };
        let ((t0, t1), track) = (crew.span(job, now), self.hits.track);
        let along = (x.saturating_sub(track.x) as f64 + 0.5) / track.width.max(1) as f64;
        self.time = (along < 0.985).then(|| t0 + ((t1 - t0) as f64 * along) as u64);
    }
}

/// Whom `r` would start again: a chosen agent at work, or, once a workflow is over, those that did not finish. While it
/// is under way its script has already gone on without them.
pub(crate) fn again(crew: &Crew, job: &Job, agent: Option<&Agent>) -> Option<AgentId> {
    if job.kind != Kind::Workflow || job.can_go_on() {
        return None;
    }
    let lost = |a: &Agent| matches!(a.state, State::Failed | State::Stopped) && !a.aside;
    match agent {
        Some(a) if job.state.over() => lost(a).then_some(a.id),
        Some(a) => (a.state.active() && !a.aside).then_some(a.id),
        None if job.state.over() => crew.of(job.id).find(|a| lost(a)).map(|a| a.id),
        None => None,
    }
}

/// The next agent of the same job, for a comparison.
fn other(crew: &Crew, a: AgentId, from: AgentId, by: isize) -> Option<AgentId> {
    let job = crew.agent(a)?.job;
    let all: Vec<AgentId> = crew
        .of(job)
        .filter(|o| o.id == from || (o.id != a && o.began.is_some()))
        .map(|a| a.id)
        .collect();
    let at = all.iter().position(|&o| o == from)? as isize;
    (1..=all.len() as isize)
        .map(|n| all[(at + n * by).rem_euclid(all.len() as isize) as usize])
        .find(|&o| o != a)
}
