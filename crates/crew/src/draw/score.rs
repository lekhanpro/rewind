//! Time. Every agent has a track: a thin line while the model thinks, a heavy one while a tool runs, a dot for each step
//! it kept. At rest the whole crew shares one line at the bottom; going back opens the score, where the playhead can
//! stand at any moment.

use super::{Hit, Paint, breath, mark, put, put_line, rect, tree::name_width};
use crate::{
    list::{self, Row},
    state::{Agent, State},
    text::{clock, fit, markdown, width},
    theme::mix,
};
use ratatui::{layout::Rect, style::Style};

impl Paint<'_> {
    /// `head`: the playhead, where it is not now.
    pub(super) fn track(
        &mut self,
        r: Rect,
        a: &Agent,
        (t0, t1): (u64, u64),
        head: Option<u64>,
        beat: f32,
    ) {
        let t = self.t;
        let w = r.width as u64;
        let (Some(began), true) = (a.began, w > 0 && t1 > t0) else {
            return;
        };
        let col = |at: u64| ((at.saturating_sub(t0)) * w / (t1 - t0)).min(w - 1) as u16;
        let (from, to) = (col(began), col(a.ended.unwrap_or(self.now).min(t1)));
        // At the moment looked at, what was alive then is alive again.
        let live = head.map_or(!a.state.over(), |h| a.state_at(h).active());
        let now = head.map_or(w as u16, col);
        let glow = to.min(now);
        let (mut i, mut s) = (0, 0);
        for c in from..=to {
            let (start, end) = (
                t0 + (t1 - t0) * c as u64 / w,
                t0 + (t1 - t0) * (c as u64 + 1) / w,
            );
            while i < a.trace.len() && a.trace[i].0 < end {
                i += 1;
            }
            let state = i.checked_sub(1).map_or(State::Planned, |i| a.trace[i].1);
            while s < a.steps.len() && a.steps[s].at < start {
                s += 1;
            }
            let step = a
                .steps
                .get(s)
                .is_some_and(|k| k.at < end && !k.changes.is_empty());
            let line = match state {
                State::Planned => " ",
                _ if step => "•",
                State::Working => "━",
                State::Asking => "╌",
                // Between its end and a comment nothing happens.
                State::Paused => " ",
                s if s.over() => " ",
                _ => "─",
            };
            // What is alive glows at its end, like a comet; the rest is quiet.
            let color = if live && c <= now {
                let far = (glow - c) as f32;
                mix(
                    mix(t.ground, t.hot, 0.38),
                    mix(t.hot, t.ground, beat * 0.3),
                    (-far / 9.0).exp(),
                )
            } else {
                mix(t.ground, t.ink, if step { 0.62 } else { 0.36 })
            };
            let color = if c > now {
                mix(color, t.ground, 0.72)
            } else {
                color
            };
            if c == now && !step {
                continue;
            }
            put(self.buf, r, r.x + c, r.y, line, Style::new().fg(color));
        }
        if a.state.over() {
            let (m, style) = mark(a.state, &t, 0.0);
            let style = if to > now {
                style.fg(mix(style.fg.unwrap_or(t.dim), t.ground, 0.6))
            } else {
                style
            };
            put(self.buf, r, r.x + to, r.y, m, style);
        }
    }

    /// The whole crew in one line: when agents were at work, and when they finished, broke off or asked. False if there
    /// is too little to show.
    pub(super) fn tape(&mut self, r: Rect) -> bool {
        let t = self.t;
        let Some(job) = self.view.job(self.crew).and_then(|j| self.crew.job(j)) else {
            return false;
        };
        if self.crew.of(job.id).filter(|a| a.began.is_some()).count() < 2 || r.width < 50 {
            return false;
        }
        let (t0, t1) = self.crew.span(job, self.now);
        let time = clock(t1 - t0);
        let line = rect(r.x + 6, r.y, r.width - (width(&time) + 26) as u16, 1);
        let n = line.width as usize;
        let col =
            |at: u64| ((at.saturating_sub(t0)) * n as u64 / (t1 - t0)).min(n as u64 - 1) as usize;
        // The rank of what happened there: more important things hide the others.
        let mut cells = vec![0u8; n];
        for a in self.crew.of(job.id) {
            let Some(b) = a.began else { continue };
            for c in &mut cells[col(b)..=a.ended.map_or(n - 1, col)] {
                *c = (*c).max(1);
            }
            for (at, state) in &a.trace {
                let rank = match state {
                    State::Done | State::Passed => 2,
                    State::Asking => 3,
                    State::Failed => 4,
                    _ => continue,
                };
                let c = &mut cells[col(*at)];
                *c = (*c).max(rank);
            }
        }
        put(self.buf, r, r.x, r.y, "0:00", t.faint());
        for (i, c) in cells.iter().enumerate() {
            let near = (-((n - 1 - i) as f32) / 14.0).exp()
                * (!job.state.over() && job.state != State::Paused) as u8 as f32;
            let color = mix(mix(t.ground, t.ink, 0.28), t.hot, near);
            let (c, style) = match c {
                0 => (" ", Style::new()),
                1 => ("─", Style::new().fg(color)),
                2 => ("•", Style::new().fg(mix(t.pass, t.ground, 0.25))),
                3 => ("?", t.hot()),
                _ => ("✕", t.gone()),
            };
            put(self.buf, line, line.x + i as u16, r.y, c, style);
        }
        let x = put(self.buf, r, line.right() + 1, r.y, &time, t.faint()) + 4;
        let after = put(self.buf, r, x, r.y, "←", t.strong().fg(t.ink));
        put(self.buf, r, after + 1, r.y, "back in time", t.dim());
        self.hits.track = line;
        self.hits.spots.push((line, Hit::Track));
        self.hits.spots.push((
            rect(x, r.y, 14, 1),
            Hit::Press(crossterm::event::KeyCode::Left),
        ));
        true
    }

    /// The score. `open` goes from 0 to 1 while it grows.
    pub(super) fn score(&mut self, area: Rect, open: f32) {
        let t = self.t;
        let Some(job) = self.view.job(self.crew).and_then(|j| self.crew.job(j)) else {
            return;
        };
        let span @ (t0, t1) = self.crew.span(job, self.now);
        let head = self.view.time;
        let rows = list::rows(self.crew, self.view, self.now);
        let mine = |r: &&Row| match r {
            Row::Agent(a, _) => a.job == job.id,
            Row::Phase { job: j, .. } => j.id == job.id,
            Row::Fold { key, .. } => {
                matches!(key, list::Key::Done(j, _) | list::Key::Planned(j, _) if *j == job.id)
            }
            Row::Gap => true,
            _ => false,
        };
        let mut rows: Vec<&Row> = rows.iter().filter(mine).collect();
        while rows.first().is_some_and(|r| matches!(r, Row::Gap)) {
            rows.remove(0);
        }
        rows.dedup_by(|a, b| matches!((a, b), (Row::Gap, Row::Gap)));
        let r = rect(
            area.x + 2,
            area.y,
            area.width.saturating_sub(4),
            area.height,
        );
        let names = name_width(&rows, r.width);
        let about = if r.width >= 96 {
            (r.width * 3 / 10).min(48)
        } else {
            0
        };
        let x0 = r.x + names + 5;
        let full = r
            .right()
            .saturating_sub(x0 + about + (about > 0) as u16 * 3)
            .max(8);
        // It grows out of the right edge, where now is.
        let w = ((full as f32 * open).round() as u16).max(1);
        let track = rect(x0 + full - w, r.y, w, 1);
        let col =
            |at: u64| ((at.saturating_sub(t0)) * w as u64 / (t1 - t0)).min(w as u64 - 1) as u16;

        // The ruler, with round numbers.
        let step = [
            5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 14400, 43200, 86400,
        ];
        let room = (w / 10).max(1) as u64;
        let step = step
            .iter()
            .copied()
            .find(|s| (t1 - t0) / 1000 / s <= room)
            .unwrap_or(604_800)
            * 1000;
        let here = head.map_or(w - 1, col);
        let label = head.map_or("now".into(), |h| clock(h - h.min(t0)));
        let spot = |at: u16, text: &str| {
            (track.x + at).min(track.right().saturating_sub(width(text) as u16))
        };
        let lx = spot(here, &label);
        for i in 0..=(t1 - t0) / step {
            let text = clock(i * step);
            let x = track.x + col(t0 + i * step);
            let end = x + width(&text) as u16;
            if end <= track.right() && (end + 1 < lx || x > lx + width(&label) as u16 + 1) {
                put(self.buf, r, x, r.y, &text, t.faint());
            }
        }
        put(self.buf, r, lx, r.y, &label, t.hot().patch(t.strong()));

        // Agents that are folded share lanes, one after the other in each.
        let foot = match area.height {
            0..14 => 0,
            14..30 => 4,
            h => h / 3,
        };
        let h = area.height.saturating_sub(2 + foot) as usize;
        let mut lines: Vec<(&Row, Vec<&Agent>)> = vec![];
        let gap = (t1 - t0) / w as u64;
        let lanes: Vec<_> = rows
            .iter()
            .map(|row| match row {
                Row::Fold {
                    agents,
                    key: list::Key::Done(..),
                    open: false,
                } => pack(agents, gap),
                _ => vec![],
            })
            .collect();
        // One more for each in turn, as long as there is room.
        let mut given = vec![1; rows.len()];
        let mut spare = h.saturating_sub(rows.len());
        while spare > 0 && (0..rows.len()).any(|i| given[i] < lanes[i].len()) {
            for i in 0..rows.len() {
                if given[i] < lanes[i].len() && spare > 0 {
                    (given[i], spare) = (given[i] + 1, spare - 1);
                }
            }
        }
        for ((row, mut lanes), most) in rows.iter().zip(lanes).zip(given) {
            if lanes.is_empty() {
                lines.push((row, vec![]));
                continue;
            }
            if lanes.len() > most {
                // Too many for the room: the rest runs together in the last one.
                let rest: Vec<&Agent> = lanes.drain(most - 1..).flatten().collect();
                lanes.push(rest);
            }
            lines.extend(lanes.into_iter().map(|l| (*row, l)));
        }
        let at = lines
            .iter()
            .position(|l| l.0.key().is_some() && l.0.key() == self.view.chosen)
            .unwrap_or(0);
        let top = (at + 3)
            .saturating_sub(h)
            .min(lines.len().saturating_sub(h));
        let y0 = r.y + 2;
        let shown = lines.len().saturating_sub(top).min(h) as u16;
        self.hits.list = rect(area.x, y0, x0.saturating_sub(area.x), h as u16);
        let mut before = None;
        for (i, (row, lane)) in lines.iter().skip(top).take(h).enumerate() {
            let y = y0 + i as u16;
            let first = row.key() != before;
            before = row.key();
            if let Some(k) = row.key() {
                self.row_ground(rect(area.x, y, area.width, 1), k);
            }
            let line = rect(r.x, y, r.width, 1);
            // Under the tracks, so that a mark that stands there can be seen.
            put(
                self.buf,
                r,
                track.x + here,
                y,
                "│",
                Style::new().fg(mix(t.ground, t.hot, 0.55)),
            );
            match row {
                Row::Phase { job, index, .. } => {
                    put(
                        self.buf,
                        line,
                        r.x,
                        y,
                        &fit(&job.phases[*index], (x0 - r.x - 2) as usize),
                        t.dim(),
                    );
                }
                Row::Fold { agents, key, .. } => {
                    if first {
                        let what = if matches!(key, list::Key::Done(..)) {
                            "agents"
                        } else {
                            "to come"
                        };
                        put(
                            self.buf,
                            line,
                            r.x + 2,
                            y,
                            &format!("{} {what}", agents.len()),
                            t.dim(),
                        );
                    }
                    let tidy = lane.windows(2).all(|p| p[0].ended <= p[1].began);
                    if tidy {
                        for a in lane {
                            self.track(rect(track.x, y, w, 1), a, span, head, 0.0);
                        }
                    } else {
                        self.many(rect(track.x, y, w, 1), lane, span, head);
                    }
                }
                Row::Agent(a, depth) => {
                    let state = head.map_or(a.state, |h| a.state_at(h));
                    let beat = breath(self.now, i, self.view.still || head.is_some());
                    let (m, style) = mark(state, &t, beat);
                    let x = r.x + depth * 2;
                    put(self.buf, line, x, y, m, style);
                    let chosen = self.view.chosen == row.key();
                    let style = match state {
                        _ if chosen => t.strong(),
                        State::Planned => t.faint(),
                        s if s.over() => t.dim(),
                        _ => t.text(),
                    };
                    put(
                        self.buf,
                        line,
                        x + 2,
                        y,
                        &fit(&a.title, (r.x + 2 + names).saturating_sub(x + 2) as usize),
                        style,
                    );
                    self.track(rect(track.x, y, w, 1), a, span, head, beat);
                    if about > 0 && open > 0.9 {
                        let text = head.map_or_else(|| a.activity(), |h| a.activity_at(h));
                        let style = if state == State::Failed {
                            t.gone()
                        } else {
                            t.dim()
                        };
                        put(
                            self.buf,
                            line,
                            x0 + full + 3,
                            y,
                            &fit(&text, about as usize),
                            style,
                        );
                    }
                }
                _ => {}
            }
        }
        self.hits.track = track;
        self.hits
            .spots
            .push((rect(track.x, r.y, w, shown + 2), Hit::Track));

        // What the chosen one was at.
        if let (true, Some(a)) = (foot > 0, self.view.agent().and_then(|a| self.crew.agent(a))) {
            let y = y0 + shown + 1;
            let at = head.unwrap_or(self.now);
            let said = a
                .entries
                .iter()
                .rev()
                .filter(|e| e.at <= at)
                .find_map(|e| match &e.what {
                    crate::state::What::Said(s) if !s.trim().is_empty() => Some(s.trim()),
                    _ => None,
                });
            let x = put(self.buf, r, r.x, y, &a.title, t.strong());
            let state = head.map_or(a.state, |h| a.state_at(h));
            let doing = match state {
                State::Planned => "had not begun".into(),
                _ => head.map_or_else(|| a.activity(), |h| a.activity_at(h)),
            };
            // Its last words are not said twice.
            if state == State::Planned || !said.is_some_and(|s| s.replace('`', "").contains(&doing))
            {
                put(
                    self.buf,
                    r,
                    x + 2,
                    y,
                    &fit(&doing, r.right().saturating_sub(x + 2) as usize),
                    t.dim(),
                );
            }
            let rest = (r.y + area.height).saturating_sub(y + 2);
            if rest >= 6 {
                self.words(rect(r.x, y + 2, r.width.min(super::COLUMN), rest), a);
            } else if let (Some(s), true) = (said, state != State::Planned) {
                let lines = markdown(s, r.width.min(super::COLUMN) as usize, &t);
                let from = lines.len().saturating_sub(2);
                for (i, l) in lines[from..].iter().enumerate() {
                    put_line(
                        self.buf,
                        rect(r.x, r.y, r.width, area.height),
                        y + 1 + i as u16,
                        l,
                    );
                }
            }
        }
    }

    /// The tracks of many agents laid over each other: the more there are at a time, the stronger the line.
    fn many(&mut self, r: Rect, agents: &[&Agent], (t0, t1): (u64, u64), head: Option<u64>) {
        let t = self.t;
        let w = r.width as u64;
        let mut n = vec![0u16; r.width as usize];
        let col = |at: u64| ((at.saturating_sub(t0)) * w / (t1 - t0)).min(w - 1) as usize;
        for a in agents {
            if let Some(b) = a.began {
                n[col(b)..=col(a.ended.unwrap_or(t1).min(t1))]
                    .iter_mut()
                    .for_each(|c| *c += 1);
            }
        }
        let most = n.iter().copied().max().unwrap_or(1).max(1) as f32;
        for (i, &c) in n.iter().enumerate().filter(|c| *c.1 > 0) {
            let faded = head.is_some_and(|h| i > col(h));
            if head.is_some_and(|h| i == col(h)) {
                continue;
            }
            let k = (0.18 + 0.34 * c as f32 / most) * if faded { 0.4 } else { 1.0 };
            put(
                self.buf,
                r,
                r.x + i as u16,
                r.y,
                "━",
                Style::new().fg(mix(t.ground, t.ink, k)),
            );
        }
    }
}

/// Puts agents that did not overlap on one lane, at least `gap` apart.
fn pack<'a>(agents: &[&'a Agent], gap: u64) -> Vec<Vec<&'a Agent>> {
    let mut all: Vec<&Agent> = agents
        .iter()
        .copied()
        .filter(|a| a.began.is_some())
        .collect();
    all.sort_by_key(|a| a.began);
    let mut lanes: Vec<(u64, Vec<&Agent>)> = vec![];
    for a in all {
        let (from, to) = (a.began.unwrap_or(0), a.ended.unwrap_or(u64::MAX - gap));
        match lanes.iter_mut().find(|l| l.0 + gap <= from) {
            Some(l) => {
                l.0 = to;
                l.1.push(a);
            }
            None => lanes.push((to, vec![a])),
        }
    }
    lanes.into_iter().map(|l| l.1).collect()
}
