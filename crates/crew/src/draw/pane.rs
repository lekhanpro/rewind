//! The chosen one: an agent with its plan, words, tools and files, or an overview of a job or phase.

use super::{Hit, Paint, breath, capital, dollars, put, put_line, put_right, rect};
use crate::{
    list::Key,
    state::{Agent, Entry, Job, Kind, State, Tool, What},
    text::{Line, chop, clock, count, fit, fit_path, markdown, names, short, width, wrap_plain},
    theme::{Theme, mix},
};
use ratatui::{layout::Rect, style::Style, text::Span};
use rw_core::TodoState;

/// Rows of output that stay visible under a running or failed command.
const TAIL: usize = 4;

impl Paint<'_> {
    pub(super) fn pane(&mut self, r: Rect) {
        if r.width < 12 || r.height < 2 {
            return;
        }
        self.hits.pane = r;
        match self.view.chosen {
            Some(Key::Agent(id)) => {
                if let Some(a) = self.crew.agent(id) {
                    self.agent(r, a);
                }
            }
            Some(Key::Phase(j, p) | Key::Done(j, p) | Key::Planned(j, p)) => {
                if let Some(job) = self.crew.job(j) {
                    self.phase(r, job, p);
                }
            }
            Some(Key::Job(j)) => {
                if let Some(job) = self.crew.job(j) {
                    self.job(r, job);
                }
            }
            _ => {}
        }
    }

    /// Lines that are read from the top.
    fn read(&mut self, r: Rect, lines: &[Line]) {
        let h = r.height as usize;
        self.hits.most_scroll = lines.len().saturating_sub(h);
        let top = self.view.scroll.min(self.hits.most_scroll);
        for (i, l) in lines.iter().skip(top).take(h).enumerate() {
            put_line(self.buf, r, r.y + i as u16, l);
        }
        let below = lines.len().saturating_sub(top + h);
        if below > 0 && h > 3 {
            self.more(r, r.bottom() - 1, &format!("{below} more below"));
        }
    }

    fn more(&mut self, r: Rect, y: u16, text: &str) {
        let w = r.width as usize;
        put(self.buf, r, r.x, y, &" ".repeat(w), Style::reset());
        put(self.buf, r, r.x, y, text, self.t.faint());
    }

    fn agent(&mut self, r: Rect, a: &Agent) {
        let t = self.t;
        let mut facts = vec![];
        facts.extend(a.took(self.now).map(clock));
        if a.tokens() > 0 {
            facts.push(short(a.tokens()));
        }
        facts.extend(dollars(std::iter::once(a)));
        if self.alone() {
            // The title above has them already.
            facts.clear();
        }
        let end = put_right(self.buf, r, r.y, &facts.join("   "), t.faint());
        let x = put(
            self.buf,
            r,
            r.x,
            r.y,
            &fit(&a.title, end.saturating_sub(r.x + 2) as usize),
            t.strong(),
        );
        let who = match a.parent.and_then(|p| self.crew.agent(p)) {
            Some(p) => format!("{}, for {}", a.who, p.title),
            None => a.who.clone(),
        };
        put(
            self.buf,
            r,
            x + 2,
            r.y,
            &fit(&who, end.saturating_sub(x + 4) as usize),
            t.faint(),
        );

        let mut top = r.y + 1;
        let bottom = r.bottom();
        if !a.files.is_empty() && !self.view.diff {
            for l in self.files(a, r.width as usize) {
                put_line(self.buf, r, top, &l);
                top += 1;
            }
        }
        top += 1;
        if self.view.diff {
            let body = rect(r.x, top, r.width, bottom.saturating_sub(top));
            match &a.diff {
                None => {
                    put(
                        self.buf,
                        body,
                        body.x,
                        body.y,
                        "Looking at the changes",
                        t.dim(),
                    );
                }
                Some(d) => {
                    let hint = body.height > 8 && !a.files.is_empty();
                    if hint {
                        put(
                            self.buf,
                            body,
                            body.x,
                            body.y,
                            "Click a line to comment on it",
                            t.faint(),
                        );
                    }
                    let body = rect(
                        body.x,
                        body.y + 2 * hint as u16,
                        body.width,
                        body.height - 2 * hint as u16,
                    );
                    let (lines, places) = diff(d, r.width as usize, &t);
                    self.read(body, &lines);
                    let top = self.view.scroll.min(self.hits.most_scroll);
                    let shown = places
                        .into_iter()
                        .skip(top)
                        .take(body.height as usize)
                        .enumerate();
                    for (i, place) in shown.filter_map(|(i, p)| Some((i, p?))) {
                        let line = rect(body.x, body.y + i as u16, body.width, 1);
                        self.hits
                            .spots
                            .push((line, Hit::Line(self.hits.places.len())));
                        self.hits.places.push(place);
                        if self
                            .view
                            .hover
                            .is_some_and(|(x, y)| line.contains(ratatui::layout::Position { x, y }))
                        {
                            put(self.buf, line, line.x, line.y, "▸", t.hot());
                        }
                    }
                }
            }
            return;
        }
        let plan = self.plan(a, r.width as usize, (r.height / 4).min(6) as usize);
        for l in &plan {
            put_line(self.buf, r, top, l);
            top += 1;
        }
        top += !plan.is_empty() as u16;
        let body = rect(r.x, top, r.width, bottom.saturating_sub(top));
        self.words(body, a);
    }

    fn plan(&self, a: &Agent, w: usize, most: usize) -> Vec<Line> {
        let t = &self.t;
        if a.plan.is_empty() || most < 2 || a.plan.iter().all(|p| p.state == TodoState::Done) {
            return vec![];
        }
        let at = a
            .plan
            .iter()
            .position(|t| t.state != TodoState::Done)
            .unwrap_or(0);
        let from = at.saturating_sub(1).min(a.plan.len().saturating_sub(most));
        let line = |p: &rw_core::Todo| {
            let (m, ms, s) = match p.state {
                TodoState::Done => ("✓ ", t.pass(), t.faint()),
                TodoState::Active => ("▸ ", t.hot(), t.text()),
                TodoState::Open => ("· ", t.faint(), t.dim()),
            };
            vec![
                Span::styled(m, ms),
                Span::styled(fit(&p.text, w.saturating_sub(2)), s),
            ]
        };
        a.plan.iter().skip(from).take(most).map(line).collect()
    }

    /// At most three rows: names with numbers, and who else changed the same.
    fn files(&self, a: &Agent, w: usize) -> Vec<Line> {
        let t = &self.t;
        let mut line: Line = vec![];
        let mut used = 0;
        for (i, f) in a.files.iter().enumerate() {
            let left = a.files.len() - i;
            let name = fit_path(&crate::text::one_line(&f.path.to_string_lossy()), 28);
            let (add, del) = (format!(" +{}", f.added), format!(" -{}", f.removed));
            let need = width(&name) + width(&add) + width(&del) + 3;
            let tail = if left > 1 { 12 } else { 0 };
            if i > 0 && used + need + tail > w {
                line.push(Span::styled(format!("and {left} more"), t.faint()));
                break;
            }
            used += need;
            line.push(Span::styled(name, t.dim()));
            if f.added > 0 {
                line.push(Span::styled(add, t.pass()));
            }
            if f.removed > 0 {
                line.push(Span::styled(del, t.gone()));
            }
            line.push(Span::raw("   "));
        }
        let mut out = vec![line];
        let shared: Vec<_> = self
            .crew
            .shared(a.job)
            .filter(|(_, who)| who.iter().any(|o| o.id == a.id))
            .collect();
        if let Some((path, who)) = shared.first() {
            let others: Vec<&str> = who
                .iter()
                .filter(|o| o.id != a.id)
                .map(|o| o.title.as_str())
                .collect();
            let rest = if shared.len() > 1 {
                format!(", and {} more like it", shared.len() - 1)
            } else {
                String::new()
            };
            let text = format!(
                "{} was also changed by {}{rest}",
                crate::text::one_line(&path.to_string_lossy()),
                names(&others, 3)
            );
            out.push(vec![Span::styled(fit(&text, w), Style::new().fg(t.warm))]);
        }
        out
    }

    /// The conversation, built from its end, so that a long one costs no more than a short one.
    pub(super) fn words(&mut self, r: Rect, a: &Agent) {
        let t = self.t;
        let h = r.height as usize;
        if h == 0 {
            return;
        }
        // In the past only what had been said by then.
        let then = self.view.time;
        let state = then.map_or(a.state, |h| a.state_at(h));
        let entries = match then {
            Some(h) => &a.entries[..a.entries.partition_point(|e| e.at <= h)],
            None => &a.entries[..],
        };
        if entries.is_empty() && (a.result.is_empty() || then.is_some()) {
            let text = match state {
                State::Planned if then.is_some() => "Had not begun.".into(),
                State::Planned => {
                    "Has not begun. It starts when what comes before it is done.".into()
                }
                s if s.over() => capital(&a.activity()),
                _ => "Thinking".into(),
            };
            for (i, l) in wrap_plain(&text, r.width as usize, t.faint())
                .iter()
                .enumerate()
            {
                put_line(self.buf, r, r.y + i as u16, l);
            }
            return;
        }
        self.hits.from_end = true;
        let want = h + self.view.scroll + 1;
        let mut out: Vec<Line> = vec![]; // from the last line to the first
        let w = (r.width as usize).min(super::COLUMN as usize);
        let said_last = entries.iter().rev().find_map(|e| match &e.what {
            What::Said(s) => Some(s.trim()),
            _ => None,
        });
        if then.is_some() {
        } else if !a.result.is_empty() && said_last != Some(a.result.as_str()) {
            out.extend(markdown(&a.result, w, &t).into_iter().rev());
            out.push(vec![Span::styled("Result", t.dim())]);
        } else if a.state == State::Failed && !a.note.is_empty() {
            out.extend(wrap_plain(&capital(&a.note), w, t.gone()).into_iter().rev());
        }
        // Something always moves while it is at work.
        let speaking = matches!(
            entries.last().map(|e| &e.what),
            Some(What::Said(_) | What::Thought(_))
        );
        if state == State::Thinking && (!speaking || a.wait.is_some()) {
            let glow = mix(t.hot, t.ground, breath(self.now, 0, self.view.still) * 0.35);
            let text = match &a.wait {
                _ if then.is_some() => "Thinking".into(),
                Some((until, why)) => format!(
                    "The server asks to wait {}  {why}",
                    clock(until.saturating_sub(self.now) + 999)
                ),
                None if !a.note.is_empty() => capital(&a.note),
                None => "Thinking".into(),
            };
            out.push(vec![Span::styled(fit(&text, w), Style::new().fg(glow))]);
        }
        let mut end = entries.len();
        let mut last = Class::None;
        let mut cut = false;
        while end > 0 && out.len() < want {
            // Reading and searching share a line.
            let mut from = end - 1;
            let quiet =
                |e: &Entry| matches!(&e.what, What::Tool(t) if t.quiet && t.ok == Some(true));
            if quiet(&entries[from]) {
                while from > 0 && quiet(&entries[from - 1]) {
                    from -= 1;
                }
            }
            let room = (want - out.len()) * w * 2;
            let (class, lines) = match &entries[from].what {
                // Only the end of a very long text is laid out; the rest once somebody scrolls there.
                What::Said(s) if s.len() > room => {
                    cut = true;
                    (Class::Said, markdown(&ending(s, room), w, &t))
                }
                _ => self.entry(
                    &entries[from..end],
                    state.active() && end == entries.len(),
                    w,
                ),
            };
            end = from;
            if lines.is_empty() {
                continue;
            }
            if !out.is_empty() && (class != Class::Tool || last != Class::Tool) {
                out.push(vec![]);
            }
            last = class;
            out.extend(lines.into_iter().rev());
        }
        let total = out.len();
        self.hits.most_scroll = if end > 0 || cut {
            usize::MAX
        } else {
            total.saturating_sub(h)
        };
        let skip = self.view.scroll.min(total.saturating_sub(h));
        let mut shown = &out[skip..total.min(skip + h)];
        while shown.last().is_some_and(|l| l.is_empty()) {
            shown = &shown[..shown.len() - 1];
        }
        for (i, l) in shown.iter().rev().enumerate() {
            let y = r.y + i as u16;
            if l.first().is_some_and(|s| s.content == TOLD) {
                super::fill(self.buf, rect(r.x, y, r.width, 1), t.fill);
            }
            put_line(self.buf, r, y, l);
        }
        if skip > 0 && h > 3 {
            self.more(r, r.bottom() - 1, &format!("{skip} more below"));
        }
    }

    /// `live`: it is the newest of an agent at work.
    fn entry(&self, e: &[Entry], live: bool, w: usize) -> (Class, Vec<Line>) {
        let t = &self.t;
        match &e[0].what {
            What::Said(s) => (Class::Said, markdown(s, w, t)),
            What::Thought(s) if live => {
                let lines = wrap_plain(s.trim(), w, t.faint());
                let from = lines.len().saturating_sub(3);
                (Class::Said, lines[from..].to_vec())
            }
            What::Thought(_) => (Class::Said, vec![]),
            What::Told(s) => {
                let mut lines = wrap_plain(s, w.saturating_sub(3), t.text());
                for (i, l) in lines.iter_mut().enumerate() {
                    l.insert(0, Span::styled(if i == 0 { "▸ " } else { "  " }, t.hot()));
                    l.insert(0, Span::raw(TOLD));
                }
                (Class::Said, lines)
            }
            What::Note(s) => (Class::Tool, wrap_plain(&capital(s), w, t.dim())),
            What::Tool(_) if e.len() > 1 => {
                let tools: Vec<&Tool> = e
                    .iter()
                    .filter_map(|e| {
                        if let What::Tool(t) = &e.what {
                            Some(t)
                        } else {
                            None
                        }
                    })
                    .collect();
                (
                    Class::Tool,
                    vec![vec![Span::styled(fit(&merged(&tools), w), t.dim())]],
                )
            }
            What::Tool(tool) => (Class::Tool, self.tool(tool, w, live)),
        }
    }

    fn tool(&self, tool: &Tool, w: usize, live: bool) -> Vec<Line> {
        let t = &self.t;
        let ok = tool.ok.filter(|_| {
            self.view
                .time
                .is_none_or(|h| tool.ended.is_none_or(|e| e <= h))
        });
        let running = ok.is_none();
        let verb = if running { tool.now } else { tool.done };
        let glow = mix(t.hot, t.ground, breath(self.now, 0, self.view.still) * 0.35);
        let style = if running && live {
            Style::new().fg(glow)
        } else {
            t.dim()
        };
        let mut line: Line = vec![Span::styled(verb, style)];
        let mut tail: Line = vec![];
        if tool.added > 0 {
            tail.push(Span::styled(format!("  +{}", tool.added), t.pass()));
        }
        if tool.removed > 0 {
            tail.push(Span::styled(format!("  -{}", tool.removed), t.gone()));
        }
        // An edited test file has not passed anything.
        let ran = matches!(tool.now, "Running" | "Checking with");
        let test = ["test", "check", "clippy", "lint", "tsc"]
            .iter()
            .any(|w| tool.object.contains(w));
        match ok {
            Some(false) => tail.push(Span::styled("  failed", t.gone())),
            Some(true) if test && ran => tail.push(Span::styled("  passed", t.pass())),
            _ => {}
        }
        let used = width(verb) + 1 + tail.iter().map(|s| width(&s.content)).sum::<usize>();
        let object = fit(&tool.object, w.saturating_sub(used));
        if !object.is_empty() {
            line.push(Span::styled(
                format!(" {object}"),
                if tool.quiet && !running {
                    t.dim()
                } else {
                    t.text()
                },
            ));
        }
        line.extend(tail);
        let mut out = vec![line];
        if (running && self.view.time.is_none()) || ok == Some(false) {
            let lines: Vec<&str> = tool
                .output
                .lines()
                .filter(|l| !l.trim().is_empty())
                .collect();
            for l in &lines[lines.len().saturating_sub(TAIL)..] {
                out.push(vec![Span::styled(
                    format!("  {}", fit(l, w.saturating_sub(2))),
                    t.faint(),
                )]);
            }
        }
        out
    }

    // ------------------------------------------------------------ overviews

    fn job(&mut self, r: Rect, job: &Job) {
        let t = self.t;
        let all: Vec<&Agent> = self.crew.of(job.id).collect();
        let kind = match job.kind {
            Kind::Helpers => "What the helpers found",
            Kind::Race => "The lanes",
            Kind::Workflow => "Workflow",
        };
        put(self.buf, r, r.x, r.y, kind, t.strong());
        let w = r.width as usize;
        let mut y = r.y + 2;
        if !job.phases.is_empty() {
            let names = job
                .phases
                .iter()
                .map(|p| width(p))
                .max()
                .unwrap_or(0)
                .min(w / 3) as u16;
            for (i, p) in job.phases.iter().enumerate() {
                if y >= r.bottom() {
                    return;
                }
                let mine: Vec<&Agent> =
                    all.iter().copied().filter(|a| a.phase == Some(i)).collect();
                put(self.buf, r, r.x, y, &fit(p, names as usize), t.dim());
                let over = mine.iter().filter(|a| a.state.finished()).count();
                let tally = if mine.is_empty() {
                    "to come".into()
                } else {
                    format!("{over} of {}", mine.len())
                };
                let end = put_right(self.buf, r, y, &tally, t.faint());
                self.dots(
                    rect(r.x + names + 3, y, end.saturating_sub(r.x + names + 5), 1),
                    &mine,
                );
                y += 1;
            }
            y += 1;
        }
        let mut out: Vec<Line> = vec![];
        let head = |s: &str| vec![Span::styled(s.to_string(), t.dim())];
        let shared: Vec<_> = self.crew.shared(job.id).collect();
        if !shared.is_empty() {
            out.push(head("Changed by several"));
            for (p, who) in &shared {
                let who: Vec<&str> = who.iter().map(|a| a.title.as_str()).collect();
                let path = fit_path(&crate::text::one_line(&p.to_string_lossy()), w / 2);
                let rest = w.saturating_sub(width(&path) + 2);
                out.push(vec![
                    Span::styled(path, Style::new().fg(t.warm)),
                    Span::styled(format!("  {}", fit(&names(&who, 4), rest)), t.dim()),
                ]);
            }
            out.push(vec![]);
        }
        let mut files: Vec<_> = all.iter().flat_map(|a| &a.files).collect();
        if !files.is_empty() && job.kind != Kind::Race {
            let (add, del) = files
                .iter()
                .fold((0, 0), |n, f| (n.0 + f.added, n.1 + f.removed));
            files.sort_by(|a, b| a.path.cmp(&b.path));
            files.dedup_by(|a, b| a.path == b.path);
            out.push(vec![
                Span::styled(
                    format!("{} changed", count(files.len(), "file", "files")),
                    t.dim(),
                ),
                Span::styled(format!("  +{add}"), t.pass()),
                Span::styled(format!("  -{del}"), t.gone()),
            ]);
            out.push(vec![]);
        }
        // A workflow says for itself how it goes; otherwise the results do.
        if !job.log.is_empty() {
            out.push(head("Log"));
            for (at, l) in &job.log {
                let time = clock(at.saturating_sub(job.began));
                let mut lines = wrap_plain(l, w.saturating_sub(8), t.text());
                for (i, l) in lines.iter_mut().enumerate() {
                    let lead = if i == 0 {
                        format!("{time:<8}")
                    } else {
                        " ".repeat(8)
                    };
                    l.insert(0, Span::styled(lead, t.faint()));
                }
                out.extend(lines);
            }
        } else {
            for a in &all {
                out.extend(self.answer(a, w));
                out.push(vec![]);
            }
        }
        self.read(rect(r.x, y, r.width, r.bottom().saturating_sub(y)), &out);
    }

    fn phase(&mut self, r: Rect, job: &Job, index: usize) {
        let mine: Vec<&Agent> = self
            .crew
            .of(job.id)
            .filter(|a| a.phase.unwrap_or(usize::MAX) == index)
            .collect();
        let mine: Vec<&Agent> = match self.view.chosen {
            Some(Key::Done(..)) => mine.into_iter().filter(|a| a.state.good()).collect(),
            Some(Key::Planned(..)) => mine
                .into_iter()
                .filter(|a| a.state == State::Planned)
                .collect(),
            _ => mine,
        };
        let title = match self.view.chosen {
            Some(Key::Done(..)) => format!("{} done", mine.len()),
            Some(Key::Planned(..)) => format!("{} to come", mine.len()),
            _ => job.phases.get(index).cloned().unwrap_or_default(),
        };
        put(self.buf, r, r.x, r.y, &title, self.t.strong());
        let tokens: u64 = mine.iter().map(|a| a.tokens()).sum();
        if tokens > 0 {
            put_right(
                self.buf,
                r,
                r.y,
                &format!("{} tokens", short(tokens)),
                self.t.faint(),
            );
        }
        let lines = self.results(&mine, r.width as usize);
        self.read(rect(r.x, r.y + 2, r.width, r.height - 2), &lines);
    }

    /// An agent with what came out, in full as far as that is short.
    fn answer(&self, a: &Agent, w: usize) -> Vec<Line> {
        let t = &self.t;
        let (m, ms) = super::mark(a.state, t, 0.0);
        let mut head = vec![
            Span::styled(format!("{m} "), ms),
            Span::styled(a.title.clone(), t.strong()),
        ];
        let mut facts = vec![a.who.clone()];
        facts.extend(a.took(self.now).map(clock));
        facts.extend(dollars(std::iter::once(a)));
        head.push(Span::styled(format!("  {}", facts.join("  ")), t.faint()));
        let mut out = vec![head];
        if a.state == State::Failed || a.kept {
            let (text, style) = if a.kept {
                ("Kept".into(), t.pass())
            } else {
                (capital(&a.activity()), t.gone())
            };
            out.extend(wrap_plain(&text, w.saturating_sub(2), style));
        }
        if !a.files.is_empty() {
            out.push(self.files(a, w.saturating_sub(2)).swap_remove(0));
        }
        let said = a.entries.iter().rev().find_map(|e| match &e.what {
            What::Said(s) if !s.trim().is_empty() => Some(s.as_str()),
            _ => None,
        });
        if let Some(s) = Some(a.result.as_str()).filter(|r| !r.is_empty()).or(said) {
            let mut lines = markdown(s, w.saturating_sub(2).min(super::COLUMN as usize), t);
            if lines.len() > 8 {
                lines.truncate(7);
                lines.push(vec![Span::styled("…", t.faint())]);
            }
            out.extend(lines);
        }
        for l in &mut out[1..] {
            l.insert(0, Span::raw("  "));
        }
        out
    }

    /// One line for each agent: its name and what came out.
    fn results(&self, agents: &[&Agent], w: usize) -> Vec<Line> {
        let t = &self.t;
        let names = agents
            .iter()
            .map(|a| width(&a.title))
            .max()
            .unwrap_or(0)
            .min(w * 2 / 5);
        let line = |a: &&Agent| {
            let (m, ms) = super::mark(a.state, t, 0.0);
            let name = fit(&a.title, names);
            let gap = " ".repeat(names - width(&name) + 2);
            let q = self.crew.questions.iter().find(|q| q.agent == a.id);
            let text = q.map_or_else(|| a.activity(), |q| q.text.clone());
            let style = if a.state == State::Failed {
                t.gone()
            } else {
                t.dim()
            };
            vec![
                Span::styled(format!("{m} "), ms),
                Span::styled(
                    name,
                    if a.state == State::Planned {
                        t.faint()
                    } else {
                        t.text()
                    },
                ),
                Span::styled(
                    format!("{gap}{}", fit(&text, w.saturating_sub(names + 4))),
                    style,
                ),
            ]
        };
        agents.iter().map(line).collect()
    }
}

/// Stands before a line the user wrote, so that it gets its ground. Has no width.
const TOLD: &str = "\u{0}";

#[derive(Clone, Copy, PartialEq)]
enum Class {
    None,
    Said,
    Tool,
}

/// The last `most` bytes or so, from the beginning of a word, still inside code if that is where they are.
fn ending(s: &str, most: usize) -> String {
    let mut from = s.len() - most;
    while !s.is_char_boundary(from) {
        from += 1;
    }
    let from = from + s[from..].find(['\n', ' ']).map_or(0, |i| i + 1);
    let fences = s[..from]
        .lines()
        .filter(|l| l.trim_start().starts_with("```"))
        .count();
    if fences % 2 == 1 {
        format!("```\n{}", &s[from..])
    } else {
        s[from..].to_string()
    }
}

/// "Read 4 files, searched twice".
fn merged(tools: &[&Tool]) -> String {
    let mut read: Vec<&str> = tools
        .iter()
        .filter(|t| t.done == "Read")
        .map(|t| t.object.as_str())
        .collect();
    read.sort_unstable();
    read.dedup();
    let searched = tools.iter().filter(|t| t.done == "Searched for").count();
    let mut parts = vec![];
    match read.as_slice() {
        [] => {}
        [a] => parts.push(format!("read {a}")),
        [a, b] => parts.push(format!("read {a} and {b}")),
        many => parts.push(format!("read {} files", many.len())),
    }
    match searched {
        0 => {}
        1 => parts.push("searched once".into()),
        2 => parts.push("searched twice".into()),
        n => parts.push(format!("searched {n} times")),
    }
    if parts.is_empty() {
        parts.push("looked around".into());
    }
    capital(&parts.join(", "))
}

/// A unified diff, one file after the other, and for each row the place in the files it shows.
pub(super) fn diff(text: &str, w: usize, t: &Theme) -> (Vec<Line>, Vec<Option<String>>) {
    let mut out: Vec<Line> = vec![];
    let mut places: Vec<Option<String>> = vec![];
    let mut file = "";
    let (mut old, mut new) = (0u32, 0u32);
    let mut inside = false;
    for l in text.lines() {
        if let Some(rest) = l.strip_prefix("diff --git ") {
            inside = false;
            if !out.is_empty() {
                out.push(vec![]);
            }
            file = rest.rsplit(" b/").next().unwrap_or(rest);
            out.push(vec![Span::styled(fit_path(file, w), t.strong())]);
        } else if let Some(rest) = l.strip_prefix("@@ ") {
            if inside {
                out.push(vec![Span::styled("     …", t.faint())]);
            }
            inside = true;
            let mut n = rest
                .split_whitespace()
                .filter_map(|p| p[1..].split(',').next()?.parse().ok());
            (old, new) = (n.next().unwrap_or(0), n.next().unwrap_or(0));
        } else if inside {
            let (sign, body) = match l.chars().next() {
                Some('+') => ('+', &l[1..]),
                Some('-') => ('-', &l[1..]),
                Some(' ') => (' ', &l[1..]),
                _ => continue,
            };
            let (n, style, ground) = match sign {
                '+' => (new, t.pass(), Some(t.pass_bg)),
                '-' => (old, t.gone(), Some(t.gone_bg)),
                _ => (new, t.dim(), None),
            };
            places.resize(out.len(), None);
            places.resize(
                out.len() + chop(body, w.saturating_sub(7).max(4)).len(),
                Some(format!("{file}:{n}")),
            );
            old += (sign != '+') as u32;
            new += (sign != '-') as u32;
            let room = w.saturating_sub(7).max(4);
            let on = |s: Style| ground.map_or(s, |g| s.bg(g));
            // All of it: what is cut off cannot be judged.
            for (i, body) in chop(body, room).into_iter().enumerate() {
                let (n, sign) = if i == 0 {
                    (n.to_string(), sign)
                } else {
                    (String::new(), ' ')
                };
                let fill = " ".repeat(room - width(&body));
                out.push(vec![
                    Span::styled(format!("{n:>4} "), t.faint()),
                    Span::styled(format!("{sign} "), on(style)),
                    Span::styled(body, on(if ground.is_some() { t.text() } else { t.dim() })),
                    Span::styled(fill, on(Style::new())),
                ]);
            }
        } else if l.starts_with("new file")
            || l.starts_with("deleted file")
            || l.starts_with("Binary")
            || l.contains(" mode ")
        {
            out.push(vec![Span::styled(fit(l, w), t.faint())]);
        } else if l.starts_with('…') {
            out.push(vec![Span::styled(l.to_string(), t.faint())]);
        }
    }
    if out.is_empty() {
        out.push(vec![Span::styled("No changes", t.dim())]);
    }
    (out, places)
}
