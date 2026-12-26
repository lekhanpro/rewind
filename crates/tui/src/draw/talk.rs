//! The conversation: one block per message or tool call, each laid out once and kept, so a long session costs no
//! more than a short one.

use super::{hunks, number, race, verbs};
use crate::{
    app::{App, At, Extra, LiveTool, Run},
    clean::{clean, fit, fit_end, one_line, visible_name, width},
    diff::DiffFile,
    md,
    row::{Act, Row, folded, seen, spans, styled, wrap, wrap_plain},
    theme::{Theme, mix},
    verdict::Verdict,
};
use ratatui::{
    style::{Modifier, Style},
    text::Span,
};
use rw_core::*;
use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    rc::Rc,
    time::Duration,
};

/// Rows of a diff, a failure or an answer that show without asking.
const DIFF_ROWS: usize = 12;
const FAIL_ROWS: usize = 5;
/// What the user pasted shows this much of itself.
const SAID_ROWS: usize = 10;
const LIVE_ROWS: usize = 3;
/// The narrowest conversation that has room for the time of a prompt.
const TIMED: usize = 60;
const NOTICE_ROWS: usize = 40;
const OPEN_ROWS: usize = 400;
pub const SHELL_SAID: &str = "I ran this command in the project myself:\n\n$ ";

#[derive(Default)]
pub struct Talk {
    cache: HashMap<u64, Rc<Vec<Row>>>,
    blocks: Vec<Block>,
    pub total: usize,
    stamp: (u64, usize),
    /// First row in view, or None to stay at the end.
    top: Option<usize>,
    /// Rows still to travel, for an eased scroll.
    glide: f32,
    height: usize,
    pub live: usize,
    still: bool,
    /// The first row in view when it was last at the end.
    first: usize,
}

struct Block {
    key: u64,
    rows: Rc<Vec<Row>>,
    start: usize,
    step: StepId,
    /// The step whose diff would complete this block.
    wants: Option<StepId>,
}

impl Talk {
    pub fn forget(&mut self) {
        self.cache.clear();
        self.stamp = (0, 0);
    }
    pub fn follow(&mut self) {
        self.top = None;
        self.glide = 0.0;
        self.still = true;
        self.first = 0;
    }
    pub fn away(&self) -> bool {
        self.top.is_some()
    }
    pub fn moving(&self) -> bool {
        self.glide != 0.0
    }
    pub fn tick(&mut self, dt: Duration) {
        if self.glide != 0.0 {
            self.glide *= (-dt.as_secs_f32() / 0.045).exp();
            if self.glide.abs() < 0.4 {
                self.glide = 0.0;
            }
        }
    }
    fn bottom(&self) -> usize {
        (self.total + self.live).saturating_sub(self.height)
    }
    pub fn scroll_by(&mut self, by: isize, _now: Duration) {
        let old = self.top.unwrap_or(self.bottom());
        let new = old.saturating_add_signed(by).min(self.bottom());
        self.top = (new < self.bottom()).then_some(new);
        self.glide += old as f32 - new as f32;
    }
    /// At once, while a selection grows past the edge.
    pub fn jump_by(&mut self, by: isize) {
        self.scroll_by(by, Duration::ZERO);
        self.glide = 0.0;
    }
    pub fn page(&mut self, by: isize, now: Duration) {
        let rows = self.height.saturating_sub(3).max(1) as isize;
        self.scroll_by(by * rows, now);
    }
    pub fn go_to_top(&mut self, now: Duration) {
        self.scroll_by(-(self.total as isize), now);
        // Far jumps only show their end.
        self.glide = self.glide.min(self.height as f32);
    }
    /// Keep what is above row `_y` of the screen where it is while something below opens or closes.
    pub fn hold(&mut self, _y: usize) {
        self.top = Some(self.top.unwrap_or(self.bottom()));
        self.glide = 0.0;
    }
    /// Row `i` in the upper part of the view, above the lists that open over the composer.
    pub fn show(&mut self, i: usize) {
        let top = i.saturating_sub(self.height / 4);
        self.top = (top < self.bottom()).then_some(top);
        self.glide = 0.0;
    }
    /// How many empty rows to put at the end, so that the text above does not come back down when a little of it has
    /// folded, or a line below has gone. The next lines take their place.
    pub fn slack(&mut self, height: usize, live: usize) -> usize {
        const MOST: usize = 6;
        let bottom = (self.total + live).saturating_sub(height);
        let gap = self.first.saturating_sub(bottom);
        if self.top.is_some() || gap > MOST {
            self.first = bottom;
            return 0;
        }
        self.first = self.first.max(bottom);
        gap
    }
    /// The first row to show, for a view of this height.
    pub fn view(&mut self, height: usize, live: usize, still: bool) -> usize {
        let before = self.bottom();
        (self.height, self.live) = (height, live);
        let bottom = self.bottom();
        if self.top.is_some_and(|t| t >= bottom) {
            self.top = None;
        }
        // What is added at the end slides in instead of jumping.
        if self.top.is_none() && !self.still && bottom > before + 1 {
            self.glide -= ((bottom - before) as f32).min(height as f32 / 2.0);
        }
        self.still = false;
        if still {
            self.glide = 0.0;
        }
        let at = self.top.unwrap_or(bottom) as f32 + self.glide;
        (at.round().max(0.0) as usize).min(bottom)
    }
    /// The step that row `i` belongs to.
    pub fn step(&self, i: usize) -> Option<StepId> {
        let b = self
            .blocks
            .partition_point(|b| b.start <= i)
            .checked_sub(1)?;
        Some(self.blocks[b].step)
    }
    /// Row `i` counted from the top of the conversation.
    pub fn row(&self, i: usize) -> Option<&Row> {
        let b = self
            .blocks
            .partition_point(|b| b.start <= i)
            .checked_sub(1)?;
        self.blocks[b].rows.get(i - self.blocks[b].start)
    }
}

pub fn key(what: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    what.hash(&mut h);
    h.finish()
}

/// What stands in the conversation, before it is laid out.
enum Item<'a> {
    Said(StepId),
    Shell(StepId),
    Text(StepId, usize),
    /// What the engine or a hook told the model.
    Added(StepId, usize),
    Attached(StepId, usize),
    Quiet(Vec<(StepId, &'a ToolCall)>),
    Tool(StepId, usize, usize),
    /// Files that changed without a call to blame.
    Loose(StepId),
    Extra(usize),
    Race(u32),
}

/// Bring the blocks up to date. Cheap when nothing changed.
pub fn lay_out(app: &mut App, w: usize) {
    if app.talk.stamp == (app.version, w) {
        return;
    }
    if app.talk.stamp.1 != w || app.talk.cache.len() > 6000 {
        app.talk.cache.clear();
        app.talk.first = 0;
    }
    // The first whole block in view stays where it is, whatever grows above it.
    let anchor = app.talk.top.and_then(|t| {
        let b = app.talk.blocks.iter().find(|b| b.start >= t)?;
        Some((b.key, b.start - t))
    });
    let mut cache = std::mem::take(&mut app.talk.cache);
    let mut blocks: Vec<Block> = vec![];
    let mut at = 0;
    let mut tight = false;
    for item in items(app) {
        let (key, toggle, wants) = identity(app, &item);
        let rows = cache
            .entry(key)
            .or_insert_with(|| Rc::new(rows(app, &item, toggle, w)))
            .clone();
        if rows.is_empty() {
            continue;
        }
        let loud = matches!(&item, Item::Extra(i) if matches!(app.extras[*i].1, Extra::Error(_)));
        let now_tight = rows.len() == 1
            && !loud
            && !matches!(item, Item::Said(_) | Item::Added(..) | Item::Text(..));
        // Lines about what was done stand together; everything else gets air.
        let gap = !blocks.is_empty() && !(tight && now_tight);
        at += gap as usize;
        tight = now_tight;
        blocks.push(Block {
            key,
            start: at,
            step: step_of(app, &item),
            rows: rows.clone(),
            wants,
        });
        at += rows.len();
    }
    let talk = &mut app.talk;
    if let Some((key, gap)) = anchor
        && let Some(b) = blocks.iter().find(|b| b.key == key)
    {
        talk.top = Some(b.start.saturating_sub(gap));
    }
    (talk.cache, talk.blocks, talk.total, talk.stamp) = (cache, blocks, at, (app.version, w));
}

/// Diffs that the rows in view are waiting for.
pub fn wanted(app: &mut App, from: usize, to: usize) {
    let wants: Vec<StepId> = app
        .talk
        .blocks
        .iter()
        .filter(|b| b.start < to && b.start + b.rows.len() >= from)
        .filter_map(|b| b.wants)
        .collect();
    for s in wants {
        app.ask_diff(s, false);
    }
}

fn step_of(app: &App, item: &Item) -> StepId {
    match item {
        Item::Said(s)
        | Item::Shell(s)
        | Item::Text(s, _)
        | Item::Added(s, _)
        | Item::Attached(s, _)
        | Item::Tool(s, ..)
        | Item::Loose(s) => *s,
        // A merged line counts for the last of its steps.
        Item::Quiet(l) => l.last().map_or(ROOT, |l| l.0),
        Item::Extra(i) => app.extras[*i].0,
        Item::Race(r) => app.races.get(r).map_or(ROOT, |r| r.from),
    }
}

fn tip(app: &App) -> StepId {
    match app.race_view.and_then(|r| app.races.get(&r)) {
        Some(r) => r.from,
        None => app.anchor(),
    }
}

fn items(app: &App) -> Vec<Item<'_>> {
    let path = app.tree.path(tip(app));
    let mut extras: HashMap<StepId, Vec<usize>> = HashMap::new();
    for (i, (s, _)) in app.extras.iter().enumerate() {
        extras.entry(*s).or_default().push(i);
    }
    let mut out: Vec<Item> = vec![];
    for (n, &id) in path.iter().enumerate() {
        let step = &app.tree.steps[id as usize];
        for (mi, m) in step.messages.iter().enumerate() {
            match m {
                Message::Files { .. } => out.push(Item::Attached(id, mi)),
                Message::User { .. } if step.layer.is_some() => out.push(Item::Shell(id)),
                // Hooks and the engine speak in between, and that is no prompt.
                Message::User { text } if mi > 0 || !by_user(text) => {
                    out.push(Item::Added(id, mi));
                }
                Message::User { .. } => out.push(Item::Said(id)),
                Message::Assistant { text, calls, .. } => {
                    if !text.trim().is_empty() {
                        out.push(Item::Text(id, mi));
                    }
                    for (ci, c) in calls.iter().enumerate() {
                        let ok = result(step, &c.id).is_none_or(|r| r.1);
                        if verbs::quiet(c).is_some() && ok {
                            if let Some(Item::Quiet(list)) = out.last_mut() {
                                list.push((id, c));
                            } else {
                                out.push(Item::Quiet(vec![(id, c)]));
                            }
                        } else if c.name != "todo" || !ok {
                            out.push(Item::Tool(id, mi, ci));
                        }
                    }
                }
                Message::Tool { .. } => {}
            }
        }
        if !loose(step).is_empty() {
            out.push(Item::Loose(id));
        }
        for &i in extras.get(&id).into_iter().flatten() {
            out.push(Item::Extra(i));
        }
        let next = path.get(n + 1).map(|&s| app.tree.steps[s as usize].run);
        for (rid, r) in app
            .races
            .iter()
            .filter(|(_, r)| r.from == id && r.over.is_some())
        {
            if app.race_view == Some(*rid) || next.is_some_and(|n| r.runs.contains(&n)) {
                out.push(Item::Race(*rid));
            }
        }
    }
    out
}

/// Changes by an edit tool whose call names another path, so nothing else would show them.
fn loose(step: &Step) -> Vec<&Change> {
    let calls: Vec<&ToolCall> = step
        .messages
        .iter()
        .flat_map(|m| match m {
            Message::Assistant { calls, .. } => calls.as_slice(),
            _ => &[],
        })
        .collect();
    if step.kind != StepKind::Model {
        return vec![];
    }
    let shell = calls.iter().any(|c| verbs::command(c).is_some());
    step.changes
        .iter()
        .filter(|c| {
            if c.by_shell && shell {
                return false;
            }
            !calls.iter().any(|t| owns(t, c))
        })
        .collect()
}

/// Whether this edit tool made this change.
fn owns(call: &ToolCall, c: &Change) -> bool {
    let p = verbs::path(call).trim_start_matches("./");
    matches!(call.name.as_str(), "write" | "edit") && c.path.to_string_lossy() == p
}

fn result<'a>(step: &'a Step, id: &str) -> Option<(&'a str, bool)> {
    step.messages.iter().find_map(|m| match m {
        Message::Tool {
            call_id,
            output,
            ok,
        } if call_id == id => Some((output.as_str(), *ok)),
        _ => None,
    })
}

/// The cache key of an item, the key that opens and closes it, and the step whose diff it still lacks.
fn identity(app: &App, item: &Item) -> (u64, u64, Option<StepId>) {
    let diff = |s: StepId| {
        let step = &app.tree.steps[s as usize];
        let has = app.diffs.contains_key(&(s, false));
        let wants = step.layer.is_some() && !step.changes.is_empty();
        (has, (wants && !has).then_some(s))
    };
    let (id, state, wants) = match item {
        Item::Said(s) => (key((1, s)), 0, None),
        Item::Text(s, m) => (key((2, s, m)), 0, None),
        Item::Added(s, m) => (key((10, s, m)), 0, None),
        Item::Attached(s, m) => (key((9, s, m)), 0, None),
        Item::Quiet(l) => (key((3, l[0].0, &l[0].1.id)), key(l.len()), None),
        Item::Tool(s, m, c) => {
            let (has, wants) = diff(*s);
            (key((4, s, m, c)), has as u64, wants)
        }
        Item::Loose(s) => {
            let (has, wants) = diff(*s);
            (key((5, s)), has as u64, wants)
        }
        Item::Shell(s) => {
            let (has, wants) = diff(*s);
            (key((6, s)), has as u64, wants)
        }
        Item::Extra(i) => {
            // A second check of the same step stands where the first one stood.
            let state = key((app.extras.len(), format!("{:?}", app.extras[*i].1)));
            (key((7, i, app.extras[*i].0)), state, None)
        }
        Item::Race(r) => (key((8, r)), app.version, None),
    };
    let open = app.detail != app.toggled.contains(&id);
    (key((id, state, open)), id, wants)
}

fn rows(app: &App, item: &Item, toggle: u64, w: usize) -> Vec<Row> {
    let t = &app.theme;
    let open = app.detail != app.toggled.contains(&toggle);
    let mut out = match item {
        Item::Said(s) => match app.tree.steps[*s as usize].messages.first() {
            Some(Message::User { text }) => {
                let step = &app.tree.steps[*s as usize];
                let typed = step.typed.as_ref();
                let mut rows = said(&clean(typed.unwrap_or(text)), w, t);
                let at = step.at;
                if let Some(first) = rows.first_mut().filter(|_| at > 0 && w >= TIMED) {
                    first.right = Some((time_of(at), t.faint()));
                }
                if let Some(last) = fold(&mut rows, open, t) {
                    rows[last].act = Some(Act::Toggle(toggle));
                }
                if typed.is_some() {
                    // What the command stands for. The model got only that.
                    if open {
                        rows.push(Row::default());
                        rows.extend(wrap_plain(clean(text).trim_end(), w, t.dim()));
                    }
                    rows[0].act = Some(Act::Toggle(toggle));
                }
                rows
            }
            _ => vec![],
        },
        Item::Text(s, m) => match &app.tree.steps[*s as usize].messages[*m] {
            Message::Assistant { text, .. } => md::render(&clean(text), w, t),
            _ => vec![],
        },
        Item::Added(s, m) => match &app.tree.steps[*s as usize].messages[*m] {
            Message::User { text } => added(&app.tree.steps[*s as usize], *m, text, open, w, t),
            _ => vec![],
        },
        Item::Attached(s, m) => match &app.tree.steps[*s as usize].messages[*m] {
            Message::Files { files } => files.iter().map(|f| attached(f, w, t)).collect(),
            _ => vec![],
        },
        Item::Quiet(list) => quiet_rows(app, list, open, w),
        Item::Tool(s, m, c) => {
            let step = &app.tree.steps[*s as usize];
            let Message::Assistant { calls, .. } = &step.messages[*m] else {
                return vec![];
            };
            tool_rows(app, step, &calls[*c], calls, open, w)
        }
        Item::Loose(s) => {
            let step = &app.tree.steps[*s as usize];
            let list = loose(step);
            changed_rows(app, step, &list, "", open, w)
        }
        Item::Shell(s) => shell_rows(app, &app.tree.steps[*s as usize], open, w),
        Item::Extra(i) => extra_rows(app, &app.extras[*i].1, open, w),
        Item::Race(r) => race::folded(app, *r, w),
    };
    for r in &mut out {
        if r.act.is_none() && !matches!(item, Item::Said(_) | Item::Text(..)) {
            r.act = Some(Act::Toggle(toggle));
        }
    }
    out
}

/// What the engine or a hook told the model, in a few words. All of it when it is opened.
fn added(step: &Step, m: usize, text: &str, open: bool, w: usize, t: &Theme) -> Vec<Row> {
    let text = clean(text);
    let (first, rest) = text.split_once('\n').unwrap_or((&text, ""));
    let name = match first.trim_matches(['[', ']']) {
        // The title of a step is about its first message.
        _ if m == 0 && !step.title.starts_with('[') => &step.title,
        name => name.trim_start_matches("Rewind: "),
    };
    let mut out = vec![Row::text(fit(name, w), t.dim())];
    if open {
        let rest = wrap_plain(rest.trim(), w.saturating_sub(2), t.faint());
        out.extend(rest.into_iter().map(|r| r.indent(2)));
    }
    out
}

/// Leaves only the beginning of something long, and says so in the last row, which is returned.
fn fold(rows: &mut Vec<Row>, open: bool, t: &Theme) -> Option<usize> {
    let cut = rows.len().saturating_sub(SAID_ROWS);
    if cut < 3 {
        return None;
    }
    let what = if open {
        "show less".to_string()
    } else {
        format!("{} more lines", number(cut as u64))
    };
    if !open {
        rows.truncate(SAID_ROWS);
    }
    let mut last = Row::text(what, t.dim());
    (last.fill, last.wide) = (Some((t.said, 0)), true);
    rows.push(last);
    Some(rows.len() - 1)
}

/// When something was said, on the clock of the user. With the day when that was not today.
pub fn time_of(at: u64) -> String {
    let zone = jiff::tz::TimeZone::system();
    let on =
        |ms: u64| jiff::Timestamp::from_millisecond(ms as i64).map(|t| t.to_zoned(zone.clone()));
    let (Ok(then), Ok(now)) = (on(at), on(now_ms())) else {
        return String::new();
    };
    let form = match (then.date() == now.date(), then.year() == now.year()) {
        (true, _) => "%H:%M",
        (_, true) => "%-d %b %H:%M",
        _ => "%-d %b %Y",
    };
    then.strftime(form).to_string()
}

/// What the user said: a soft strip across the screen.
pub fn said(text: &str, w: usize, t: &Theme) -> Vec<Row> {
    // The time stands at the end of the first row.
    let room = if w >= TIMED { w - 14 } else { w };
    let mut out = wrap_plain(text.trim_end(), room, t.text());
    for (i, r) in out.iter_mut().enumerate() {
        r.fill = Some((t.said, 0));
        r.wide = true;
        if i == 0 {
            r.mark = Some(('▸', t.hot()));
        }
    }
    out
}

pub fn counts(added: u32, removed: u32, t: &Theme) -> Vec<Span<'static>> {
    let mut out = vec![];
    if added > 0 || removed == 0 {
        out.push(Span::styled(format!("  +{added}"), t.pass));
    }
    if removed > 0 {
        let gap = if out.is_empty() { "  " } else { " " };
        out.push(Span::styled(format!("{gap}-{removed}"), t.gone));
    }
    out
}

fn attached(f: &Media, w: usize, t: &Theme) -> Row {
    let kind = f.mime.rsplit('/').next().unwrap_or("");
    let tail = vec![Span::styled(
        format!("  {}", fit(&one_line(kind), 12)),
        t.faint(),
    )];
    line("Attached", &visible_name(&f.name), true, tail, w, t)
}

/// "2 errors, 1 warning", and where they are.
fn found_rows(items: &[Diagnostic], open: bool, w: usize, t: &Theme) -> Vec<Row> {
    let count = |s: Severity| items.iter().filter(|d| d.severity == s).count();
    let words = [
        (Severity::Error, "error"),
        (Severity::Warning, "warning"),
        (Severity::Hint, "hint"),
    ];
    let sum: Vec<String> = words
        .iter()
        .filter_map(|&(s, word)| match count(s) {
            0 => None,
            1 => Some(format!("1 {word}")),
            n => Some(format!("{n} {word}s")),
        })
        .collect();
    let bad = count(Severity::Error) > 0;
    let mut from: Vec<String> = vec![];
    for d in items {
        let source = one_line(&d.source);
        if !source.is_empty() && !from.contains(&source) {
            from.push(source);
        }
    }
    let source = from.join(", ");
    let mut out = vec![Row::new(vec![
        Span::styled(
            sum.join(", "),
            if bad {
                Style::new().fg(t.gone)
            } else {
                t.dim()
            },
        ),
        Span::styled(format!("  {}", fit(&source, 30)), t.faint()),
    ])];
    let most = if open { OPEN_ROWS } else { 5 };
    for d in items.iter().take(most) {
        let place = format!("{}:{}", visible_name(&d.path.to_string_lossy()), d.line);
        let place = fit_end(&place, w * 2 / 5);
        let room = w.saturating_sub(width(&place) + 4);
        // Only the first line; the rest is there when it is opened.
        let text = if open {
            one_line(&d.message)
        } else {
            one_line(d.message.lines().next().unwrap_or(""))
        };
        out.push(
            Row::new(vec![
                Span::styled(place, t.text()),
                Span::styled(format!("  {}", fit(&text, room)), t.dim()),
            ])
            .indent(2),
        );
    }
    if items.len() > most {
        out.push(more(items.len() - most, "finding", t));
    }
    out
}

/// Verb, object and what came of it, on one row.
fn line(verb: &str, what: &str, path: bool, tail: Vec<Span<'static>>, w: usize, t: &Theme) -> Row {
    let used: usize = tail.iter().map(|s| width(&s.content)).sum::<usize>() + width(verb) + 1;
    let room = w.saturating_sub(used);
    let what = if path {
        fit_end(what, room)
    } else {
        fit(what, room)
    };
    let mut spans = vec![
        Span::styled(format!("{verb} "), t.dim()),
        Span::styled(what, t.text()),
    ];
    spans.extend(tail);
    Row::new(spans)
}

fn more(n: usize, what: &str, t: &Theme) -> Row {
    let s = if n == 1 { "" } else { "s" };
    Row::text(format!("{} more {what}{s}", number(n as u64)), t.faint()).indent(2)
}

/// The end of an output, `max` rows of it. A short look leaves out empty lines and rulers, which say nothing.
fn tail_rows(text: &str, max: usize, w: usize, style: Style, t: &Theme) -> Vec<Row> {
    let text = text.trim_end();
    let mut rows: Vec<Row> = vec![];
    let mut cut = 0;
    let says = |l: &&str| max >= OPEN_ROWS || l.chars().any(|c| !" -=_~^*#+".contains(c));
    let lines: Vec<&str> = text.split('\n').filter(says).collect();
    for (i, l) in lines.iter().enumerate().rev() {
        let mut parts: Vec<Row> = folded(&styled(l, style), w.saturating_sub(2))
            .into_iter()
            .map(|r| r.indent(2))
            .collect();
        parts.reverse();
        // Never the end of a line without its beginning, unless that is all there is.
        if !rows.is_empty() && rows.len() + parts.len() > max {
            cut = i + 1;
            break;
        }
        rows.extend(parts);
        if rows.len() >= max {
            rows.truncate(max);
            cut = i;
            break;
        }
    }
    if cut > 0 {
        rows.push(more(cut, "line", t));
    }
    rows.reverse();
    rows
}

/// How much a line says about why something failed: what was wrong, how it ended, what it was about.
fn weight(line: &str) -> u8 {
    let l = line.trim();
    let low = l.to_lowercase();
    let counts = l.contains(|c: char| c.is_ascii_digit());
    let begins = |list: &[&str]| list.iter().any(|b| low.starts_with(b));
    if counts
        && ["failed", "failure", "passed", " errors", "errors="]
            .iter()
            .any(|w| low.contains(w))
        && !low.starts_with("fail:")
    {
        return 2;
    }
    if l.contains("Error:")
        || low.contains("panicked at")
        || low.contains("assertion")
        || low.contains("not found")
        || begins(&[
            "error", "e   ", "left:", "right:", "expected", "received", "actual",
        ])
    {
        return 3;
    }
    if begins(&["fail", "--- fail", "✕", "×", "✗", "not ok"]) || low.ends_with("failed") {
        1
    } else {
        0
    }
}

/// Why it failed, in as few rows as that takes: the errors and the sum of it, rather than whatever came last.
fn telling(text: &str, max: usize) -> (Vec<&str>, usize) {
    let says = |l: &&str| l.chars().any(|c| !" -=_~^*#+".contains(c));
    let lines: Vec<&str> = text.lines().filter(says).collect();
    if lines.len() <= max {
        return (lines, 0);
    }
    let of = |w: u8| {
        lines
            .iter()
            .enumerate()
            .filter(move |(_, l)| weight(l) == w)
            .map(|(i, _)| i)
    };
    let mut order: Vec<usize> = of(2)
        .next_back()
        .into_iter()
        .chain(of(3))
        .chain(of(1))
        .chain(of(2).rev())
        .collect();
    if order.is_empty() {
        order = (0..lines.len()).rev().collect();
    }
    let mut seen = std::collections::HashSet::new();
    order.retain(|&i| seen.insert(lines[i].trim()));
    order.truncate(max);
    order.sort_unstable();
    let cut = lines.len() - order.len();
    (order.into_iter().map(|i| lines[i]).collect(), cut)
}

fn failure(text: &str, w: usize, t: &Theme) -> Vec<Row> {
    let (lines, cut) = telling(text, FAIL_ROWS);
    let mut out: Vec<Row> = match cut {
        // All of it is there, so nothing is cut inside a line either.
        0 => return tail_rows(text, 4 * FAIL_ROWS, w, t.dim(), t),
        _ => lines
            .iter()
            .map(|l| Row::text(fit(l, w.saturating_sub(2)), t.dim()).indent(2))
            .collect(),
    };
    out.push(all_of_it(cut, t));
    out
}

/// The last row of something that is folded, with the key that opens it.
fn all_of_it(cut: usize, t: &Theme) -> Row {
    let s = if cut == 1 { "" } else { "s" };
    Row::new(vec![
        Span::styled(format!("{} more line{s}  ", number(cut as u64)), t.faint()),
        Span::styled("ctrl+o", t.dim()),
    ])
    .indent(2)
}

/// Whether the files were good after this step, as far as a test that ran in it says. It says no more than the
/// conversation does: a pipe that ends well proves nothing about the test in it, and one that was refused nothing at all.
pub fn outcome(step: &Step) -> Option<Verdict> {
    let verdict = |call: &ToolCall, ok| Verdict {
        ok,
        command: match verbs::command(call) {
            Some(c) => one_line(c),
            None => "the check".into(),
        },
    };
    if let (Some(Message::User { text }), Some(_)) = (step.messages.first(), step.layer) {
        let rest = text.strip_prefix(SHELL_SAID)?;
        let (line, output) = rest.split_once("\n\n").unwrap_or((rest, ""));
        let call = ToolCall {
            id: String::new(),
            name: "bash".into(),
            args: serde_json::json!({ "command": line }),
        };
        let ok = without_code(output).1.is_none_or(|c| c == 0);
        return verbs::is_test(&call)
            .then_some(ok)
            .filter(|ok| !ok || verbs::tells(&call))
            .map(|ok| verdict(&call, ok));
    }
    let calls = step.messages.iter().filter_map(|m| match m {
        Message::Assistant { calls, .. } => Some(calls),
        _ => None,
    });
    let calls: Vec<&ToolCall> = calls.flatten().filter(|c| verbs::is_test(c)).collect();
    calls.into_iter().rev().find_map(|c| {
        result(step, &c.id)
            .filter(|r| r.1 || verbs::refused(c, r.0).is_none())
            .map(|r| r.1)
            .filter(|ok| !ok || verbs::tells(c))
            .map(|ok| verdict(c, ok))
    })
}

/// Output as the short view shows it: files of the project by their short names.
pub fn near(app: &App, text: &str) -> String {
    match app.root.to_str().filter(|r| r.len() > 1) {
        Some(root) => text.replace(&format!("{root}/"), ""),
        None => text.into(),
    }
}

/// Takes the engine's note on a failed check apart: how it ended, when that says more than "failed", and the last
/// lines it printed.
pub fn reason(note: &str) -> (Option<String>, Vec<&str>) {
    let Some(rest) = note.strip_prefix("Check failed, ") else {
        return (None, note.lines().collect());
    };
    let (how, end) = rest
        .split_once(". ")
        .unwrap_or((rest.trim_end_matches('.'), ""));
    let how = match how.strip_prefix("exit code ") {
        Some("1") => None,
        Some(code) => Some(format!(" with {code}")),
        None => Some(format!(", {how}")),
    };
    (how, end.split(" | ").filter(|l| !l.is_empty()).collect())
}

fn quiet_rows(app: &App, list: &[(StepId, &ToolCall)], open: bool, w: usize) -> Vec<Row> {
    let t = &app.theme;
    let calls: Vec<&ToolCall> = list.iter().map(|l| l.1).collect();
    let mut out = vec![Row::text(fit(&verbs::merged(&calls), w), t.dim())];
    if open {
        for (s, c) in list {
            let (_, did, what) = verbs::words(c);
            if list.len() > 1 {
                out.push(line(did, &what, true, vec![], w.saturating_sub(2), t).indent(2));
            }
            if let Some((text, _)) = result(&app.tree.steps[*s as usize], &c.id) {
                out.extend(content_rows(text, OPEN_ROWS / list.len().max(1), w, t));
            }
        }
    }
    out
}

/// File content, with what is hidden in it spelled out.
fn content_rows(text: &str, max: usize, w: usize, t: &Theme) -> Vec<Row> {
    let lines: Vec<&str> = text.trim_end_matches('\n').split('\n').collect();
    let mut out: Vec<Row> = lines
        .iter()
        .take(max)
        .flat_map(|l| folded(&seen(l, t.dim(), t), w.saturating_sub(4)))
        .map(|r| r.indent(4))
        .collect();
    if lines.len() > max {
        out.push(more(lines.len() - max, "line", t).indent(2));
    }
    out
}

/// The end of a command's output says how it left; that is for the model.
fn without_code(out: &str) -> (&str, Option<i32>) {
    let end = out.trim_end();
    let Some(i) = end.rfind("[exit code ") else {
        return (end, None);
    };
    let code = end[i + 11..].strip_suffix(']').and_then(|c| c.parse().ok());
    match code {
        Some(c) => (end[..i].trim_end(), Some(c)),
        None => (end, None),
    }
}

fn verdict(ok: bool, test: bool, code: Option<i32>, t: &Theme) -> Vec<Span<'static>> {
    match (ok, test) {
        (true, true) => vec![Span::styled("  passed", t.pass)],
        (true, false) => vec![],
        (false, _) => {
            let code = code
                .filter(|&c| c != 1)
                .map_or(String::new(), |c| format!(" with {c}"));
            vec![Span::styled(format!("  failed{code}"), t.gone)]
        }
    }
}

/// The one row for a call that was never made, or that the sandbox kept from doing anything. Neither is a failure of the
/// work, so nothing is red, and what the model was told about it only shows when the row is opened.
fn held_back(call: &ToolCall, output: &str, w: usize, t: &Theme) -> Option<Row> {
    let (_, did, what) = verbs::words(call);
    let path = verbs::command(call).is_none();
    let (verb, why) = match verbs::refused(call, output) {
        Some(why) => (verbs::undone(call), why),
        // A test is about the files, whatever else went wrong in it.
        None if verbs::is_test(call) => return None,
        None => (did, verbs::blocked(output)?.to_string()),
    };
    let why = fit(&why, (w / 2).max(28));
    let tail = vec![Span::styled(format!("  {why}"), t.faint())];
    let mut row = line(verb, &what, path, tail, w, t);
    for s in &mut row.spans[..2] {
        s.style = t.dim();
    }
    Some(row)
}

fn tool_rows(
    app: &App,
    step: &Step,
    call: &ToolCall,
    all: &[ToolCall],
    open: bool,
    w: usize,
) -> Vec<Row> {
    let t = &app.theme;
    let (output, ok) = result(step, &call.id).unwrap_or(("", true));
    let (_, did, what) = verbs::words(call);
    if let Some(row) = (!ok).then(|| held_back(call, output, w, t)).flatten() {
        let mut out = vec![row];
        if open {
            out.extend(tail_rows(&clean(output), OPEN_ROWS, w, t.dim(), t));
        }
        // It may have changed files before it was stopped.
        let made: Vec<_> = step.changes.iter().filter(|c| c.by_shell).collect();
        let last = all.iter().rev().find(|c| verbs::command(c).is_some());
        if last.is_some_and(|l| l.id == call.id) {
            out.extend(changed_rows(
                app,
                step,
                &made,
                "changed by the command",
                open,
                w,
            ));
        }
        return out;
    }
    let halted = verbs::stopped(output).filter(|_| !ok);
    if let Some(text) = halted {
        // The user did that, so it is no failure.
        let tail = vec![Span::styled("  stopped", t.faint())];
        let mut out = vec![line(did, &what, false, tail, w, t)];
        if !text.is_empty() {
            let most = if open { OPEN_ROWS } else { LIVE_ROWS };
            out.extend(tail_rows(&clean(text), most, w, t.dim(), t));
        }
        return out;
    }
    let mut out = vec![];
    if let Some(cmd) = verbs::command(call) {
        let output = clean(output);
        let (text, code) = without_code(&output);
        let mut tail = verdict(ok, verbs::tells(call), code, t);
        if ok && !open {
            tail.extend(how_much(text, t));
        }
        out.push(line(did, &what, false, tail, w, t));
        if open {
            if width(&what) + 5 > w || cmd.contains('\n') {
                out.extend(
                    wrap_plain(&clean(cmd), w - 2, t.text())
                        .into_iter()
                        .map(|r| r.indent(2)),
                );
            }
            out.extend(tail_rows(text, OPEN_ROWS, w, t.dim(), t));
        } else if !ok {
            out.extend(failure(&near(app, text), w, t));
        }
        // Which command of several did it is not known, so they are named after the last one.
        let last = all.iter().rev().find(|c| verbs::command(c).is_some());
        if last.is_some_and(|l| l.id == call.id) {
            let made: Vec<_> = step.changes.iter().filter(|c| c.by_shell).collect();
            out.extend(changed_rows(
                app,
                step,
                &made,
                "changed by the command",
                open,
                w,
            ));
        }
        return out;
    }
    if ok
        && !open
        && call.name == "task"
        && let Some((how, act)) = helper(app, call)
    {
        return vec![line(did, &what, false, how, w, t).act(act)];
    }
    let change = step.changes.iter().find(|c| owns(call, c));
    match change {
        Some(c) if ok => {
            out.push(line(
                did,
                &visible_name(&what),
                true,
                counts(c.added, c.removed, t),
                w,
                t,
            ));
            // Several edits of one file share its diff, which goes with the last of them.
            let last = all.iter().rev().find(|x| owns(x, c));
            if last.is_some_and(|l| l.id == call.id) {
                out.extend(diff_rows(app, step, c, open, w));
            }
        }
        _ => {
            let text = clean(output);
            if let Some(did) = verbs::failed(call).filter(|_| !ok && !open) {
                out.push(line(did, &what, false, vec![], w, t));
                let why = Row::text(
                    fit(&first_reason(&near(app, &text)), w.saturating_sub(2)),
                    t.dim(),
                );
                out.push(why.indent(2));
                return out;
            }
            out.push(line(
                did,
                &what,
                change.is_some(),
                verdict(ok, false, None, t),
                w,
                t,
            ));
            if open {
                out.extend(tail_rows(&text, OPEN_ROWS, w, t.dim(), t));
            } else if ok && call.name == "ask" {
                // What was decided is worth more than that it was asked.
                out.extend(tail_rows(&verbs::answer(&text), 3, w, t.dim(), t));
            } else if !ok {
                out.extend(failure(&near(app, &text), w, t));
            }
        }
    }
    out
}

/// How much a command printed, as nothing of it is shown.
fn how_much(text: &str, t: &Theme) -> Option<Span<'static>> {
    let n = text.lines().filter(|l| !l.trim().is_empty()).count();
    (n > 1).then(|| Span::styled(format!("  {} lines", number(n as u64)), t.faint()))
}

/// What a person needs of a message that was written for the model: its first sentence.
fn first_reason(text: &str) -> String {
    let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let end = first.find(". ").unwrap_or(first.len());
    one_line(first[..end].trim_end_matches('.')).replace('`', "")
}

fn file_of<'a>(files: &'a [DiffFile], c: &Change) -> Option<&'a DiffFile> {
    let p = c.path.to_string_lossy();
    files.iter().find(|f| f.path == p)
}

fn diff_rows(app: &App, step: &Step, c: &Change, open: bool, w: usize) -> Vec<Row> {
    let t = &app.theme;
    let Some(files) = app.diffs.get(&(step.id, false)) else {
        return vec![];
    };
    let Some(f) = file_of(files, c) else {
        return vec![];
    };
    let (rows, cut) = match open {
        true => hunks::rows(f, OPEN_ROWS, w.saturating_sub(2), t),
        false => hunks::rows(&hunks::close(f), DIFF_ROWS, w.saturating_sub(2), t),
    };
    let mut rows: Vec<Row> = rows.into_iter().map(|r| r.indent(2)).collect();
    if cut > 0 {
        rows.push(all_of_it(cut, t));
    }
    rows
}

/// Files that no edit tool touched. Other agents never see these; here they are steps like any other.
fn changed_rows(
    app: &App,
    step: &Step,
    list: &[&Change],
    why: &str,
    open: bool,
    w: usize,
) -> Vec<Row> {
    let t = &app.theme;
    let mut out = vec![];
    let most = if open { list.len() } else { 6 };
    for (i, c) in list.iter().take(most).enumerate() {
        let mut tail = match c.kind {
            ChangeKind::Deleted => vec![Span::styled("  deleted", t.gone)],
            _ => counts(c.added, c.removed, t),
        };
        if i == 0 && !why.is_empty() {
            tail.push(Span::styled(format!("  {why}"), t.faint()));
        }
        let name = visible_name(&c.path.to_string_lossy());
        let mut row = line("", &name, true, tail, w.saturating_sub(2), t);
        row.spans[0] = Span::styled("◂ ", t.hot());
        out.push(row.indent(2));
        // One file is worth showing at once; many are a list to open.
        if open || list.len() <= 2 {
            out.extend(
                diff_rows(app, step, c, open, w.saturating_sub(2))
                    .into_iter()
                    .map(|r| r.indent(2)),
            );
        }
    }
    if list.len() > most {
        out.push(more(list.len() - most, "file", t));
    }
    out
}

fn shell_rows(app: &App, step: &Step, open: bool, w: usize) -> Vec<Row> {
    let t = &app.theme;
    let Some(Message::User { text }) = step.messages.first() else {
        return vec![];
    };
    let text = clean(text);
    let rest = text.strip_prefix(SHELL_SAID).unwrap_or(&text);
    let (cmd, output) = rest.split_once("\n\n").unwrap_or((rest, ""));
    let (output, code) = without_code(output);
    let ok = code.is_none_or(|c| c == 0);
    let mut head = line(
        "",
        &one_line(cmd),
        false,
        verdict(ok, false, code, t),
        w.saturating_sub(2),
        t,
    );
    head.spans[0] = Span::styled("! ", t.hot());
    head.fill = Some((t.said, 0));
    head.wide = true;
    let mut out = vec![head.mark('▸', t.hot())];
    // The user asked to see this, so more of it shows.
    let max = if open { OPEN_ROWS } else { DIFF_ROWS };
    if !output.trim().is_empty() {
        out.extend(tail_rows(output, max, w, t.dim(), t));
    }
    let made: Vec<_> = step.changes.iter().collect();
    out.extend(changed_rows(
        app,
        step,
        &made,
        "changed by your command",
        open,
        w,
    ));
    out
}

fn extra_rows(app: &App, e: &Extra, open: bool, w: usize) -> Vec<Row> {
    let t = &app.theme;
    match e {
        Extra::Notice { title, text } => {
            let mut out = vec![Row::text(fit(title, w), t.strong())];
            let mut body: Vec<Row> = text
                .trim_end()
                .lines()
                .flat_map(|l| wrap(&super::page::coded(l, t.dim(), t), w, "", "", t.dim()))
                .collect();
            let cut = body
                .len()
                .saturating_sub(if open { OPEN_ROWS } else { NOTICE_ROWS });
            body.truncate(body.len() - cut);
            out.extend(body);
            if cut > 0 {
                out.push(more(cut, "line", t));
            }
            out
        }
        Extra::Error(text) => {
            let mut rows = wrap_plain(text.trim(), w, t.text());
            if let Some(r) = rows.first_mut() {
                r.mark = Some(('✕', Style::new().fg(t.gone)));
            }
            rows
        }
        Extra::Checked {
            command,
            passed,
            note,
        } => {
            let note = near(app, note);
            let (how, said) = reason(&note);
            let tail = if *passed {
                vec![Span::styled("  passed", t.pass)]
            } else {
                vec![Span::styled(
                    format!("  failed{}", how.unwrap_or_default()),
                    t.gone,
                )]
            };
            let mut out = vec![line("Checked with", command, false, tail, w, t)];
            if open && !said.is_empty() {
                out.extend(tail_rows(&said.join("\n"), OPEN_ROWS, w, t.dim(), t));
            } else if !said.is_empty() && !passed {
                out.extend(failure(&said.join("\n"), w, t));
            }
            out
        }
        Extra::Blame {
            step,
            command,
            before,
            said,
        } => {
            let red = Style::new().fg(t.gone);
            let head = format!("Step {step} broke it");
            let title = fit(
                &super::tape::title_of(app, *step),
                w.saturating_sub(width(&head) + 2),
            );
            let mut out = vec![
                Row::new(vec![
                    Span::styled(head, red.add_modifier(Modifier::BOLD)),
                    Span::styled(format!("  {title}"), t.text()),
                ])
                .mark('✕', red),
            ];
            let mut how = vec![];
            if !command.is_empty() {
                how.push(format!("Found with {command}."));
            }
            if let Some(b) = before {
                how.push(format!("Step {b} still passed."));
            }
            let line = how.join(" ");
            let how = if width(&line) <= w { vec![line] } else { how };
            out.extend(
                how.iter()
                    .filter(|l| !l.is_empty())
                    .flat_map(|l| wrap(&styled(l, t.dim()), w, "", "", t.dim())),
            );
            let text = said.join("\n");
            if open {
                out.extend(tail_rows(&text, OPEN_ROWS, w, t.dim(), t));
            } else if let Some(why) = said.iter().max_by_key(|l| weight(l)) {
                out.push(Row::text(fit(why.trim(), w.saturating_sub(2)), t.dim()).indent(2));
                if said.len() > 1 {
                    out.push(all_of_it(said.len() - 1, t));
                }
            }
            out
        }
        Extra::Compacted { before, after } => {
            let line = format!(
                "What came before is summarised for the model, {} tokens became {}. The tape still has all of it.",
                number(*before),
                number(*after)
            );
            wrap_plain(&line, w, t.dim())
        }
        Extra::Found(items) => found_rows(items, open, w, t),
        Extra::Stopped => vec![Row::text("Stopped", t.dim())],
    }
}

/// The helper that a call handed work to, how it is doing, and the way to it.
fn helper(app: &App, call: &ToolCall) -> Option<(Vec<Span<'static>>, Act)> {
    let t = &app.theme;
    let (_, _, title) = verbs::words(call);
    let found = app
        .runs
        .values()
        .filter(|r| r.parent.is_some() && r.title == title);
    let r = found.max_by_key(|r| r.id)?;
    let time = Span::styled(format!("  {}", super::clock(r.seconds(app.now))), t.faint());
    let how = match r.state {
        RunState::Failed => vec![Span::styled("  broke off", t.gone)],
        RunState::Cancelled => vec![Span::styled("  stopped", t.dim())],
        RunState::Done { .. } => vec![time],
        _ => vec![Span::styled(format!("  {}", phrase(r)), t.faint()), time],
    };
    let at = if r.active() {
        At::Live(r.id)
    } else {
        At::Step(r.last)
    };
    Some((how, Act::Go(at)))
}

// ---------------------------------------------------------------- the moving end

/// Everything below the finished steps: what was just sent, what is being written, what runs now.
pub fn live_rows(app: &App, w: usize) -> Vec<Row> {
    let t = &app.theme;
    let mut out: Vec<Row> = vec![];
    let gap = |out: &mut Vec<Row>| {
        if !out.is_empty() {
            out.push(Row::default());
        }
    };
    if let Some((text, _)) = &app.sent
        && !text.is_empty()
    {
        let mut rows = said(text, w, t);
        fold(&mut rows, false, t);
        out.extend(rows);
    }
    if let Some(race) = app.race_view {
        gap(&mut out);
        out.extend(race::live(app, race, w));
        return out;
    }
    let run = app.run_at().and_then(|r| app.runs.get(&r));
    // A run that broke off keeps what it had written, as long as nothing came after it.
    let run = run.filter(|r| {
        r.active() && app.at == At::Live(r.id) || !r.active() && app.at == At::Step(r.last)
    });
    let Some(r) = run else { return out };
    if app.detail && !r.thinking.trim().is_empty() {
        gap(&mut out);
        let style = t.faint().add_modifier(Modifier::ITALIC);
        let rows = wrap_plain(r.thinking.trim(), w, style);
        out.extend(rows.into_iter().rev().take(DIFF_ROWS).rev());
    }
    if !r.text.trim().is_empty() {
        gap(&mut out);
        let end = r
            .text
            .char_indices()
            .nth(r.shown as usize)
            .map_or(r.text.len(), |(i, _)| i);
        // When it stopped, whatever is there is all there is.
        let mut rows = match r.active() {
            true => md::render(&md::settled(&r.text[..end]), w, t),
            false => md::render(&r.text[..end], w, t),
        };
        if r.shown < r.chars as f32 && !app.reduced {
            fade_end(&mut rows, t);
        }
        out.extend(rows);
    }
    if r.state == RunState::Cancelled {
        gap(&mut out);
        out.push(Row::text("Stopped", t.dim()));
        return out;
    }
    let mut tight = false;
    // The list stands above the composer, and an update of it leaves nothing in the conversation either.
    let said = |tool: &&LiveTool| tool.call.name != "todo" || tool.ended == Some(false);
    for tool in r.tools.iter().filter(said) {
        let waits = r.state == RunState::Waiting && tool.ended.is_none();
        let rows = live_tool(app, tool, waits, w);
        let now = rows.len() == 1;
        if !(tight && now) {
            gap(&mut out);
        }
        tight = now;
        out.extend(rows);
    }
    // Those that no line above speaks of. The agents of a workflow are in the line about the crew.
    let told = |h: &Run| r.tools.iter().any(|c| verbs::words(&c.call).2 == h.title);
    let others = app
        .live()
        .filter(|h| h.parent == Some(r.id) && !told(h) && !app.desk.in_flow(h.id));
    for (i, h) in others.enumerate() {
        if i == 0 {
            gap(&mut out);
        }
        let doing = Span::styled(format!("  {}", phrase(h)), t.faint());
        let time = Span::styled(format!("  {}", super::clock(h.seconds(app.now))), t.faint());
        out.push(
            line("Helper", &h.title, false, vec![doing, time], w, t).act(Act::Go(At::Live(h.id))),
        );
    }
    out
}

/// The newest letters come in softly.
fn fade_end(rows: &mut [Row], t: &Theme) {
    const SOFT: usize = 14;
    let Some(row) = rows.last_mut() else { return };
    let chars: Vec<(char, Style)> = row
        .spans
        .iter()
        .flat_map(|s| s.content.chars().map(|c| (c, s.style)).collect::<Vec<_>>())
        .collect();
    let n = chars.len();
    let soft: Vec<_> = chars
        .into_iter()
        .enumerate()
        .map(|(i, (c, s))| {
            let k = ((n - i) as f32 / SOFT as f32).min(1.0);
            if k >= 1.0 {
                return (c, s);
            }
            let ink = match s.fg {
                Some(ratatui::style::Color::Reset) | None => t.ink,
                Some(c) => c,
            };
            (c, s.fg(mix(t.ground, ink, 0.25 + 0.75 * k)))
        })
        .collect();
    row.spans = spans(&soft);
}

/// `waits`: the user has to say yes first.
fn live_tool(app: &App, tool: &LiveTool, waits: bool, w: usize) -> Vec<Row> {
    let t = &app.theme;
    let (doing, did, what) = verbs::words(&tool.call);
    let command = verbs::command(&tool.call).is_some();
    if tool.ended == Some(false)
        && let Some(row) = held_back(&tool.call, &tool.out, w, t)
    {
        return vec![row];
    }
    if let Some((how, act)) = helper(app, &tool.call).filter(|_| tool.call.name == "task") {
        let over = tool.ended.is_some() || matches!(act, Act::Go(At::Step(_)));
        let verb = if over { did } else { doing };
        return vec![line(verb, &what, false, how, w, t).act(act)];
    }
    let (text, code) = without_code(&tool.out);
    let mut out = vec![match tool.ended {
        None if waits => line(verbs::wants(&tool.call), &what, !command, vec![], w, t),
        None => line(doing, &what, !command, vec![], w, t),
        Some(ok) => {
            let test = verbs::tells(&tool.call);
            if ok && verbs::quiet(&tool.call).is_some() {
                Row::text(fit(&verbs::merged(&[&tool.call]), w), t.dim())
            } else {
                let mut tail = verdict(ok, test, code, t);
                if ok && command {
                    tail.extend(how_much(text, t));
                }
                line(did, &what, !command, tail, w, t)
            }
        }
    }];
    if command && tool.ended != Some(true) && !text.trim().is_empty() {
        if tool.ended.is_some() {
            out.extend(failure(&near(app, text), w, t));
            return out;
        }
        let rows = tail_rows(&near(app, text), LIVE_ROWS, w, t.dim(), t);
        // While it runs only the end matters, not how much came before.
        let skip = (rows.len() > LIVE_ROWS) as usize;
        out.extend(rows.into_iter().skip(skip));
    }
    out
}

/// The conversation has a line of its own for what this run does.
pub fn says_itself(r: &Run) -> bool {
    r.state == RunState::Working && r.wait.is_none() && r.tools.iter().any(|t| t.ended.is_none())
}

/// What a run is really doing right now.
pub fn phrase(r: &Run) -> String {
    if let Some((until, why)) = &r.wait {
        let left = until.saturating_sub(now_ms()).div_ceil(1000);
        let why = if why.is_empty() {
            "The server is busy"
        } else {
            why.as_str()
        };
        // The time first, so that it stays when the rest is cut. The number of the error helps nobody here.
        let why = why
            .split_once(": ")
            .filter(|w| w.0 == "429")
            .map_or(why, |w| w.1);
        return if left > 0 {
            format!("Goes on in {}: {why}", super::clock(left))
        } else {
            format!("Trying again: {why}")
        };
    }
    match r.state {
        RunState::Thinking if !r.text.is_empty() => "Writing".into(),
        RunState::Thinking if !r.note.is_empty() => r.note.clone(),
        RunState::Thinking => "Thinking".into(),
        RunState::Working => {
            let t = r.tools.iter().rev().find(|t| t.ended.is_none());
            t.map_or("Working".into(), |t| {
                let (doing, _, what) = verbs::words(&t.call);
                format!("{doing} {what}").trim().to_string()
            })
        }
        RunState::Waiting => "Waiting for your answer".into(),
        RunState::Checking => {
            if r.note.is_empty() {
                "Checking the result".into()
            } else if r.note.starts_with("step ") {
                format!("Checking {}", r.note)
            } else {
                format!("Checking with {}", r.note)
            }
        }
        RunState::Done { passed: Some(true) } => "Passed".into(),
        RunState::Done {
            passed: Some(false),
        } => "Failed the check".into(),
        RunState::Done { .. } => "Done".into(),
        RunState::Failed => "Broke off".into(),
        RunState::Cancelled => "Stopped".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_shows_why_before_how_much() {
        let text = "..F\n====\nFAIL: test_a (cart.A)\n----\nTraceback (most recent call last):\n  File \"t.py\", line 9, in test_a\n    \
                    self.assertEqual(off(5), 5)\nAssertionError: 0 != 5\n\n====\nFAIL: test_b (cart.B)\nTraceback (most recent call last):\n  \
                    File \"t.py\", line 12\nAssertionError: 5 != 10\n----\nRan 7 tests in 0.002s\n\nFAILED (failures=2)";
        let (lines, cut) = telling(text, 5);
        assert_eq!(
            lines[1..],
            [
                "AssertionError: 0 != 5",
                "FAIL: test_b (cart.B)",
                "AssertionError: 5 != 10",
                "FAILED (failures=2)"
            ]
        );
        assert_eq!((lines[0], cut), ("FAIL: test_a (cart.A)", 7));
        let rust = "running 2 tests\ntest a ... ok\ntest b ... FAILED\nfailures:\n---- b stdout ----\nthread 'b' panicked at src/lib.rs:4:5:\n\
                    assertion `left == right` failed\n  left: 1\n right: 2\nnote: run with RUST_BACKTRACE=1\ntest result: FAILED. 1 passed; 1 failed";
        let (lines, _) = telling(rust, 5);
        assert!(
            lines[0].contains("panicked at")
                && lines[2].contains("left: 1")
                && lines[4].starts_with("test result"),
            "{lines:?}"
        );
        // Without anything that looks like an error the end is the best guess.
        assert_eq!(telling("a\nb\nc\nd", 2), (vec!["c", "d"], 2));
    }
}
