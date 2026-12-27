//! The list on the left: goal, phases, agents.

use super::{Paint, breath, mark, put, put_right, rect};
use crate::{
    list::{self, Key, Row},
    state::{Agent, Job, State},
    text::{clock, count, fit, width},
    theme::mix,
};
use ratatui::{layout::Rect, style::Style};

/// From this width on every agent has its track beside its words.
const TRACKS: u16 = 82;

impl Paint<'_> {
    /// Returns how many rows it took.
    pub(super) fn tree(&mut self, area: Rect, split: bool) -> u16 {
        let rows = list::rows(self.crew, self.view, self.now);
        let mut rows: Vec<&Row> = rows.iter().filter(|r| r.shown()).collect();
        let h = area.height as usize;
        // Air is the first thing to go.
        if rows.len() > h {
            rows.retain(|r| !matches!(r, Row::Gap));
        }
        if h == 0 {
            return 0;
        }
        self.hits.list = area;
        // Nothing scrolls until the chosen row would leave the screen.
        let at = rows
            .iter()
            .position(|r| r.key().is_some() && r.key() == self.view.chosen)
            .unwrap_or(0);
        let mut top = self.view.list_top.min(rows.len().saturating_sub(h));
        let edge = (h > 6) as usize * 2;
        if at < top + edge {
            top = at.saturating_sub(edge);
        } else if at + edge >= top + h {
            top = (at + edge + 1 - h).min(rows.len().saturating_sub(h));
        }
        self.hits.list_top = top;
        let r = rect(
            area.x + 2,
            area.y,
            area.width.saturating_sub(if split { 3 } else { 4 }),
            area.height,
        );
        let names = name_width(&rows, r.width);
        for (i, row) in rows.iter().skip(top).take(h).enumerate() {
            let y = area.y + i as u16;
            if let Some(k) = row.key() {
                self.row_ground(rect(area.x, y, area.width, 1), k);
            }
            self.tree_row(rect(r.x, y, r.width, 1), row, names, top + i);
        }
        if rows.is_empty()
            || rows
                .iter()
                .all(|r| !matches!(r, Row::Agent(..) | Row::Fold { .. }))
        {
            let what = if self.view.find.is_some() {
                "Nothing found"
            } else {
                "The first agents are about to begin"
            };
            put(
                self.buf,
                r,
                r.x,
                r.y + rows.len() as u16,
                what,
                self.t.faint(),
            );
        }
        let below = rows.len().saturating_sub(top + h);
        if below > 0 && h > 3 {
            let y = area.bottom() - 1;
            let text = format!(" {below} more below");
            let line = rect(r.x, y, r.width, 1);
            put(
                self.buf,
                line,
                line.x,
                y,
                &" ".repeat(r.width as usize),
                Style::new(),
            );
            put(self.buf, line, line.x + 1, y, &text, self.t.faint());
        }
        rows.len().min(h) as u16
    }

    fn tree_row(&mut self, r: Rect, row: &Row, names: u16, nth: usize) {
        let t = self.t;
        match row {
            Row::Gap | Row::Job(_, false) => {}
            Row::Job(j, _) => {
                let (m, style) = mark(j.state, &t, breath(self.now, 0, self.view.still));
                let x = if j.state.over() {
                    put(self.buf, r, r.x, r.y, m, style) + 1
                } else {
                    r.x
                };
                let end = put_right(
                    self.buf,
                    r,
                    r.y,
                    &clock(self.crew.span(j, self.now).1 - j.began),
                    t.faint(),
                );
                put(
                    self.buf,
                    r,
                    x,
                    r.y,
                    &fit(&j.title, end.saturating_sub(x + 2) as usize),
                    t.strong(),
                );
            }
            Row::Phase {
                job,
                index,
                agents,
                folds,
            } => self.phase_row(r, job, *index, agents, *folds),
            Row::Agent(a, depth) => self.agent_row(r, a, *depth, names, nth),
            Row::Fold { key, agents, open } => {
                let n = agents.len();
                let (m, style, what) = match key {
                    Key::Done(..) => ("✓", t.pass(), format!("{n} done")),
                    _ => ("·", t.faint(), format!("{n} to come")),
                };
                put(
                    self.buf,
                    r,
                    r.x,
                    r.y,
                    m,
                    Style::new().fg(mix(style.fg.unwrap_or(t.dim), t.ground, 0.3)),
                );
                let x = put(self.buf, r, r.x + 2, r.y, &what, t.dim());
                let shown: Vec<&str> = agents.iter().map(|a| a.title.as_str()).collect();
                if !open {
                    let room = r.right().saturating_sub(x + 3) as usize;
                    put(
                        self.buf,
                        r,
                        x + 2,
                        r.y,
                        &fit(&shown.join(", "), room),
                        t.faint(),
                    );
                }
            }
            Row::Earlier(n, open) => {
                let what = if *open {
                    "Earlier"
                } else {
                    &format!("{} earlier", count(*n, "job", "jobs"))
                };
                put(self.buf, r, r.x, r.y, what, t.faint());
            }
        }
    }

    fn phase_row(&mut self, r: Rect, job: &Job, index: usize, agents: &[&Agent], folds: bool) {
        let t = self.t;
        let done = agents.iter().filter(|a| a.state.finished()).count();
        let tally = match agents.len() {
            0 => "to come".into(),
            n => format!("{done} of {n}"),
        };
        let end = put_right(self.buf, r, r.y, &tally, t.faint());
        let shut = self
            .view
            .folds
            .get(&Key::Phase(job.id, index))
            .copied()
            .unwrap_or(false);
        let live = agents.iter().any(|a| a.state.active());
        let title = fit(&job.phases[index], (r.width / 2) as usize);
        let x = put(
            self.buf,
            r,
            r.x,
            r.y,
            &title,
            if live { t.text() } else { t.dim() },
        );
        if folds || shut {
            self.dots(rect(x + 2, r.y, end.saturating_sub(x + 4), 1), agents);
        }
    }

    /// One mark for each agent; when there are too many, each stands for several.
    pub(super) fn dots(&mut self, r: Rect, agents: &[&Agent]) {
        let (n, w) = (agents.len(), r.width as usize);
        if n == 0 || w == 0 {
            return;
        }
        // In the order of how far they are, so that it reads like a bar.
        let mut states: Vec<State> = agents
            .iter()
            .map(|a| self.view.time.map_or(a.state, |t| a.state_at(t)))
            .collect();
        states.sort_by_key(|s| match s {
            State::Done | State::Passed => 0,
            State::Failed | State::Stopped => 1,
            State::Asking => 2,
            State::Working | State::Thinking | State::Paused => 3,
            State::Planned => 4,
        });
        let shown = n.min(w);
        let beat = breath(self.now, 0, self.view.still);
        for i in 0..shown {
            let t = &self.t;
            let (c, style) = match states[i * n / shown] {
                State::Done | State::Passed => ("•", Style::new().fg(mix(t.pass, t.ground, 0.25))),
                State::Planned => ("·", t.faint()),
                State::Thinking | State::Working => ("●", mark(State::Working, t, beat).1),
                s => mark(s, t, beat),
            };
            put(self.buf, r, r.x + i as u16, r.y, c, style);
        }
    }

    fn agent_row(&mut self, r: Rect, a: &Agent, depth: u16, names: u16, nth: usize) {
        let t = self.t;
        let chosen = self.view.chosen == Some(Key::Agent(a.id));
        let pair = self.view.pair.filter(|p| p.picking);
        let other = pair.is_some_and(|p| p.b == a.id);
        let beat = breath(self.now, nth, self.view.still);
        let (m, style) = if other {
            ("▸", t.hot())
        } else {
            mark(a.state, &t, beat)
        };
        let x = r.x + depth * 2;
        put(self.buf, r, x, r.y, m, style);
        let name = match a.state {
            _ if chosen || other => t.strong(),
            State::Planned | State::Stopped => t.faint(),
            State::Done | State::Passed => t.dim(),
            _ => t.text(),
        };
        let room = (r.x + 2 + names).saturating_sub(x + 2) as usize;
        put(self.buf, r, x + 2, r.y, &fit(&called(a), room), name);
        let took = a.took(self.now).map(clock).unwrap_or_default();
        put_right(self.buf, r, r.y, &took, t.faint());
        let from = r.x + 2 + names + 2;
        let mut to = r.right().saturating_sub(8);
        if r.width >= TRACKS && a.began.is_some() {
            let w = (r.width - 62).min(r.width / 3);
            to = to.saturating_sub(w + 2);
            if let Some(job) = self.crew.job(a.job) {
                let span = self.crew.span(job, self.now);
                self.track(rect(to + 2, r.y, w, 1), a, span, None, beat);
            }
        }
        let wait = a.wait.as_ref().filter(|w| w.0 > self.now);
        let (text, style) = match a.state {
            State::Planned => (a.parent.map_or("", |_| "to come").to_string(), t.faint()),
            State::Asking => {
                let q = self.crew.questions.iter().find(|q| q.agent == a.id);
                (
                    q.map_or("waits for you".into(), |q| q.text.clone()),
                    t.text(),
                )
            }
            State::Failed => (a.activity(), t.gone()),
            State::Done | State::Passed if a.kept => (format!("kept: {}", a.outcome()), t.pass()),
            // A lead mostly waits, and then for whom says more than that it does.
            _ if !a.lead.is_empty() && wait.is_none() && a.state.active() => {
                let on = self.crew.of(a.job);
                let on = on
                    .filter(|c| c.parent == Some(a.id) && c.state.active())
                    .count();
                match on {
                    0 => (a.activity(), t.dim()),
                    n => (format!("leads {}", count(n, "helper", "helpers")), t.dim()),
                }
            }
            _ => match wait {
                Some((until, why)) => (
                    format!("waits {}: {why}", clock(until - self.now + 999)),
                    t.dim(),
                ),
                None => (
                    a.activity(),
                    if a.state.over() { t.faint() } else { t.dim() },
                ),
            },
        };
        put(
            self.buf,
            r,
            from,
            r.y,
            &fit(&text, to.saturating_sub(from) as usize),
            style,
        );
    }
}

/// A lead by its name, everybody else by what they do.
pub(super) fn called(a: &Agent) -> String {
    match a.lead.as_str() {
        "" => a.title.clone(),
        lead => format!("{lead}, {}", a.title),
    }
}

/// As wide as the longest name needs, but the rest of the row must have room as well.
pub(super) fn name_width(rows: &[&Row], w: u16) -> u16 {
    let longest = rows.iter().filter_map(|r| match r {
        Row::Agent(a, d) => Some(width(&called(a)) as u16 + d * 2),
        _ => None,
    });
    longest
        .max()
        .unwrap_or(0)
        .clamp(6, (w * 2 / 5).clamp(6, 30))
}
