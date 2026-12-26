//! The tape: the whole tree. At rest it is a single line of dots. In time travel it grows: on top, in words, the step
//! under the playhead; below it one strip for each branch, from left to right. A step is a stretch of its strip. It is a
//! line when it left the files alone, green or red after a test, and a solid block when it changed files, the higher the
//! more. Under it stands what it did, or, where many steps share the width, the prompt that a stretch began with.

use super::{BOLD, put, put_right, race, rect, verbs};
use crate::{
    anim::out_cubic,
    app::{App, At, BORN, Cell, GROW, PULSE, ms},
    clean::{char_width, fit, one_line, visible_name, width},
    row::{Styled, spans, styled},
    theme::{Theme, mix},
    verdict::{Verdict, short_command},
};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Style},
    text::Span,
};
use rw_core::*;
use std::{collections::HashMap, time::Duration};

pub const EIGHTHS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
/// Columns per step. The level after the last one fits everything on screen.
pub const ZOOMS: [f32; 9] = [20.0, 16.0, 12.0, 8.0, 6.0, 4.0, 3.0, 2.0, 1.0];
/// From this many columns on every step has words of its own.
const WORDS: f32 = 12.0;

/// How the rows are shared out. A strip has the prompt that began it above, and below it what each step did, when there
/// is room for that.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shape {
    /// Empty rows above and below.
    air: u16,
    /// Rows of words about the step under the playhead, and an empty one after them.
    head: u16,
    gap: u16,
    /// Rows a block can fill.
    bars: u16,
    /// Every step has words of its own.
    words: bool,
    /// Rows from one strip to the next.
    lane: u16,
    /// Strips in view.
    lanes: u16,
    /// A row of its own that says how many are out of view, where there is no empty one for that.
    more: bool,
}

impl Shape {
    fn new(lanes: usize, screen: u16, words: bool) -> Shape {
        let (air, head, gap, most) = match screen {
            0..18 => (0, 1, 0, 3),
            18..24 => (0, 2, 0, 6),
            24..30 => (1, 2, 0, 7),
            30..40 => (1, 2, 1, 9 + (screen - 30) / 2),
            40..56 => (1, 2, 1, 14 + (screen - 40) / 2),
            _ => (1, 2, 1, 22),
        };
        let lanes = lanes.max(1) as u16;
        // What is left over puts air between the strips and makes the blocks taller.
        let own = 1 + words as u16;
        let fits = [(2u16, 1u16), (1, 1), (1, 0)]
            .into_iter()
            .find(|(bars, apart)| lanes * (own + bars + apart) - apart <= most);
        let more = fits.is_none();
        let row = more && air == 0;
        let room = most - row as u16;
        // Not all of them fit. Air is worth more than a strip, as long as two are left to compare.
        let (bars, apart) = fits.unwrap_or((1, ((room + 1) / (own + 2) >= 2) as u16));
        let lane = own + bars + apart;
        let lanes = lanes.min((room + apart) / lane).max(1);
        Shape {
            air,
            head,
            gap,
            bars,
            words,
            lane,
            lanes,
            more: row,
        }
    }

    fn of(app: &App) -> Shape {
        let zoom = ZOOMS
            .get(zoom_level(app, app.hits.width.saturating_sub(4)))
            .copied()
            .unwrap_or(0.0);
        Shape::new(app.lanes.count, app.hits.height, zoom >= WORDS)
    }

    fn strips(self) -> u16 {
        self.lanes * self.lane - (self.lane - self.bars - 1 - self.words as u16)
    }

    fn rows(self) -> u16 {
        // One more for the line of numbers.
        2 * self.air + self.head + self.gap + 1 + self.strips() + self.more as u16
    }

    /// The strip on top, so that the one with the playhead is in view, and the one below it, too, where there is one.
    fn first(self, mine: usize, all: usize) -> usize {
        let shown = self.lanes as usize;
        (mine + 2)
            .saturating_sub(shown)
            .min(mine)
            .min(all.saturating_sub(shown))
    }
}

/// How many rows the tape takes right now: one, or all of the above.
pub fn grown(app: &mut App) -> u16 {
    let open = app.travel.is_some() || app.tape_open;
    let want = if open { Shape::of(app).rows() } else { 1 };
    if app.tape_rows.to != want as f32 {
        let dur = app.moving(GROW);
        let now = app.now;
        app.tape_rows.go(want as f32, now, dur);
    }
    app.tape_rows.get(app.now).round() as u16
}

/// Which of the zooms fits, unless the user has chosen one.
fn zoom_level(app: &App, w: u16) -> usize {
    app.tape.manual.unwrap_or_else(|| {
        let fit = w as f32 / (app.lanes.length as f32).max(1.0);
        // Words tell more than an overview, so in a wide window they stay until half of the steps would be out of view.
        let fit = if w >= 100 && fit * 2.0 >= WORDS {
            fit.max(WORDS)
        } else {
            fit
        };
        (0..=5).find(|&i| ZOOMS[i] <= fit).unwrap_or(5)
    })
}

/// At rest: a dot for every step on the way here, and how many other ways there are.
fn line(app: &mut App, buf: &mut Buffer, area: Rect) {
    let t = app.theme;
    if app.tree.steps.len() <= 1 && app.live().next().is_none() {
        return;
    }
    let here = app.anchor();
    let mut path = app.tree.path(here);
    path.retain(|&s| s != ROOT);
    // What comes after, when the playhead is not at the end.
    let mut at = app.at;
    for _ in 0..area.width / 6 {
        let Some(next @ At::Step(s)) = app.next_of(at) else {
            break;
        };
        path.push(s);
        at = next;
    }
    let live = match app.at {
        At::Live(r) => vec![At::Live(r)],
        _ => app
            .race_view
            .and_then(|r| app.races.get(&r))
            .map_or(vec![], |r| r.runs.iter().map(|&r| At::Live(r)).collect()),
    };
    let mut ends = vec![true; app.tree.steps.len()];
    for p in app.tree.steps.iter().filter_map(|s| s.parent) {
        if let Some(e) = ends.get_mut(p as usize) {
            *e = false;
        }
    }
    // The lanes of a race count as the one place in view.
    let race = app.race_view.and_then(|r| app.races.get(&r));
    let lanes = race.map_or(1, |r| {
        let begun = |id| app.runs.get(id).is_some_and(|run| run.last != r.from);
        r.runs.iter().filter(|id| begun(id)).count().max(1)
    });
    let forks = ends.iter().filter(|e| **e).count().saturating_sub(lanes);
    let forks = match forks {
        0 => String::new(),
        1 => "1 other branch".into(),
        n => format!("{n} other branches"),
    };
    let tail = if forks.is_empty() {
        0
    } else {
        width(&forks) + 3
    };
    let room = (area.width as usize).saturating_sub(tail);
    // Every prompt begins a new group.
    let gap = |s: StepId| 1 + (app.tree.steps[s as usize].kind == StepKind::User) as usize;
    let end = path
        .iter()
        .position(|&s| s == here)
        .map_or(path.len(), |i| i + 1);
    let (mut from, mut used) = (path.len(), live.len() * 2 + 3);
    // From the end backwards, but the playhead always stays in view.
    let last = path.len().min(end + room / 4);
    path.truncate(last);
    from = from.min(last);
    while from > 0 && used + 1 + gap(path[from - 1]) <= room {
        from -= 1;
        used += 1 + gap(path[from]);
    }
    let mut x = area.x;
    if from > 0 {
        x = put(buf, area, x, area.y, "… ", t.faint());
    }
    let mut hits = vec![];
    for (i, &s) in path.iter().enumerate().skip(from) {
        let step = &app.tree.steps[s as usize];
        if i > from {
            x += gap(s) as u16;
        }
        let chosen = app.at == At::Step(s);
        let pulse = app.cells[s as usize]
            .pulse
            .map_or(0.0, |p| 1.0 - app.since(Some(p), PULSE));
        // Large when it changed files, green or red when something was tested.
        let known = app.verdict(step).map(|v| v.ok);
        let (dot, color) = match (step.changes.is_empty(), known) {
            (false, None) => ("●", t.dim),
            (true, None) => ("·", t.faint),
            (none, Some(ok)) => (
                if none { "•" } else { "●" },
                if ok { t.pass } else { t.gone },
            ),
        };
        let color = if i >= end {
            mix(color, t.ground, 0.5)
        } else {
            color
        };
        let (dot, color) = if chosen {
            ("◆", t.hot)
        } else {
            (dot, mix(color, t.ink, pulse))
        };
        hits.push((rect(x, area.y, 1, 1), At::Step(s)));
        x = put(buf, area, x, area.y, dot, color);
    }
    for at in live {
        let on = matches!(at, At::Live(r) if app.runs.get(&r).is_some_and(|r| r.active()));
        let beat = if app.reduced {
            0.0
        } else {
            0.5 + 0.5 * (app.now.as_secs_f32() * 3.2).sin()
        };
        if on {
            hits.push((rect(x + 1, area.y, 1, 1), at));
            x = put(
                buf,
                area,
                x + 1,
                area.y,
                "◆",
                mix(t.hot, t.ground, beat * 0.55),
            );
        }
    }
    if !forks.is_empty() {
        put_right(buf, area, area.y, &forks, t.faint());
    }
    app.hits.steps = hits;
}

/// 0 to 1, on a log scale: a one line fix must show and a rewrite must not drown everything else.
fn level(lines: u32) -> f32 {
    ((lines as f32).ln_1p() / 600f32.ln()).clamp(0.0, 1.0)
}

fn lines_of(changes: &[Change]) -> u32 {
    changes.iter().fold(0u32, |n, c| {
        n.saturating_add(c.added).saturating_add(c.removed)
    })
}

fn wide(text: &Styled) -> usize {
    text.iter().map(|c| char_width(c.0)).sum()
}

/// The first `room` columns of it.
fn cut(text: Styled, room: usize) -> Vec<Span<'static>> {
    if wide(&text) <= room {
        return spans(&text);
    }
    let mut used = 1;
    let mut out: Styled = vec![];
    for (c, s) in text {
        used += char_width(c);
        if used > room {
            while out.last().is_some_and(|l| l.0 == ' ') {
                out.pop();
            }
            out.push(('…', s));
            break;
        }
        out.push((c, s));
    }
    spans(&out)
}

fn put_spans(buf: &mut Buffer, area: Rect, x: u16, y: u16, text: &[Span]) -> u16 {
    text.iter()
        .fold(x, |x, s| put(buf, area, x, y, &s.content, s.style))
}

/// What the open bisect found out about a step.
fn tried(app: &App, step: &Step) -> Option<Verdict> {
    let b = app.bisect.as_ref()?;
    Some(Verdict {
        ok: *b.marks.get(&step.id)?,
        command: b.command.clone(),
    })
}

fn mark(ok: bool, t: &Theme) -> (&'static str, &'static str, Color) {
    if ok {
        ("✓ ", "passed", t.pass)
    } else {
        ("✕ ", "failed", t.gone)
    }
}

/// What the user asked at this step, or the command that ran as a step of theirs.
fn asked(step: &Step) -> Option<(&'static str, String)> {
    let text = step.asked()?;
    if !by_user(text) {
        return Some(("", step.title.clone()));
    }
    let begin = |s: &str| one_line(&visible_name(&s.chars().take(300).collect::<String>()));
    Some(match text.strip_prefix(super::talk::SHELL_SAID) {
        Some(rest) => ("! ", begin(rest.split("\n\n").next().unwrap_or(rest))),
        None => ("▸ ", begin(text)),
    })
}

fn name(c: &Change) -> String {
    let path = c.path.to_string_lossy();
    visible_name(
        path.trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or(&path),
    )
}

/// The step in a few words that fit into `room` columns, for its own stretch of the tape.
fn words(
    app: &App,
    step: &Step,
    ink: Color,
    shade: &impl Fn(Color) -> Color,
    room: usize,
) -> Styled {
    let t = &app.theme;
    let plain = Style::new().fg(ink);
    if let Some(v) = tried(app, step) {
        let (sign, word, color) = mark(v.ok, t);
        let name = short_command(&v.command);
        // The sign says which way it went, so the name comes first where there is no room for both.
        let text = match format!("{word} {name}") {
            all if width(&all) + 2 <= room => all,
            _ => name.to_string(),
        };
        let mut out = styled(sign, Style::new().fg(shade(color)));
        out.extend(styled(&text, plain));
        return out;
    }
    let verdict = app.verdict(step).map(|v| v.ok);
    if step.kind == StepKind::Root {
        return styled("Start", plain);
    }
    if step.kind == StepKind::User && step.changes.is_empty() {
        let what = if step.layer.is_some() {
            "command"
        } else {
            "prompt"
        };
        return styled(what, plain);
    }
    let mut out = match verdict {
        Some(true) => styled("✓ ", Style::new().fg(shade(t.pass))),
        Some(false) => styled("✕ ", Style::new().fg(shade(t.gone))),
        None => vec![],
    };
    if !step.changes.is_empty() {
        let what = match step.changes.as_slice() {
            [one] => name(one),
            many => format!("{} files", many.len()),
        };
        out.extend(styled(&what, plain));
        let sum = |f: fn(&Change) -> u32| {
            step.changes
                .iter()
                .fold(0u32, |n, c| n.saturating_add(f(c)))
        };
        let mut more: Styled = vec![];
        for (sign, n, color) in [
            ('+', sum(|c| c.added), t.pass),
            ('-', sum(|c| c.removed), t.gone),
        ] {
            if n > 0 {
                more.extend(styled(
                    &format!(" {sign}{n}"),
                    Style::new().fg(shade(color)),
                ));
            }
        }
        // Half a number would be a wrong one.
        if wide(&out) + wide(&more) <= room {
            out.extend(more);
            if step.changes.iter().all(|c| c.by_shell) && wide(&out) + 2 <= room {
                out.extend(styled(" ◂", Style::new().fg(shade(t.hot))));
            }
        }
        return out;
    }
    match verdict {
        Some(ok) => out.extend(styled(mark(ok, t).1, plain)),
        None => {
            let title = title(step);
            // The first word of it is enough where there is no room for more.
            let short = title.strip_prefix("Looked around").map(|_| "Looked");
            let short = short.filter(|_| width(&title) > room);
            out.extend(styled(short.unwrap_or(&title), plain));
        }
    }
    out
}

/// What the step did, in full.
fn title(step: &Step) -> String {
    let calls = step.messages.iter().flat_map(|m| match m {
        Message::Assistant { calls, .. } => calls.as_slice(),
        _ => &[],
    });
    let mut calls: Vec<&ToolCall> = calls.collect();
    // What changed files says more than what ran, and a list of things to do says least.
    let loud = |c: &&&ToolCall| verbs::quiet(c).is_none() && c.name != "todo";
    let wrote = calls
        .iter()
        .filter(loud)
        .find(|c| !step.changes.is_empty() && matches!(c.name.as_str(), "write" | "edit"));
    if let Some(c) = wrote.or(calls.iter().find(loud)) {
        let (_, did, what) = verbs::words(c);
        let refused = step.messages.iter().any(|m| {
            matches!(m, Message::Tool { call_id, ok: false, output }
                if *call_id == c.id && verbs::refused(c, output).is_some())
        });
        let did = if refused { verbs::undone(c) } else { did };
        return format!("{did} {what}").trim_end().into();
    }
    calls.retain(|c| c.name != "todo");
    if !calls.is_empty() {
        return verbs::merged(&calls);
    }
    let said = step.messages.iter().find_map(|m| match m {
        Message::Assistant { text, .. } => text.lines().find(|l| !l.trim().is_empty()),
        _ => None,
    });
    let plain = |l: &str| {
        one_line(&visible_name(l))
            .replace(['`', '*'], "")
            .trim_start_matches(['#', ' '])
            .to_string()
    };
    said.map_or(step.title.clone(), plain)
}

/// What the step under the playhead or a finding is called.
pub fn title_of(app: &App, id: StepId) -> String {
    match app.tree.get(id) {
        Some(step) if step.kind == StepKind::Root => "The start".into(),
        Some(step) => {
            asked(step).map_or_else(|| title(step), |(mark, text)| format!("{mark}{text}"))
        }
        None => String::new(),
    }
}

/// How long ago, for people.
fn ago(at: u64) -> String {
    let secs = now_ms().saturating_sub(at) / 1000;
    let of = |n: u64, what: &str| format!("{n} {what}{} ago", if n == 1 { "" } else { "s" });
    match secs {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", secs / 60),
        3600..86_400 => of(secs / 3600, "hour"),
        _ => of(secs / 86_400, "day"),
    }
}

/// How the test of the step under the playhead went, and what it did to the files. `brief` names a single test only by
/// itself.
fn facts(app: &App, step: &Step, t: &Theme, brief: bool) -> Styled {
    let mut out: Styled = vec![];
    let gap = |out: &mut Styled| {
        if !out.is_empty() {
            out.extend(styled("   ", Style::new()));
        }
    };
    let mut result = |v: Verdict, tail: &str| {
        gap(&mut out);
        let (sign, word, color) = mark(v.ok, t);
        let command = if brief {
            short_command(&v.command)
        } else {
            &v.command
        };
        let color = Style::new().fg(color);
        out.extend(styled(&format!("{sign}{command} {word}"), color));
        out.extend(styled(tail, t.faint()));
    };
    // Both by the command that said so: a bisect asks for something else than the step did.
    app.verdict(step).into_iter().for_each(|v| result(v, ""));
    if let Some(v) = tried(app, step) {
        result(v, " in this bisect");
    }
    if step.kind == StepKind::Root {
        gap(&mut out);
        out.extend(styled("your project as it was, before any work", t.dim()));
        return out;
    }
    for c in step.changes.iter().take(3) {
        gap(&mut out);
        out.extend(styled(&name(c), t.text()));
        match c.kind {
            ChangeKind::Deleted => out.extend(styled(" deleted", Style::new().fg(t.gone))),
            _ => {
                for s in super::talk::counts(c.added, c.removed, t) {
                    out.extend(styled(&s.content.replacen("  ", " ", 1), s.style));
                }
            }
        }
        if c.by_shell {
            out.extend(styled(" ◂", t.hot()));
            out.extend(styled(" by a command", t.faint()));
        }
    }
    if step.changes.len() > 3 {
        gap(&mut out);
        out.extend(styled(
            &format!("and {} more files", step.changes.len() - 3),
            t.dim(),
        ));
    }
    if let Some((s, ..)) = &app.applied
        && *s == step.id
    {
        gap(&mut out);
        out.extend(styled(&format!("applied to {}", app.folder()), t.hot()));
    }
    if out.is_empty() {
        let what = if step.kind == StepKind::User {
            "your prompt"
        } else {
            "no files changed"
        };
        out = styled(what, t.faint());
    }
    out
}

/// The step under the playhead in words, always in the same place.
fn head(app: &App, buf: &mut Buffer, area: Rect) {
    let t = &app.theme;
    let ends = app
        .tree
        .steps
        .iter()
        .filter_map(|s| s.parent)
        .collect::<std::collections::HashSet<_>>()
        .len();
    let branches = app.tree.steps.len() - ends.min(app.tree.steps.len());
    let mut right = area.right();
    if branches > 1 {
        right = put_right(
            buf,
            area,
            area.y,
            &format!("{branches} branches"),
            t.faint(),
        )
        .saturating_sub(3);
    }
    let area1 = rect(area.x, area.y, right.saturating_sub(area.x), 1);
    let (number, title, more, when) = match app.at {
        At::Live(r) => {
            let phrase = app.runs.get(&r).map_or(String::new(), super::talk::phrase);
            (
                "now".to_string(),
                phrase,
                styled("still at work", t.faint()),
                None,
            )
        }
        At::Step(id) => {
            let Some(step) = app.tree.get(id) else { return };
            let mut all = facts(app, step, t, false);
            if area.height > 1 && wide(&all) + 18 > area.width as usize {
                all = facts(app, step, t, true);
            }
            (
                id.to_string(),
                title_of(app, id),
                all,
                (id != ROOT && step.at > 0).then(|| ago(step.at)),
            )
        }
    };
    let x = put(
        buf,
        area1,
        area.x,
        area.y,
        &number,
        t.hot().add_modifier(BOLD),
    ) + 2;
    let room = area1.right().saturating_sub(x) as usize;
    let end = put(buf, area1, x, area.y, &fit(&title, room), t.strong());
    if area.height < 2 {
        let room = area1.right().saturating_sub(end + 3) as usize;
        if room >= 12 {
            put_spans(buf, area1, end + 3, area.y, &cut(more, room));
        }
        return;
    }
    let y = area.y + 1;
    let mut right = area.right();
    if let Some(when) = when {
        right = put_right(buf, area, y, &when, t.faint()).saturating_sub(3);
    }
    put_spans(
        buf,
        area,
        x,
        y,
        &cut(more, right.saturating_sub(x) as usize),
    );
}

/// A stretch of a strip: where it stands and how it looks.
struct Piece {
    i: usize,
    x0: i32,
    /// Its last column, without the one that separates it from the next.
    x1: i32,
    /// The row it stands on.
    y: i32,
    lit: f32,
}

pub fn draw(app: &mut App, buf: &mut Buffer, area: Rect) {
    app.hits.tape = area;
    let inner = rect(
        area.x + 2,
        area.y,
        area.width.saturating_sub(4),
        area.height,
    );
    if app.tree.steps.is_empty() || app.cells.is_empty() || area.height == 0 {
        return;
    }
    if area.height < 4 {
        return line(app, buf, inner);
    }
    let t = app.theme;
    let shape = Shape::of(app);
    head(
        app,
        buf,
        rect(inner.x, inner.y + shape.air, inner.width, shape.head),
    );
    // The numbers and the playhead, and the strips below them.
    let track = rect(
        inner.x,
        inner.y + shape.air + shape.head + shape.gap,
        inner.width,
        1 + shape.strips(),
    )
    .intersection(inner);
    if track.height < 2 {
        return;
    }
    let tracks = rect(track.x, track.y + 1, track.width, track.height - 1);

    frame_view(app, track.width);
    let now = app.now;
    let (zoom, scroll) = (app.tape.zoom.get(now), app.tape.scroll.get(now));
    let x_of = |d: f32| track.x as f32 + (d - scroll) * zoom;
    let here = app.index(app.at).unwrap_or(0);
    let my_lane = app.lanes.lane.get(here).copied().unwrap_or(0);
    let first = shape.first(my_lane, app.lanes.count);
    let first_lane = first as f32;
    // The row that the blocks of a lane stand on.
    let row_of = |lane: f32| {
        tracks.y as i32
            + ((lane - first_lane) * shape.lane as f32).round() as i32
            + shape.bars as i32
    };

    let total = app.lanes.lane.len();
    let cells: Vec<Cell> = (0..total)
        .map(|i| match app.item(i) {
            At::Step(s) => app.cells[s as usize],
            At::Live(r) => app.live_cells.get(&r).copied().unwrap_or(app.cells[0]),
        })
        .collect();
    let gutter = (zoom >= 1.6) as i32;
    let mut pieces: Vec<Piece> = vec![];
    for (i, c) in cells.iter().enumerate() {
        // A new step slides in from the right.
        let slide = (1.0 - out_cubic(app.since(c.born, BORN))) * 7.0;
        let d = app.lanes.depth[i] as f32;
        let x0 = (x_of(d) + slide).round() as i32;
        let x1 = ((x_of(d + 1.0) + slide).round() as i32 - 1 - gutter).max(x0);
        pieces.push(Piece {
            i,
            x0,
            x1,
            y: row_of(c.lane.get(now)),
            lit: c.lit.get(now),
        });
    }
    let seen = |y: i32| y >= tracks.y as i32 && y < tracks.bottom() as i32;
    let inside = |x: i32| x >= track.x as i32 && x < track.right() as i32;

    // Where a branch leaves another one: down from its strip, between the words, and into the new one.
    let mut joints: HashMap<(i32, i32), (u8, f32)> = HashMap::new();
    if gutter > 0 {
        for p in &pieces {
            let Some(from) = parent_of(app, p.i).and_then(|k| pieces.get(k)) else {
                continue;
            };
            for y in from.y..=p.y {
                if p.y <= from.y {
                    break;
                }
                // Which arms the piece has: left, down, right, up.
                let bits = match y {
                    y if y == from.y => 0b1110,
                    y if y == p.y => 0b0011,
                    _ => 0b0101,
                };
                let j = joints.entry((p.x0 - 1, y)).or_insert((0, 0.0));
                *j = (j.0 | bits, j.1.max(p.lit));
            }
        }
    }

    // The place of the playhead, as a soft light on its stretch.
    let (a, b) = (
        app.head.get(now).min(app.tail.get(now)),
        app.head.get(now).max(app.tail.get(now)),
    );
    let (from, to) = (
        x_of(a - 1.0).round() as i32,
        x_of(b).round() as i32 - gutter,
    );
    let from = from.clamp(track.x as i32, track.right() as i32 - 1);
    let to = to.clamp(from + 1, track.right() as i32);
    let light = rect(from as u16, 0, (to - from) as u16, 1);
    let own = pieces.get(here).map_or(tracks.y as i32, |p| p.y);
    if !t.flat() {
        let top = own - shape.bars as i32 + 1;
        for y in tracks.y as i32..=own + shape.words as i32 {
            if seen(y) {
                let strength = if y >= top { 0.17 } else { 0.06 };
                super::fill(
                    buf,
                    rect(light.x, y as u16, light.width, 1),
                    mix(t.ground, t.hot, strength),
                );
            }
        }
    }

    let mut order: Vec<&Piece> = pieces
        .iter()
        .filter(|p| p.x1 >= track.x as i32 && p.x0 < track.right() as i32 && seen(p.y))
        .collect();
    // What is lit lies on top, where several share a column.
    order.sort_by(|a, b| cells[a.i].lit.to.total_cmp(&cells[b.i].lit.to));
    let mut tallest: HashMap<(i32, i32), i32> = HashMap::new();
    let mut hits = vec![];
    for p in &order {
        let c = &cells[p.i];
        let chosen = p.i == here;
        let shade = |c: Color| mix(t.ground, c, 0.12 + 0.88 * p.lit);
        let born = out_cubic(app.since(c.born, BORN));
        let flash = c
            .pulse
            .map_or(0.0, |s| 1.0 - app.since(Some(s), PULSE))
            .max(0.0);
        let mut verdict = None;
        let (eighths, rail, color) = match app.item(p.i) {
            At::Live(r) => {
                let on = app.runs.get(&r).is_some_and(|r| r.active());
                let beat = if app.reduced || !on {
                    0.0
                } else {
                    0.5 + 0.5 * (now.as_secs_f32() * 3.2).sin()
                };
                (0, "━", mix(shade(t.hot), t.ground, beat * 0.5))
            }
            At::Step(s) => {
                let step = &app.tree.steps[s as usize];
                verdict = app.verdict(step).map(|v| v.ok);
                let result = verdict.map(|ok| if ok { t.pass } else { t.gone });
                if step.changes.is_empty() {
                    let color = result.map_or(shade(if chosen { t.dim } else { t.trace }), shade);
                    (
                        0,
                        if result.is_some() || chosen {
                            "━"
                        } else {
                            "─"
                        },
                        color,
                    )
                } else {
                    let room = shape.bars as f32 * 8.0 - 1.0;
                    let high = 4.0 + level(lines_of(&step.changes)) * (room - 4.0);
                    let color = if chosen {
                        t.hot
                    } else {
                        shade(mix(t.ground, t.hot, 0.82))
                    };
                    (
                        (high * born).round().max(1.0) as i32,
                        "",
                        mix(color, result.unwrap_or(t.ink), flash),
                    )
                }
            }
        };
        for x in p.x0..=p.x1 {
            let most = tallest.entry((x, p.y)).or_insert(-1);
            if !inside(x) || *most > eighths && !chosen {
                continue;
            }
            *most = eighths;
            if eighths == 0 {
                put(buf, tracks, x as u16, p.y as u16, rail, color);
            }
            for r in 0..(eighths + 7) / 8 {
                if seen(p.y - r) {
                    put(
                        buf,
                        tracks,
                        x as u16,
                        (p.y - r) as u16,
                        EIGHTHS[(eighths - r * 8).min(8) as usize],
                        color,
                    );
                }
            }
        }
        // Without words of its own the step still says how its test went.
        let above = p.y - (eighths + 7).max(8) / 8;
        if let (Some(ok), false) = (verdict, shape.words)
            && zoom >= 3.0
            && above > p.y - shape.bars as i32
            && seen(above)
            && inside((p.x0 + p.x1) / 2)
        {
            let (mark, color) = if ok { ("✓", t.pass) } else { ("✕", t.gone) };
            put(
                buf,
                tracks,
                ((p.x0 + p.x1) / 2) as u16,
                above as u16,
                mark,
                shade(color),
            );
        }
        let top = (p.y - shape.bars as i32).max(tracks.y as i32) as u16;
        let left = p.x0.max(track.x as i32) as u16;
        let right = (p.x1 + 1).clamp(left as i32 + 1, track.right() as i32) as u16;
        let hit = rect(left, top, right - left, shape.bars + 2).intersection(tracks);
        hits.push((hit, app.item(p.i)));
    }
    app.hits.steps = hits;
    for (&(x, y), &(bits, lit)) in &joints {
        if inside(x) && seen(y) {
            let s = match bits {
                0b1110 => "┬",
                0b0011 => "╰",
                0b0101 => "│",
                0b0111 => "├",
                _ => "┼",
            };
            put(
                buf,
                tracks,
                x as u16,
                y as u16,
                s,
                mix(t.ground, t.dim, 0.35 + 0.65 * lit),
            );
        }
    }
    chapters(app, buf, tracks, &pieces, &joints, (here, shape));
    if shape.words {
        labels(app, buf, tracks, &pieces, &joints, here);
    }
    ruler(app, buf, track, zoom, &x_of, (from + to - 1) / 2);

    // What is out of view, right where the lines to it run off.
    let below = app.lanes.count.saturating_sub(first + shape.lanes as usize);
    let y = tracks.bottom();
    if y >= area.bottom() || first + below == 0 {
        return;
    }
    let row = rect(track.x, y, track.width, 1);
    let mut x = track.x;
    if first > 0 {
        x = put(buf, row, x, y, "↑", t.hot());
        x = put(buf, row, x + 1, y, &format!("{first} more above"), t.dim()) + 3;
    }
    if below > 0 {
        let last = tracks.bottom() as i32 - 1;
        // Only those that go on: the bend into the last strip ends there.
        let lines = joints
            .iter()
            .filter(|(k, j)| k.1 == last && inside(k.0) && j.0 & 0b0100 != 0);
        let line = lines.map(|(k, _)| k.0 as u16).min().unwrap_or(x);
        let text = format!("{below} more below");
        let most = track.right().saturating_sub(width(&text) as u16 + 2);
        x = put(buf, row, line.min(most).max(x), y, "↓", t.hot());
        put(buf, row, x + 1, y, &text, t.dim());
    }
}

/// Lines of text in one row, each with the room up to the next one, or up to where a branch comes down.
fn share<'a>(
    tracks: Rect,
    mut row: Vec<&'a Piece>,
    joints: &HashMap<(i32, i32), (u8, f32)>,
    y: i32,
) -> Vec<(&'a Piece, u16, usize)> {
    if y < tracks.y as i32 || y >= tracks.bottom() as i32 {
        return vec![];
    }
    let (left, right) = (tracks.x as i32, tracks.right() as i32);
    row.sort_by_key(|p| p.x0);
    let mut walls: Vec<i32> = joints.keys().filter(|k| k.1 == y).map(|k| k.0).collect();
    walls.sort_unstable();
    let place = |(k, p): (usize, &&'a Piece)| {
        // What began further left keeps its words as long as it goes on.
        let x = p.x0.max(left);
        let next = row
            .get(k + 1)
            .map_or(right, |n| (n.x0 - 2 + (n.x0 - p.x0 < 16) as i32).min(right));
        let wall = walls.iter().find(|&&w| w > x).map_or(right, |w| w - 1);
        let room = next.min(wall) - x;
        (x < right && room >= if p.x0 < left { 8 } else { 3 }).then_some((
            *p,
            x as u16,
            room as usize,
        ))
    };
    row.iter().enumerate().filter_map(place).collect()
}

fn by_row(pieces: &[Piece], which: impl Fn(&Piece) -> bool) -> HashMap<i32, Vec<&Piece>> {
    let mut rows: HashMap<i32, Vec<&Piece>> = HashMap::new();
    for p in pieces.iter().filter(|p| which(p)) {
        rows.entry(p.y).or_default().push(p);
    }
    rows
}

/// The lane of a race that begins with this piece, and whether it is the one that was kept.
fn lane_of(app: &App, i: usize) -> Option<(String, bool)> {
    let id = match app.item(i) {
        At::Step(s) => app.tree.get(s)?.run,
        At::Live(r) => r,
    };
    let run = app.runs.get(&id)?;
    let race = app.races.get(&run.race?)?;
    let from = parent_of(app, i).map(|p| p as StepId)?;
    // Its first step of its own, or the live end of one that has none yet.
    let first = app.tree.get(from).is_some_and(|s| s.run != id) || from == race.from;
    let won = race
        .winner
        .and_then(|w| app.tree.get(w))
        .is_some_and(|s| s.run == id);
    first.then(|| (race::lane(run), won))
}

/// Above a strip: the prompts, each over the work that it set off, and the lanes of a race by name. So a branch says
/// what was tried in it.
fn chapters(
    app: &App,
    buf: &mut Buffer,
    tracks: Rect,
    pieces: &[Piece],
    joints: &HashMap<(i32, i32), (u8, f32)>,
    (here, shape): (usize, Shape),
) {
    let t = &app.theme;
    let step_of = |i: usize| match app.item(i) {
        At::Step(s) => app.tree.get(s),
        At::Live(_) => None,
    };
    let is_prompt = |i: usize| step_of(i).is_some_and(|s| s.kind == StepKind::User);
    let same_lane = |i: usize, k: usize| app.lanes.lane.get(k) == app.lanes.lane.get(i);
    let begins = |i: usize| parent_of(app, i).is_some_and(|k| !same_lane(i, k));
    // The prompt that the step under the playhead belongs to.
    let prompt_of = |mut i: usize| loop {
        if is_prompt(i) {
            return Some(i);
        }
        i = parent_of(app, i).filter(|&p| p != i)?;
    };
    let current = prompt_of(here);
    // Many at once share the columns, so only what can be read is looked up.
    let seen = |p: &Piece| p.x1 >= tracks.x as i32 && p.x0 < tracks.right() as i32;
    // On the strip of its prompt a lane has its name behind that.
    let behind: HashMap<usize, &Piece> = pieces
        .iter()
        .filter(|p| seen(p) && !is_prompt(p.i) && !begins(p.i) && lane_of(app, p.i).is_some())
        .filter_map(|p| Some((parent_of(app, p.i)?, p)))
        .collect();
    let named = |(name, won): (String, bool), ink: Color| {
        let mut out = styled(&name, Style::new().fg(ink));
        if won {
            out.extend(styled(" won", Style::new().fg(t.pass)));
        }
        out
    };
    for (y, row) in by_row(pieces, |p| is_prompt(p.i) || begins(p.i)) {
        let y = y - shape.bars as i32;
        for (p, x, room) in share(tracks, row.clone(), joints, y) {
            let own = is_prompt(p.i) && current == Some(p.i) || here == p.i;
            let on = app.cells.get(p.i).is_none_or(|c| c.lit.to >= 1.0);
            let ink = if own {
                t.ink
            } else if on {
                t.dim
            } else {
                t.faint
            };
            if !is_prompt(p.i)
                && let Some(lane) = lane_of(app, p.i)
            {
                put_spans(buf, tracks, x, y as u16, &cut(named(lane, ink), room));
                continue;
            }
            let Some((mark, text)) = prompt_of(p.i).and_then(step_of).and_then(asked) else {
                continue;
            };
            let mut line = styled(mark, Style::new().fg(if on { t.hot } else { t.faint }));
            line.extend(styled(&text, Style::new().fg(ink)));
            // A line that only passes by gives way to the words, when they would be cut to nothing.
            let free = share(tracks, row.clone(), &HashMap::new(), y);
            let free = free.iter().find(|f| f.0.i == p.i).map_or(room, |f| f.2);
            let passes = room < 16 && wide(&line) > room;
            let room = if passes { free } else { room };
            let lane = behind
                .get(&p.i)
                .and_then(|l| Some((l.x0, named(lane_of(app, l.i)?, ink))));
            let Some((from, name)) = lane.filter(|l| wide(&l.1) + 8 <= room) else {
                put_spans(buf, tracks, x, y as u16, &cut(line, room));
                continue;
            };
            let end = put_spans(buf, tracks, x, y as u16, &cut(line, room - wide(&name) - 3));
            let last = (x as usize + room - wide(&name)) as i32;
            let at = from.max(end as i32 + 3).min(last);
            put_spans(buf, tracks, at as u16, y as u16, &spans(&name));
        }
    }
}

/// Below a strip: what each step did.
fn labels(
    app: &App,
    buf: &mut Buffer,
    tracks: Rect,
    pieces: &[Piece],
    joints: &HashMap<(i32, i32), (u8, f32)>,
    here: usize,
) {
    let t = &app.theme;
    for (y, row) in by_row(pieces, |_| true) {
        for (p, x, room) in share(tracks, row, joints, y + 1) {
            let chosen = p.i == here;
            // Its block is tinted, so its words end with it.
            let room = match chosen {
                true => room.min((p.x1 - x as i32).max(3) as usize),
                false => room,
            };
            let shade = |c: Color| mix(t.ground, c, 0.35 + 0.65 * p.lit);
            let on = app.cells.get(p.i).is_none_or(|c| c.lit.to >= 1.0);
            let ink = if chosen {
                t.ink
            } else if on {
                t.dim
            } else {
                t.faint
            };
            let mut text = match app.item(p.i) {
                At::Live(r) => {
                    let phrase = app.runs.get(&r).map_or(String::new(), super::talk::phrase);
                    styled(&phrase, Style::new().fg(shade(t.hot)))
                }
                At::Step(s) => words(app, &app.tree.steps[s as usize], ink, &shade, room),
            };
            if chosen {
                text.iter_mut().for_each(|c| c.1 = c.1.add_modifier(BOLD));
            }
            put_spans(buf, tracks, x, y as u16 + 1, &cut(text, room));
        }
    }
}

fn parent_of(app: &App, i: usize) -> Option<usize> {
    match app.item(i) {
        At::Step(s) => app.tree.steps[s as usize].parent.map(|p| p as usize),
        At::Live(r) => app.runs.get(&r).map(|r| r.last as usize),
    }
}

/// Choose zoom and scroll so the playhead stays in view, and ease toward them.
fn frame_view(app: &mut App, w: u16) {
    let room = w as f32;
    let length = app.lanes.length as f32;
    let fit = room / length.max(1.0);
    let level = zoom_level(app, w);
    app.hits.zoom = level;
    let zoom = ZOOMS.get(level).copied().unwrap_or(fit.min(1.0));
    let view = room / zoom;
    let depth = app
        .index(app.at)
        .and_then(|i| app.lanes.depth.get(i))
        .copied()
        .unwrap_or(0) as f32;
    let now = app.now;
    // A step or so on either side of the playhead stays in view.
    let side = (view * 0.2).min(3.0);
    let (low, high) = (depth + 1.0 + side - view, depth - side);
    let scroll = app
        .tape
        .scroll
        .to
        .clamp(low.min(high), high.max(low))
        .clamp(0.0, (length - view).max(0.0));
    if !app.tape.settled {
        app.tape.zoom = crate::anim::Ease::at(zoom);
        app.tape.scroll = crate::anim::Ease::at(scroll);
        app.tape.settled = true;
    } else {
        let dur = if app.reduced { Duration::ZERO } else { ms(260) };
        let moved = app.tape.zoom.go(zoom, now, dur);
        if app.tape.scroll.go(scroll, now, dur) || moved {
            app.moving(ms(260));
        }
    }
}

/// The numbers of the steps on the top strip, at round distances, and the playhead at column `at`.
fn ruler(app: &App, buf: &mut Buffer, track: Rect, zoom: f32, x_of: &impl Fn(f32) -> f32, at: i32) {
    let t = &app.theme;
    let every = [1usize, 2, 5, 10, 20, 50, 100, 200]
        .into_iter()
        .find(|&n| n as f32 * zoom >= WORDS)
        .unwrap_or(500);
    let applied = app.applied.as_ref().map(|a| a.0 as usize);
    for i in 0..app.tree.steps.len() {
        let mine = applied == Some(i);
        if app.lanes.lane[i] != 0 || !(app.lanes.depth[i].is_multiple_of(every) || mine) {
            continue;
        }
        let x = x_of(app.lanes.depth[i] as f32).round() as i32;
        let label = if mine && zoom >= WORDS {
            format!("{i} applied")
        } else {
            i.to_string()
        };
        let end = x + label.len() as i32;
        // Never right beside the playhead, nor half a number.
        if x < track.x as i32
            || end > track.right() as i32
            || (x - 4..end + 4).contains(&at) && !mine
        {
            continue;
        }
        put(
            buf,
            track,
            x as u16,
            track.y,
            &label,
            if mine { t.pass } else { t.trace },
        );
    }
    put(buf, track, at as u16, track.y, "▼", t.hot);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tape_never_takes_the_screen() {
        for screen in 12..100 {
            for (lanes, words) in (0..40).flat_map(|n| [(n, true), (n, false)]) {
                let s = Shape::new(lanes, screen, words);
                assert!(
                    s.rows() <= screen / 2,
                    "{lanes} lanes on {screen} rows: {s:?}"
                );
                assert!(
                    s.lanes >= 1 && s.lane > s.bars + words as u16,
                    "every strip has room for its prompt: {s:?}"
                );
            }
        }
        let shown = |lanes, screen, words| Shape::new(lanes, screen, words).lanes;
        assert_eq!((shown(2, 45, true), shown(4, 45, true)), (2, 4));
        assert_eq!((shown(2, 24, false), shown(2, 24, true)), (2, 2));
        assert_eq!(shown(5, 60, true), 5);
    }

    #[test]
    fn the_chosen_strip_is_always_in_view() {
        for screen in 12..100 {
            for (all, words) in (1..12).flat_map(|n| [(n, true), (n, false)]) {
                let s = Shape::new(all, screen, words);
                for mine in 0..all {
                    let first = s.first(mine, all);
                    let shown = first..first + s.lanes as usize;
                    assert!(shown.contains(&mine), "{mine} of {all} on {screen}: {s:?}");
                    assert!(shown.end <= all, "no empty strip: {s:?}");
                    assert!(s.lanes < 2 || mine + 1 >= all || shown.contains(&(mine + 1)));
                }
            }
        }
    }

    #[test]
    fn a_larger_change_is_a_higher_block() {
        assert!(level(1) < level(20) && level(20) < level(400) && level(u32::MAX) <= 1.0);
    }

    #[test]
    fn words_are_cut_at_the_room_they_have() {
        let text = |room| {
            cut(styled("cart.py 日本", Style::new()), room)
                .iter()
                .map(|s| s.content.to_string())
                .collect::<String>()
        };
        assert_eq!(
            (text(12).as_str(), text(11).as_str(), text(6).as_str()),
            ("cart.py 日本", "cart.py 日…", "cart.…")
        );
        assert_eq!(text(9), "cart.py…");
    }
}
