//! The conversation up to the playhead.

use super::{clock, put, put_line, rect};
use crate::{
    app::{App, At, LiveTool, Run},
    clean::{fit, fit_end, one_line, width},
    md,
    theme::{Theme, mix},
};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
};
use rw_core::*;
use serde_json::Value;
use std::rc::Rc;

/// One screen row, and the tool call a click on it opens.
#[derive(Clone, Default)]
pub struct Row {
    pub line: Line<'static>,
    pub call: Option<String>,
}

impl From<Line<'static>> for Row {
    fn from(line: Line<'static>) -> Self {
        Row { line, call: None }
    }
}

/// Columns left of the text for step numbers.
const MARGIN: usize = 6;
const WIDEST: usize = 96;
const OPEN_ROWS: usize = 200;

pub fn draw(app: &mut App, buf: &mut Buffer, area: Rect) {
    let text_w = (area.width as usize).saturating_sub(MARGIN).min(WIDEST);
    let path = app.tree.path(app.anchor());
    let here = app.anchor();
    let t = app.theme;
    let need = area.height as usize + app.talk_scroll;

    // Built from the end, so a long session costs no more than a short one.
    let mut blocks: Vec<(Option<StepId>, Rc<Vec<Row>>)> = vec![];
    let mut total = 0;
    let live = live_rows(app, text_w);
    if !live.is_empty() {
        total += live.len();
        blocks.push((None, Rc::new(live)));
    }
    for &id in path.iter().rev() {
        if total > need {
            break;
        }
        let rows = step_rows(app, id, text_w);
        total += rows.len();
        blocks.push((Some(id), rows));
    }
    blocks.reverse();
    app.talk_scroll = app
        .talk_scroll
        .min(total.saturating_sub(area.height as usize));
    let skip = total.saturating_sub(area.height as usize + app.talk_scroll);

    let mut at = 0;
    for (id, rows) in blocks {
        for (i, row) in rows.iter().enumerate() {
            let y = at;
            at += 1;
            if y < skip || y - skip >= area.height as usize {
                continue;
            }
            let y = area.y + (y - skip) as u16;
            // The first row of a step is a blank or a rule; its number goes with the first words.
            if let Some(id) = id.filter(|_| i == 1) {
                let now = id == here && matches!(app.at, At::Step(_));
                let style = if now {
                    super::bold(t.hot)
                } else {
                    Style::new().fg(t.faint)
                };
                put(buf, area, area.x, y, &format!("{id:>3}"), style);
            }
            let body = rect(area.x + MARGIN as u16, y, text_w as u16, 1).intersection(area);
            put_line(buf, body, y, &row.line);
            if let Some(call) = &row.call {
                app.hits.tools.push((body, call.clone()));
            }
        }
    }
    if app.talk_scroll > 0 {
        let more = format!(" {} more below ", app.talk_scroll);
        super::put_right(
            buf,
            area,
            area.bottom().saturating_sub(1),
            &more,
            Style::new().fg(t.bone).bg(t.raised),
        );
    }
}

/// A finished step as rows. The first row is always a separator.
pub fn step_rows(app: &mut App, id: StepId, w: usize) -> Rc<Vec<Row>> {
    if let Some(rows) = app.rows.get(&(id, w)) {
        return rows.clone();
    }
    let rows = Rc::new(build(app, id, w));
    if app.rows.len() > 2000 {
        app.rows.clear();
    }
    app.rows.insert((id, w), rows.clone());
    rows
}

fn build(app: &App, id: StepId, w: usize) -> Vec<Row> {
    let t = &app.theme;
    let Some(step) = app.tree.get(id) else {
        return vec![];
    };
    let mut rows: Vec<Row> = vec![];
    if step.kind == StepKind::Root {
        return rows;
    }
    for m in &step.messages {
        match m {
            Message::User { text } => {
                let start = app
                    .tree
                    .steps
                    .iter()
                    .map(|s| s.at)
                    .find(|&at| at > 0)
                    .unwrap_or(step.at);
                let time = clock(step.at.saturating_sub(start) / 1000);
                rows.push(cut(&time, w, t));
                rows.extend(
                    md::wrap_plain(text, w, super::bold(t.bone))
                        .into_iter()
                        .map(Row::from),
                );
            }
            Message::Assistant { text, calls, .. } => {
                rows.push(Row::default());
                rows.extend(md::render(text, w, t).into_iter().map(Row::from));
                if !text.trim().is_empty() && !calls.is_empty() {
                    rows.push(Row::default());
                }
                for call in calls {
                    let result = step.messages.iter().find_map(|m| match m {
                        Message::Tool {
                            call_id,
                            output,
                            ok,
                        } if *call_id == call.id => Some((output.as_str(), *ok)),
                        _ => None,
                    });
                    tool_rows(app, step, call, result, w, &mut rows);
                }
            }
            Message::Tool { .. } => {}
        }
    }
    rows
}

/// Every prompt is a cut in the tape: a rule with its time.
fn cut(time: &str, w: usize, t: &Theme) -> Row {
    let line = "─".repeat(w.saturating_sub(time.len() + 1));
    Line::from(vec![
        Span::styled(line, t.rule),
        Span::raw(" "),
        Span::styled(time.to_string(), t.faint),
    ])
    .into()
}

/// What a call acts on, in one line.
pub fn subject(call: &ToolCall) -> String {
    let v = match &call.args {
        Value::Object(o) => [
            "command",
            "cmd",
            "path",
            "file_path",
            "pattern",
            "query",
            "url",
        ]
        .iter()
        .find_map(|k| o.get(*k).and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| {
            if o.is_empty() {
                String::new()
            } else {
                call.args.to_string()
            }
        }),
        Value::String(s) => s.clone(),
        v => v.to_string(),
    };
    one_line(&v)
}

fn is_command(call: &ToolCall) -> bool {
    call.args.get("command").or(call.args.get("cmd")).is_some()
}

pub fn counts(added: u32, removed: u32, t: &Theme) -> Vec<Span<'static>> {
    let mut out = vec![];
    if added > 0 || removed == 0 {
        out.push(Span::styled(format!("+{added}"), t.pass));
    }
    if removed > 0 {
        let gap = if out.is_empty() { "" } else { " " };
        out.push(Span::styled(format!("{gap}−{removed}"), t.gone));
    }
    out
}

fn tool_line(
    call: &ToolCall,
    open: &str,
    right: Vec<Span<'static>>,
    w: usize,
    t: &Theme,
    hot: bool,
) -> Row {
    let name = fit(&one_line(&call.name), 9);
    let used: usize = right.iter().map(|s| width(&s.content)).sum();
    let head = 2 + 8.max(width(&name) + 1);
    let room = w.saturating_sub(head + used + 2);
    let what = if is_command(call) {
        fit(&subject(call), room)
    } else {
        fit_end(&subject(call), room)
    };
    let gap = w.saturating_sub(head + width(&what) + used);
    let mut spans = vec![
        Span::styled(format!("{open} "), if hot { t.hot } else { t.faint }),
        Span::styled(format!("{name:<w$}", w = head - 2), t.dim),
        Span::styled(what, if hot { t.bone } else { t.soft }),
        Span::raw(" ".repeat(gap)),
    ];
    spans.extend(right);
    Row {
        line: Line::from(spans),
        call: Some(call.id.clone()),
    }
}

fn output_rows(text: &str, max: usize, w: usize, t: &Theme, rows: &mut Vec<Row>) {
    let lines: Vec<&str> = text.trim_end().lines().collect();
    let cut = lines.len().saturating_sub(max);
    let side = || Span::styled("  │ ", t.rule);
    if cut > 0 {
        rows.push(
            Line::from(vec![
                side(),
                Span::styled(format!("{cut} lines above"), t.faint),
            ])
            .into(),
        );
    }
    for l in &lines[cut..] {
        rows.push(
            Line::from(vec![
                side(),
                Span::styled(fit(l, w.saturating_sub(4)), t.dim),
            ])
            .into(),
        );
    }
}

fn tool_rows(
    app: &App,
    step: &Step,
    call: &ToolCall,
    result: Option<(&str, bool)>,
    w: usize,
    rows: &mut Vec<Row>,
) {
    let t = &app.theme;
    let open = app.expanded(&call.id);
    let (output, ok) = result.unwrap_or(("", true));
    let subject = subject(call);
    let change = step
        .changes
        .iter()
        .find(|c| !c.by_shell && c.path.to_string_lossy() == subject);
    let right = match change {
        _ if !ok => vec![Span::styled("failed", t.gone)],
        Some(c) => counts(c.added, c.removed, t),
        None => {
            let n = output.trim_end().lines().count();
            let s = if n == 1 { "" } else { "s" };
            vec![Span::styled(
                if n == 0 {
                    "done".into()
                } else {
                    format!("{n} line{s}")
                },
                t.faint,
            )]
        }
    };
    rows.push(tool_line(
        call,
        if open { "▾" } else { "▸" },
        right,
        w,
        t,
        false,
    ));
    if open {
        output_rows(output, OPEN_ROWS, w, t, rows);
    } else if !ok {
        output_rows(output, 3, w, t, rows);
    }
    // Which command of several did it is not known, so they are named after the last one.
    let last = step.messages.iter().rev().find_map(|m| match m {
        Message::Assistant { calls, .. } => calls.iter().rev().find(|c| is_command(c)),
        _ => None,
    });
    if last.is_some_and(|l| l.id == call.id) {
        let made: Vec<_> = step.changes.iter().filter(|c| c.by_shell).collect();
        if !made.is_empty() {
            let names: Vec<_> = made
                .iter()
                .map(|c| one_line(&c.path.to_string_lossy()))
                .collect();
            let s = if made.len() == 1 { "" } else { "s" };
            let head = format!("  ⣿ {} file{s} changed by the shell  ", made.len());
            let names = fit(&names.join("  "), w.saturating_sub(width(&head)));
            rows.push(
                Line::from(vec![
                    Span::styled(head, t.sand),
                    Span::styled(names, t.faint),
                ])
                .into(),
            );
        }
    }
}

/// The unfinished end of the run at the playhead.
pub fn live_rows(app: &App, w: usize) -> Vec<Row> {
    let run = match app.at {
        At::Live(r) => app.runs.get(&r),
        At::Step(s) => app
            .runs
            .values()
            .find(|r| !r.active() && r.last == s && app.run_at() == Some(r.id)),
    };
    run.map(|r| run_rows(app, r, w, 8)).unwrap_or_default()
}

pub fn run_rows(app: &App, run: &Run, w: usize, tail: usize) -> Vec<Row> {
    let t = &app.theme;
    let mut rows: Vec<Row> = vec![];
    if !run.text.trim().is_empty() {
        rows.push(Row::default());
        let end = run
            .text
            .char_indices()
            .nth(run.shown as usize)
            .map_or(run.text.len(), |(i, _)| i);
        let mut lines = md::render(&run.text[..end], w, t);
        if run.active() && end < run.text.len() {
            // The newest letters come up out of the ground.
            if let Some(last) = lines.last_mut().and_then(|l| l.spans.last_mut()) {
                let text = last.content.to_string();
                let from = text.char_indices().rev().nth(5).map_or(0, |(i, _)| i);
                let (style, tail) = (last.style, text[from..].to_string());
                last.content = text[..from].to_string().into();
                if let Some(l) = lines.last_mut() {
                    l.spans
                        .push(Span::styled(tail, style.fg(mix(t.ground, t.soft, 0.5))));
                }
            }
        }
        rows.extend(lines.into_iter().map(Row::from));
    }
    if !run.tools.is_empty() {
        rows.push(Row::default());
    }
    for tool in &run.tools {
        live_tool(app, tool, w, tail, &mut rows);
    }
    let failed = |text: &str| {
        Line::from(vec![
            Span::styled("✕ ", t.gone),
            Span::styled(text.to_string(), t.gone),
        ])
    };
    match run.state {
        RunState::Failed => {
            rows.push(Row::default());
            let note = if run.note.is_empty() {
                "The run failed"
            } else {
                &run.note
            };
            rows.extend(
                md::wrap_plain(note, w.saturating_sub(2), Style::new())
                    .into_iter()
                    .map(|l| {
                        let text: String = l.spans.iter().map(|s| s.content.as_ref()).collect();
                        Row::from(failed(&text))
                    }),
            );
        }
        RunState::Cancelled => {
            rows.push(Row::default());
            rows.push(Line::styled("Stopped here", t.dim).into());
        }
        RunState::Done { .. } => {}
        state => {
            let busy = run.tools.iter().any(|t| t.ended.is_none());
            if !busy {
                rows.push(Row::default());
                rows.push(status(app, run, state, w));
            }
        }
    }
    rows
}

fn status(app: &App, run: &Run, state: RunState, w: usize) -> Row {
    let t = &app.theme;
    let word = match state {
        RunState::Waiting => "waiting for you",
        RunState::Checking => "running the check",
        RunState::Working => "working",
        _ => "thinking",
    };
    let mut spans = meter(app, run);
    spans.push(Span::styled(format!(" {word} "), t.dim));
    spans.push(Span::styled(clock(run.seconds(app.now)), t.faint));
    let note = match state {
        RunState::Checking => run.note.clone(),
        _ => run
            .thinking
            .trim_end()
            .lines()
            .last()
            .map(one_line)
            .unwrap_or_default(),
    };
    let used: usize = spans.iter().map(|s| width(&s.content)).sum();
    if !note.is_empty() && w > used + 8 {
        let style = Style::new().fg(t.faint).add_modifier(Modifier::ITALIC);
        spans.push(Span::styled(
            format!("   {}", fit(&note, w - used - 3)),
            style,
        ));
    }
    Line::from(spans).into()
}

/// A level meter, as on a tape machine: it moves with what is really coming in.
pub fn meter(app: &App, run: &Run) -> Vec<Span<'static>> {
    let bars = level_bars(app, run, 3);
    bars.into_iter()
        .map(|b| Span::styled(crate::draw::tape::EIGHTHS[b].to_string(), app.theme.hot))
        .collect()
}

/// `n` heights from 1 to 7.
pub fn level_bars(app: &App, run: &Run, n: usize) -> Vec<usize> {
    let time = if app.reduced {
        0.0
    } else {
        app.now.as_secs_f32()
    };
    (0..n)
        .map(|i| {
            let wave =
                (time * (7.0 + i as f32 * 1.3) + i as f32 * 2.1 + run.id as f32).sin() * 0.5 + 0.5;
            1 + (wave * (0.25 + 0.75 * run.activity) * 6.0).round() as usize
        })
        .collect()
}

fn live_tool(app: &App, tool: &LiveTool, w: usize, tail: usize, rows: &mut Vec<Row>) {
    let t = &app.theme;
    let running = tool.ended.is_none();
    let right = match tool.ended {
        None => vec![Span::styled(
            clock(app.now.saturating_sub(tool.since).as_secs()),
            t.faint,
        )],
        Some(true) => vec![Span::styled("done", t.faint)],
        Some(false) => vec![Span::styled("failed", t.gone)],
    };
    // A slow blink, on and off once a second, like a recording light.
    let on = app.reduced || (app.now.as_millis() / 500).is_multiple_of(2);
    let dot = match (running, on) {
        (true, true) => "●",
        (true, false) => "○",
        _ => "▸",
    };
    rows.push(tool_line(&tool.call, dot, right, w, t, running));
    let open = app.expanded(&tool.call.id);
    if (running || open || tool.ended == Some(false)) && !tool.out.is_empty() {
        output_rows(&tool.out, if open { OPEN_ROWS } else { tail }, w, t, rows);
    }
}
