//! One frame. From top to bottom: what the crew is for, the one thing that waits for the user, the list with the
//! chosen agent beside it, and the keys. Every key shown is also a button.

pub(crate) mod inbox;
mod pair;
mod pane;
mod score;
mod stage;
mod strip;
mod tree;

pub(crate) use strip::fits_strip;
pub use strip::{StripKey, strip, strip_height, strip_key};

use crate::{
    list::Key,
    state::{Agent, AgentId, Ask, Crew, Item, Job, Kind, State},
    text::{Line, char_width, clock, count, fit, short, width, wrap},
    theme::{Theme, mix},
    view::{Confirm, For, SPLIT, View},
};
use crossterm::event::KeyCode;
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
    style::{Color, Modifier, Style},
};

/// How long the mark of the chosen row takes to move.
pub(crate) const SLIDE: u64 = 130;
/// Prose is never wider than this.
const COLUMN: u16 = 100;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Hit {
    Press(KeyCode),
    Row(Key),
    Track,
    /// A line of a diff, by its place in `places`.
    Line(usize),
}

/// Where things were drawn, for the mouse.
#[derive(Clone, Debug, Default)]
pub(crate) struct Hits {
    spots: Vec<(Rect, Hit)>,
    pub list: Rect,
    pub seats: Vec<(AgentId, Rect)>,
    pub pane: Rect,
    pub track: Rect,
    pub list_top: usize,
    pub most_scroll: usize,
    /// What is scrolled is read from its end.
    pub from_end: bool,
    /// The question is longer than what was shown of it.
    pub cut: bool,
    pub cursor: Option<Position>,
    /// "src/tax.rs:41", for comments.
    pub places: Vec<String>,
}

impl Hits {
    pub fn at(&self, x: u16, y: u16) -> Option<Hit> {
        self.spots
            .iter()
            .rev()
            .find(|s| s.0.contains(Position { x, y }))
            .map(|s| s.1)
    }
}

pub(crate) struct Paint<'a> {
    pub crew: &'a Crew,
    pub view: &'a View,
    pub t: Theme,
    pub buf: &'a mut Buffer,
    pub now: u64,
    pub hits: Hits,
}

pub(crate) fn rect(x: u16, y: u16, w: u16, h: u16) -> Rect {
    Rect {
        x,
        y,
        width: w,
        height: h,
    }
}

/// Write inside `area` only. Returns the column after the text.
pub(crate) fn put(
    buf: &mut Buffer,
    area: Rect,
    x: u16,
    y: u16,
    text: &str,
    style: impl Into<Style>,
) -> u16 {
    let area = area.intersection(buf.area);
    if y < area.y || y >= area.bottom() || x < area.x || x >= area.right() {
        return x;
    }
    buf.set_stringn(x, y, text, (area.right() - x) as usize, style.into())
        .0
}

pub(crate) fn put_right(
    buf: &mut Buffer,
    area: Rect,
    y: u16,
    text: &str,
    style: impl Into<Style>,
) -> u16 {
    let x = area.right().saturating_sub(width(text) as u16).max(area.x);
    put(buf, area, x, y, text, style);
    x
}

pub(crate) fn fill(buf: &mut Buffer, area: Rect, color: Color) {
    buf.set_style(area.intersection(buf.area), Style::new().bg(color));
}

pub(crate) fn put_line(buf: &mut Buffer, area: Rect, y: u16, line: &Line) -> u16 {
    line.iter()
        .fold(area.x, |x, s| put(buf, area, x, y, &s.content, s.style))
}

/// Slow breathing for whatever is alive, 0 to 1. `shift` moves it a little from one agent to the next, so that it
/// passes over a list like a wave.
pub(crate) fn breath(now: u64, shift: usize, still: bool) -> f32 {
    if still {
        return 0.0;
    }
    let t = ((now + 2400 - (shift as u64 * 170) % 2400) % 2400) as f32 / 2400.0;
    (1.0 - (t * std::f32::consts::TAU).cos()) / 2.0
}

fn slide(view: &View, now: u64) -> f32 {
    if view.still {
        1.0
    } else {
        (now.saturating_sub(view.moved) as f32 / SLIDE as f32).min(1.0)
    }
}

pub(crate) fn mark(state: State, t: &Theme, beat: f32) -> (&'static str, Style) {
    match state {
        State::Planned => ("·", t.faint()),
        State::Thinking | State::Working => {
            ("▸", Style::new().fg(mix(t.hot, t.ground, beat * 0.45)))
        }
        State::Asking => ("?", t.hot().add_modifier(Modifier::BOLD)),
        State::Paused => ("‖", t.dim()),
        State::Done | State::Passed => ("✓", t.pass()),
        State::Failed => ("✕", t.gone()),
        State::Stopped => ("–", t.faint()),
    }
}

pub(crate) fn paint(crew: &Crew, view: &View, all: Rect, buf: &mut Buffer, now: u64) -> Hits {
    let all = all.intersection(buf.area);
    let mut p = Paint {
        crew,
        view,
        t: view.theme,
        buf,
        now,
        hits: Hits::default(),
    };
    if all.width < 24 || all.height < 8 {
        put(
            p.buf,
            all,
            all.x,
            all.y,
            "A little more room, please",
            p.t.dim(),
        );
        return p.hits;
    }
    let roomy = all.height >= 28;
    let inner = rect(all.x + 2, all.y, all.width - 4, all.height);
    if crew.is_empty() {
        p.empty(inner);
        return p.hits;
    }
    let mut y = all.y + (all.height >= 16) as u16;
    p.header(all, inner, y);
    y += 1;
    if all.height >= 18 {
        let sentence = match view.time {
            Some(t) => p.then(t),
            None => p.sentence(),
        };
        put(
            p.buf,
            inner,
            inner.x,
            y,
            &fit(&sentence, inner.width as usize),
            p.t.dim(),
        );
        y += 1;
    }
    y += 1;

    let foot = all.bottom() - 1;
    p.footer(rect(inner.x, foot, inner.width, 1), roomy);
    let mut end = foot - roomy as u16;
    if view.draft.is_some() || view.confirm.is_some() {
        end = p.dock(all, end);
    }
    let band = (view.band.get(now).round() as u16).min(end.saturating_sub(y));
    if band > 0 {
        p.inbox(all, y, band);
        y += band + 1;
    }
    if view.time.is_none() && view.pair.is_none() && !view.open {
        y += p.stage(all, y, end);
    }
    let tape = view.time.is_none() && view.pair.is_none() && !view.open && roomy && end >= y + 12;
    if tape
        && view.draft.is_none()
        && view.confirm.is_none()
        && p.tape(rect(inner.x, end - 1, inner.width, 1))
    {
        end -= 2;
    }
    let body = rect(all.x, y, all.width, end.saturating_sub(y));
    let inside = |r: Rect| rect(r.x + 2, r.y, r.width.saturating_sub(4), r.height);
    if let Some(pair) = view.pair.filter(|c| !c.picking) {
        p.pair(inside(body), pair);
    } else if view.time.is_some() || view.score.get(now) > 0.02 {
        p.score(body, view.score.get(now));
    } else if view.open || p.alone() {
        let mut r = inside(body);
        r.width = r.width.min(COLUMN + 20);
        p.pane(r);
    } else if all.width >= SPLIT {
        // Tracks need room of their own, the words of an agent never more than a column.
        let left = if all.width >= 150 {
            all.width * 55 / 100
        } else {
            all.width * 45 / 100
        };
        let left = left.max(all.width.saturating_sub(COLUMN + 8));
        p.tree(rect(body.x, body.y, left, body.height), true);
        let x = body.x + left + 3;
        p.pane(rect(
            x,
            body.y,
            all.right().saturating_sub(x + 2),
            body.height,
        ));
    } else {
        let used = p.tree(body, false);
        // Whatever room is left shows a little of the chosen one.
        let rest = body.height.saturating_sub(used + 2);
        if rest >= 8 {
            p.pane(inside(rect(body.x, body.y + used + 2, body.width, rest)));
        }
    }
    p.hits
}

impl Paint<'_> {
    fn empty(&mut self, r: Rect) {
        let y = r.y + r.height / 3;
        put(
            self.buf,
            r,
            r.x,
            y,
            "Nobody else is at work",
            self.t.strong(),
        );
        let about = "Agents that work at the same time show up here: helpers, races, workflows and other programs. \
            Ask for several at once, or race a prompt.";
        let style = self.t.dim();
        for (i, l) in crate::text::wrap_plain(about, r.width.min(72) as usize, style)
            .iter()
            .enumerate()
        {
            put_line(self.buf, r, y + 2 + i as u16, l);
        }
        self.keys(
            rect(r.x, r.bottom() - 1, r.width, 1),
            &[(KeyCode::Esc, "esc", "back")],
        );
    }

    /// One agent needs no list beside it.
    fn alone(&self) -> bool {
        self.crew.agents.len() == 1 && matches!(self.view.chosen, Some(Key::Agent(_)))
    }

    /// The job in the title, when there is just one to show.
    fn only(&self) -> Option<&Job> {
        let mut on = self.crew.jobs.iter().filter(|j| !self.crew.past(j));
        match (on.next(), on.next()) {
            (Some(j), None) => Some(j),
            (None, _) => self.crew.jobs.last(),
            _ => None,
        }
    }

    fn header(&mut self, all: Rect, r: Rect, y: u16) {
        let t = self.t;
        let only = self.only();
        let id = only.map(|j| j.id);
        let agents = self
            .crew
            .agents
            .iter()
            .filter(move |a| id.is_none_or(|j| a.job == j));
        let tokens: u64 = agents.clone().map(Agent::tokens).sum();
        let took = only.map(|j| {
            let (a, b) = self.crew.span(j, self.now);
            b - a
        });
        let mut facts = vec![];
        if let Some(d) = took {
            facts.push(clock(d));
        }
        if tokens > 0 {
            facts.push(format!("{} tokens", short(tokens)));
        }
        facts.extend(dollars(agents));
        while facts.len() > 1 && width(&facts.join("   ")) + 24 > r.width as usize {
            facts.remove(1);
        }
        let facts = facts.join("   ");
        let title = match only {
            Some(j) => j.title.clone(),
            None => {
                let on = self.crew.jobs.iter().filter(|j| !j.state.over()).count();
                format!("{} at work", count(on, "job", "jobs"))
            }
        };
        let room = (r.width as usize).saturating_sub(width(&facts) + 3);
        if let Some(key) = only.map(|j| Key::Job(j.id)) {
            self.row_ground(
                rect(
                    all.x,
                    y,
                    r.x - all.x + width(&fit(&title, room)) as u16 + 1,
                    1,
                ),
                key,
            );
        }
        put(self.buf, r, r.x, y, &fit(&title, room), t.strong());
        put_right(self.buf, r, y, &facts, t.dim());
    }

    /// "Two things need you. 4 at work, 2 to come, 3 done."
    fn sentence(&self) -> String {
        let only = self.only().map(|j| j.id);
        let n = |f: &dyn Fn(State) -> bool| {
            self.crew
                .agents
                .iter()
                .filter(|a| only.is_none_or(|j| a.job == j) && f(a.state))
                .count()
        };
        let mut head = match self.crew.waiting().count() {
            0 => String::new(),
            1 => "One thing needs you. ".into(),
            n => format!("{} things need you. ", number(n)),
        };
        if let Some(j) = self
            .only()
            .filter(|j| j.state == State::Paused || j.state.over())
        {
            head.push_str(match j.state {
                State::Paused => "Paused, nobody new begins. ",
                State::Stopped if j.cut => "Cut off. ",
                State::Stopped => "Stopped. ",
                State::Failed => "Broke off. ",
                _ => "",
            });
            if j.state.over() && !j.note.is_empty() {
                return format!("{head}{}", capital(&j.note));
            }
        }
        let parts = [
            (
                n(&|s| matches!(s, State::Thinking | State::Working)),
                "at work",
            ),
            (n(&|s| s == State::Paused), "paused"),
            (n(&|s| s == State::Failed), "failed"),
            (n(&|s| s == State::Stopped), "stopped"),
            (n(&State::good), "done"),
            (n(&|s| s == State::Planned), "to come"),
        ];
        let parts: Vec<_> = parts
            .iter()
            .filter(|p| p.0 > 0)
            .map(|(n, w)| format!("{n} {w}"))
            .collect();
        format!("{head}{}", parts.join(", "))
    }

    fn then(&self, at: u64) -> String {
        let Some(job) = self.view.job(self.crew).and_then(|j| self.crew.job(j)) else {
            return String::new();
        };
        let (mut on, mut done, mut left) = (0, 0, 0);
        for a in self.crew.of(job.id) {
            match a.state_at(at) {
                State::Planned => left += 1,
                s if s.over() => done += 1,
                _ => on += 1,
            }
        }
        let past = clock(at.saturating_sub(job.began));
        format!("At {past}: {on} at work, {done} done, {left} not begun")
    }

    /// The ground of a row that can be chosen, and its mark at the edge.
    fn row_ground(&mut self, r: Rect, key: Key) {
        let (t, v) = (self.t, self.view);
        let moved = slide(v, self.now);
        let on = match key {
            k if v.chosen == Some(k) => moved,
            k if v.was == Some(k) => 1.0 - moved,
            _ => 0.0,
        };
        if on > 0.0 {
            fill(self.buf, r, mix(t.ground, t.fill, on));
            if v.chosen == Some(key) {
                put(self.buf, r, r.x, r.y, "▎", t.hot());
            }
        } else if v.hover.is_some_and(|(x, y)| r.contains(Position { x, y })) {
            fill(self.buf, r, t.hover);
        }
        self.hits.spots.push((r, Hit::Row(key)));
    }

    /// Keys with what they do, as far as there is room. Each can be clicked.
    fn keys(&mut self, r: Rect, list: &[(KeyCode, &str, &str)]) -> u16 {
        let mut x = r.x;
        for &(code, key, what) in list {
            let w = (width(key) + 1 + width(what)) as u16;
            if x + w > r.right() {
                break;
            }
            let spot = rect(x, r.y, w, 1);
            let over = self
                .view
                .hover
                .is_some_and(|(x, y)| spot.contains(Position { x, y }));
            let style = if over { self.t.text() } else { self.t.dim() };
            let after = put(self.buf, r, x, r.y, key, self.t.strong().fg(self.t.ink));
            put(self.buf, r, after + 1, r.y, what, style);
            self.hits.spots.push((spot, Hit::Press(code)));
            x += w + 3;
        }
        x
    }

    fn footer(&mut self, r: Rect, tape: bool) {
        use KeyCode::{Char, Enter, Esc, Left, Up};
        let v = self.view;
        if v.finding {
            let f = v.find.clone().unwrap_or_default();
            let x = put(self.buf, r, r.x, r.y, "Find  ", self.t.hot());
            let x = put(self.buf, r, x, r.y, &f, self.t.text());
            self.hits.cursor = Some(Position {
                x: x.min(r.right() - 1),
                y: r.y,
            });
            if f.is_empty() {
                put(
                    self.buf,
                    r,
                    x + 1,
                    r.y,
                    "a name, a program, or a word such as failed",
                    self.t.faint(),
                );
            }
            return;
        }
        let agent = v.agent().and_then(|a| self.crew.agent(a));
        let job = v.job(self.crew).and_then(|j| self.crew.job(j));
        let flow = job.is_some_and(|j| j.kind == Kind::Workflow);
        let race = job.is_some_and(|j| j.kind == Kind::Race);
        let found = v.find.as_ref().map(|f| format!("finds: {f}"));
        let mut k: Vec<(KeyCode, &str, &str)> = vec![];
        if let Some(d) = &v.draft {
            let what = match d.to {
                For::Question(_) => "answer",
                For::Agent(a) if self.crew.agent(a).is_some_and(|a| a.state.over()) => {
                    "go on with this"
                }
                For::Agent(_) => "send, it reads this at its next turn",
            };
            k = vec![(Enter, "enter", what), (Esc, "esc", "not now")];
        } else if v.confirm.is_some() {
            k = vec![(Char('y'), "y", "yes"), (Char('n'), "n", "no")];
        } else if let Some(p) = v.pair {
            if p.picking {
                k = vec![
                    (Up, "↑↓", "choose the other one"),
                    (Enter, "enter", "compare"),
                    (Esc, "esc", "not now"),
                ];
            } else {
                k.push((KeyCode::Right, "← →", "side"));
                if race && agent.is_some_and(|a| a.state.good()) {
                    k.push((Char('a'), "a", "keep this one"));
                }
                k.extend([
                    (Char('s'), "s", "say something"),
                    (KeyCode::Down, "↑↓", "scroll"),
                    (Esc, "esc", "back"),
                ]);
            }
        } else if v.time.is_some() {
            k.push((Left, "← →", "through time"));
            let time = v.time.unwrap_or(0);
            if job.is_some_and(|j| v.puts_back(self.crew, j)) {
                k.push((Enter, "enter", "put the crew back to here"));
            } else if agent
                .is_some_and(|a| a.steps.iter().any(|s| s.at <= time && s.step.is_some()))
            {
                k.push((Enter, "enter", "go on from here with this one"));
            }
            k.extend([(Up, "↑↓", "choose"), (Esc, "esc", "now")]);
        } else {
            match (v.open, v.chosen) {
                (true, _) => k.push((Up, "↑↓", "scroll")),
                (_, Some(Key::Done(..) | Key::Planned(..) | Key::Phase(..) | Key::Earlier)) => {
                    k.push((Enter, "enter", "fold or unfold"));
                }
                // Enter sends the marked answers just now.
                _ if self.alone() || !v.marks.is_empty() => {}
                _ => k.push((Enter, "enter", "open")),
            }
            if !tape
                && v.job(self.crew)
                    .is_some_and(|j| self.crew.of(j).filter(|a| a.began.is_some()).count() > 1)
                && !v.open
            {
                k.push((Left, "←", "time"));
            }
            if let Some(a) = agent {
                if race && a.state.good() && !a.kept {
                    k.push((Char('a'), "a", "keep this one"));
                }
                if a.state != State::Planned {
                    k.push((
                        Char('s'),
                        "s",
                        if a.state.over() { "comment" } else { "steer" },
                    ));
                }
                if v.diff {
                    k.push((Char('d'), "d", "words"));
                } else if !a.files.is_empty() {
                    k.push((Char('d'), "d", "changes"));
                }
                if a.state.active() || a.state == State::Paused {
                    k.push((Char('x'), "x", "stop"));
                }
                if self.crew.of(a.job).filter(|o| o.began.is_some()).count() > 1
                    && a.began.is_some()
                {
                    k.push((Char('c'), "c", "compare"));
                }
                if a.last_step().is_some() {
                    k.push((Char('o'), "o", "its branch"));
                }
            } else if job.is_some_and(|j| !j.state.over()) {
                k.push((Char('x'), "x", "stop all"));
            }
            if let Some(j) = job {
                if crate::view::again(self.crew, j, agent).is_some() {
                    let what = if j.state.over() {
                        "ask the rest again"
                    } else {
                        "start over"
                    };
                    k.push((Char('r'), "r", what));
                }
                if flow && !j.state.over() {
                    let what = if j.state == State::Paused {
                        "go on"
                    } else {
                        "pause all"
                    };
                    k.push((Char('p'), "p", what));
                } else if j.can_go_on() {
                    k.push((Char('p'), "p", "go on"));
                }
            }
            if self.crew.agents.len() > 8 || found.is_some() {
                k.push((Char('/'), "/", found.as_deref().unwrap_or("find")));
            }
            k.push((
                Esc,
                "esc",
                if v.open || v.diff {
                    "back"
                } else if found.is_some() {
                    "show all"
                } else {
                    "close"
                },
            ));
        }
        // The way out is always there, whatever else has to go.
        let need = |k: &[(KeyCode, &str, &str)]| {
            k.iter()
                .map(|k| width(k.1) + width(k.2) + 4)
                .sum::<usize>()
                .saturating_sub(3)
        };
        while need(&k) > r.width as usize && k.len() > 2 {
            k.remove(k.len() - 2);
        }
        self.keys(r, &k);
    }

    /// Where the user writes, or is asked whether he is sure. Returns the row it begins at.
    fn dock(&mut self, all: Rect, end: u16) -> u16 {
        let t = self.t;
        let w = (all.width - 4).min(COLUMN) as usize;
        let (mut lines, mut cursor): (Vec<Line>, Option<(usize, usize)>) = (vec![], None);
        // Said below what is written, as long as there is room.
        let mut note = String::new();
        let styled = |s: &str, style: Style| s.chars().map(|c| (c, style)).collect::<Vec<_>>();
        if let Some(d) = &self.view.draft {
            let name = |a: AgentId| {
                self.crew
                    .agent(a)
                    .map_or(String::new(), |a| a.title.clone())
            };
            if d.text.is_empty() {
                let hint = match d.to {
                    For::Question(id) => {
                        let agent = self
                            .crew
                            .questions
                            .iter()
                            .find(|q| q.id == id)
                            .map(|q| name(q.agent));
                        let instead = match self.view.marks.is_empty() {
                            true => "",
                            false => ", instead of those you marked",
                        };
                        let agent = agent.unwrap_or_default();
                        format!("Answer {agent} in your words{instead}")
                    }
                    For::Agent(a) if self.crew.agent(a).is_some_and(|a| a.state.over()) => {
                        format!("What should {} do better?", name(a))
                    }
                    For::Agent(a) => format!("Tell {} something", name(a)),
                };
                lines = wrap(&styled(&hint, t.faint()), w, 0, 0);
                cursor = Some((0, 0));
            } else {
                // Broken by columns alone, so that the cursor is where it seems to be.
                let (mut x, mut row, mut text) = (0, 0, vec![String::new()]);
                for (i, c) in d.text.char_indices() {
                    if i == d.at {
                        cursor = Some((x, row));
                    }
                    if c == '\n' || x + char_width(c) > w {
                        (x, row) = (0, row + 1);
                        text.push(String::new());
                    }
                    if c != '\n' {
                        x += char_width(c);
                        text[row].push(c);
                    }
                }
                cursor = cursor.or(Some((x, row)));
                lines = text.into_iter().map(|l| vec![l.into()]).collect();
            }
            if let For::Agent(a) = d.to
                && let Some(a) = self.crew.agent(a).filter(|a| a.state.over())
            {
                note = self.where_to(a);
            }
        } else if let Some(c) = &self.view.confirm {
            let (head, rest) = self.confirm_text(c);
            lines = wrap(&styled(&head, t.strong()), w, 0, 0);
            for l in rest {
                lines.extend(wrap(&styled(&l, t.dim()), w, 0, 0));
            }
        }
        let most = (all.height / 3).max(1) as usize;
        let skip = cursor.map_or(0, |c| (c.1 + 1).saturating_sub(most));
        let shown = lines.len().min(most) as u16;
        let pad = (all.height >= 22) as u16;
        let below = match note.is_empty() {
            true => vec![],
            false => crate::text::wrap_plain(&note, w, t.faint()),
        };
        let more = below.len() as u16;
        let top = end.saturating_sub(shown + more + 2 * pad);
        let band = rect(all.x, top, all.width, shown + more + 2 * pad);
        fill(self.buf, band, t.fill);
        put(self.buf, band, band.x, top + pad, "▸", t.hot());
        let r = rect(all.x + 2, top + pad, all.width - 4, shown);
        for (i, l) in lines.iter().skip(skip).take(shown as usize).enumerate() {
            put_line(self.buf, r, r.y + i as u16, l);
        }
        for (i, l) in below.iter().enumerate() {
            let r = rect(r.x, r.y, r.width, shown + more);
            put_line(self.buf, r, r.y + shown + i as u16, l);
        }
        if let Some((x, y)) = cursor {
            self.hits.cursor = Some(Position {
                x: r.x + (x as u16).min(r.width - 1),
                y: r.y + (y - skip) as u16,
            });
        }
        top.saturating_sub(pad)
    }

    /// Who gets a comment on finished work, and what becomes of the answer.
    fn where_to(&self, a: &Agent) -> String {
        let flow = self
            .crew
            .job(a.job)
            .is_some_and(|j| j.kind == Kind::Workflow);
        let who = match a.who.is_empty() {
            true => "It",
            false => &a.who,
        };
        let more = match flow {
            true => ". The workflow does not use it.",
            false => ".",
        };
        format!("{who} goes on from where this ended, on a new branch{more}")
    }

    fn confirm_text(&self, c: &Confirm) -> (String, Vec<String>) {
        match c {
            Confirm::Stop(job) => {
                let on = self.crew.of(*job).filter(|a| a.state.active()).count();
                let done = self.crew.of(*job).filter(|a| a.state.good()).count();
                let head = format!(
                    "Stop everything? {} at work.",
                    count(on, "agent is", "agents are")
                );
                (
                    head,
                    vec![format!(
                        "What {} stays, and every step can still be opened.",
                        count(done, "agent has done", "agents have done")
                    )],
                )
            }
            Confirm::Rewind(r) => {
                let began = self.crew.job(r.job).map_or(0, |j| j.began);
                let list = |ids: &mut dyn Iterator<Item = AgentId>| {
                    let titles: Vec<&str> = ids
                        .filter_map(|a| self.crew.agent(a))
                        .map(|a| a.title.as_str())
                        .collect();
                    crate::text::names(&titles, 4)
                };
                let mut rest = vec![];
                if !r.keep.is_empty() {
                    rest.push(format!(
                        "Stays done, at no new cost: {}",
                        list(&mut r.keep.iter().copied())
                    ));
                }
                if !r.back.is_empty() {
                    rest.push(format!(
                        "Was not done, so it works again: {}",
                        list(&mut r.back.iter().map(|b| b.0))
                    ));
                }
                if !r.undo.is_empty() {
                    rest.push(format!(
                        "Has not begun: {}",
                        list(&mut r.undo.iter().copied())
                    ));
                }
                rest.push("It rests there until you say go on. What came later stays in the session as a branch.".into());
                (
                    format!(
                        "Put the whole crew back to {}?",
                        clock(r.to.saturating_sub(began))
                    ),
                    rest,
                )
            }
        }
    }
}

/// "$1.12", or "over $1.12" when the price of some of the work is not known.
fn dollars<'a>(agents: impl Iterator<Item = &'a Agent> + Clone) -> Option<String> {
    let known: Vec<f64> = agents.clone().filter_map(|a| a.dollars).collect();
    if known.is_empty() {
        return None;
    }
    let all = !agents.clone().any(|a| a.unpriced);
    let sum: f64 = known.iter().sum();
    Some(format!("{}${sum:.2}", if all { "" } else { "over " }))
}

fn number(n: usize) -> String {
    const WORDS: [&str; 9] = [
        "One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight", "Nine",
    ];
    n.checked_sub(1)
        .and_then(|i| WORDS.get(i))
        .map_or(n.to_string(), |w| w.to_string())
}

pub(crate) fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
}

/// What a thing in the inbox is, for its first line: who, and what about it.
pub(crate) fn headline(crew: &Crew, item: &Item) -> (String, String) {
    match item {
        Item::Question(q) => (
            crew.agent(q.agent)
                .map_or("Someone".into(), |a| a.title.clone()),
            q.text.clone(),
        ),
        Item::Failed(a) => (a.title.clone(), a.activity()),
        Item::Answered(a) => {
            let what = match a.state.good() {
                true => format!("answers you: {}", a.last_words()),
                false => a.activity(),
            };
            (a.title.clone(), what)
        }
        Item::Ended(j) => {
            let how = match (j.kind, j.state) {
                (Kind::Race, _) if j.cut => "The race was cut off",
                (Kind::Race, _) => "The race is over",
                _ if j.cut => "The workflow was cut off",
                (_, State::Failed) => "The workflow broke off",
                (_, State::Stopped) => "The workflow was stopped",
                _ => "The workflow is done",
            };
            let note = match j.cut {
                true => "Rewind was closed before it was done".into(),
                false => j.note.clone(),
            };
            (how.into(), note)
        }
    }
}

/// The keys that answer it.
pub(crate) fn answers(crew: &Crew, item: &Item) -> Vec<(KeyCode, String, String)> {
    let k = |c: char, what: &str| (KeyCode::Char(c), c.to_string(), what.to_string());
    match item {
        Item::Question(q) => match &q.ask {
            Ask::YesNo => vec![k('y', "allow"), k('n', "refuse"), k('i', "answer in words")],
            Ask::Choose(c) if c.typed => vec![k('i', "something else"), k('n', "no answer")],
            Ask::Choose(_) => vec![k('n', "no answer")],
            Ask::Write => vec![k('i', "answer"), k('n', "no answer")],
        },
        Item::Failed(_) => vec![k('n', "put it away")],
        Item::Answered(_) => vec![k('y', "look at it"), k('n', "put it away")],
        Item::Ended(j) => {
            let winner = j.winner.and_then(|w| crew.agent(w));
            match (j.kind, winner) {
                (Kind::Race, Some(w)) => {
                    vec![k('y', &format!("keep {}", w.title)), k('n', "keep none")]
                }
                (Kind::Race, None) => vec![k('n', "put it away")],
                _ if j.can_go_on() => vec![k('y', "go on with it"), k('n', "put it away")],
                _ => vec![k('y', "look at it"), k('n', "put it away")],
            }
        }
    }
}
