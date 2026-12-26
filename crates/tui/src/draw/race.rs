//! Several attempts at one prompt, in the same column as everything else.

use super::{clock, talk};
use crate::{
    app::{App, Run},
    clean::{fit, one_line, width},
    row::{Act, Row},
    theme::Theme,
};
use ratatui::{style::Style, text::Span};
use rw_core::*;

/// "3 lanes from step 5, checked with cargo test". The step is the one the user chose, not the prompt that was
/// added to it.
pub fn about(app: &App, race: u32) -> String {
    let Some(r) = app.races.get(&race) else {
        return String::new();
    };
    let chosen = app.tree.get(r.from).and_then(|s| s.parent).unwrap_or(ROOT);
    let from = match app.tree.get(chosen) {
        Some(s) if s.kind != StepKind::Root => format!("step {chosen}, \"{}\"", s.title),
        _ => "the start".into(),
    };
    let check = r
        .check
        .as_ref()
        .map_or(String::new(), |c| format!(", checked with {}", one_line(c)));
    format!("{} lanes from {from}{check}", r.runs.len())
}

/// Its number, and who runs it when that was chosen.
pub fn lane(r: &Run) -> String {
    let who = if r.who.is_empty() {
        String::new()
    } else {
        format!(" {}", fit(&r.who, 24))
    };
    format!("Lane {}{who}", r.lane + 1)
}

/// Files a run changed so far, the newest numbers of each.
fn changed(app: &App, run: RunId) -> Vec<(String, u32, u32)> {
    let mut out: Vec<(String, u32, u32)> = vec![];
    for s in app.tree.steps.iter().filter(|s| s.run == run) {
        for c in &s.changes {
            let name = c
                .path
                .file_name()
                .map_or(String::new(), |n| one_line(&n.to_string_lossy()));
            match out.iter_mut().find(|f| f.0 == name) {
                Some(f) => (f.1, f.2) = (f.1 + c.added, f.2 + c.removed),
                None => out.push((name, c.added, c.removed)),
            }
        }
    }
    out
}

fn files_line(app: &App, run: RunId, w: usize, t: &Theme) -> Vec<Span<'static>> {
    let files = changed(app, run);
    let mut out = vec![];
    let mut used = 0;
    for (i, (name, a, r)) in files.iter().enumerate() {
        let mut part = vec![Span::styled(
            format!("{}{name}", if i > 0 { ", " } else { "" }),
            t.dim(),
        )];
        part.extend(talk::counts(*a, *r, t).into_iter().map(|mut s| {
            let trimmed = s.content.replacen("  ", " ", 1);
            s.content = trimmed.into();
            s
        }));
        let n: usize = part.iter().map(|s| width(&s.content)).sum();
        if used + n + 8 > w && i > 0 {
            out.push(Span::styled(
                format!(" and {} more", files.len() - i),
                t.faint(),
            ));
            break;
        }
        used += n;
        out.extend(part);
    }
    out
}

/// Without the marks of the markdown it is written in, which are only worth their place in full text.
fn bare(text: &str) -> String {
    one_line(text).replace(['`', '*'], "")
}

/// The newest thing the lane said.
fn words(app: &App, r: &Run) -> String {
    let live = r.text.trim();
    if !live.is_empty() {
        let end = live
            .char_indices()
            .nth(r.shown as usize)
            .map_or(live.len(), |(i, _)| i);
        return bare(&live[..end]);
    }
    let said = app
        .tree
        .steps
        .iter()
        .rev()
        .filter(|s| s.run == r.id)
        .find_map(|s| {
            s.messages.iter().find_map(|m| match m {
                Message::Assistant { text, .. } if !text.trim().is_empty() => Some(bare(text)),
                _ => None,
            })
        });
    said.unwrap_or_default()
}

fn state(r: &Run, won: bool, t: &Theme) -> (&'static str, Style, String) {
    let green = Style::new().fg(t.pass);
    let red = Style::new().fg(t.gone);
    match r.state {
        RunState::Done { passed: Some(true) } if won => ("✓", green, "passed and kept".into()),
        RunState::Done { passed: Some(true) } => ("✓", green, "passed".into()),
        RunState::Done {
            passed: Some(false),
        } => ("✕", red, "failed the check".into()),
        RunState::Done { passed: None } => ("·", t.dim(), "done".into()),
        RunState::Failed => ("✕", red, "broke off".into()),
        RunState::Cancelled => ("·", t.dim(), "stopped".into()),
        _ => ("▸", t.hot(), talk::phrase(r)),
    }
}

/// Three lines a lane, or side by side when the user asks for it and there is room.
pub fn live(app: &App, race: u32, w: usize) -> Vec<Row> {
    let t = &app.theme;
    let Some(r) = app.races.get(&race) else {
        return vec![];
    };
    let mut out = vec![
        Row::text(fit(&about(app, race), w), t.dim()),
        Row::default(),
    ];
    let runs: Vec<&Run> = r.runs.iter().filter_map(|r| app.runs.get(r)).collect();
    if app.columns && app.hits.width >= 120 && runs.len() > 1 {
        out.extend(columns(app, r, &runs, w));
        return out;
    }
    let copies = app.copy_size(runs.len());
    let left = copies.map_or(0, |c| c.0 + 2);
    let room = w.saturating_sub(left as usize);
    for (i, run) in runs.iter().enumerate() {
        let act = Act::Lane(run.id);
        let won = r.winner == Some(run.last) && r.over.is_some();
        let (sign, style, what) = state(run, won, t);
        let time = clock(run.seconds(app.now));
        let head = lane(run);
        let what = fit(&what, room.saturating_sub(width(&head) + time.len() + 7));
        let used = width(&head) + 4 + width(&what);
        let mut first = vec![
            Span::styled(head, t.strong()),
            Span::styled(format!("  {sign} "), style),
            Span::styled(what, if run.active() { t.text() } else { style }),
        ];
        let gap = room.min(72).saturating_sub(used + time.len()).max(2);
        first.push(Span::styled(
            format!("{}{time}", " ".repeat(gap)),
            t.faint(),
        ));
        let pad = |r: Row| r.indent(left).act(act);
        if let Some((_, rows)) = copies {
            // The copy stands on the last line of its lane.
            let lead = rows.saturating_sub(3) as usize;
            let mut first = Row::default().act(act);
            first.pet = Some(run.id);
            out.push(first);
            (1..lead).for_each(|_| out.push(Row::default().act(act)));
        }
        out.push(pad(Row::new(first)));
        out.push(pad(Row::text(fit(&words(app, run), room), t.dim())));
        let files = files_line(app, run.id, room, t);
        out.push(pad(if files.is_empty() {
            Row::text("no changes yet", t.faint())
        } else {
            Row::new(files)
        }));
        if i + 1 < runs.len() {
            out.push(Row::default());
        }
    }
    out
}

fn columns(app: &App, race: &crate::app::Race, runs: &[&Run], w: usize) -> Vec<Row> {
    let t = &app.theme;
    let n = runs.len().min(4);
    let gap = 4;
    let col = (w - gap * (n - 1)) / n;
    let height = app.hits.text.height.saturating_sub(6).clamp(6, 40) as usize;
    let lanes: Vec<Vec<Row>> = runs
        .iter()
        .take(n)
        .map(|r| {
            let won = race.winner == Some(r.last) && race.over.is_some();
            let (sign, style, what) = state(r, won, t);
            let mut rows = vec![
                Row::new(vec![
                    Span::styled(fit(&lane(r), col.saturating_sub(10)), t.strong()),
                    Span::styled(format!("  {}", clock(r.seconds(app.now))), t.faint()),
                ]),
                Row::new(vec![
                    Span::styled(format!("{sign} "), style),
                    Span::styled(fit(&what, col - 2), t.text()),
                ]),
                Row::default(),
            ];
            let mut story: Vec<Row> = vec![];
            for s in app
                .tree
                .steps
                .iter()
                .filter(|s| s.run == r.id && s.kind == StepKind::Model)
            {
                for m in &s.messages {
                    let Message::Assistant { text, calls, .. } = m else {
                        continue;
                    };
                    if !text.trim().is_empty() {
                        story.extend(crate::md::render(&crate::clean(text), col, t));
                    }
                    for c in calls {
                        let (_, mut did, what) = super::verbs::words(c);
                        let ended = s.messages.iter().find_map(|m| match m {
                            Message::Tool {
                                call_id,
                                ok,
                                output,
                            } if *call_id == c.id => Some((*ok, output)),
                            _ => None,
                        });
                        let refused = ended.is_some_and(|(ok, output)| {
                            !ok && super::verbs::refused(c, output).is_some()
                        });
                        if refused {
                            did = super::verbs::undone(c);
                        }
                        let (word, style) = match ended.map(|e| e.0) {
                            Some(false) if refused => ("", t.dim),
                            Some(false) => ("  failed", t.gone),
                            Some(true) if super::verbs::tells(c) => ("  passed", t.pass),
                            _ => ("", t.dim),
                        };
                        story.push(Row::new(vec![
                            Span::styled(
                                fit(&format!("{did} {what}"), col.saturating_sub(word.len())),
                                t.dim(),
                            ),
                            Span::styled(word, style),
                        ]));
                    }
                }
                story.push(Row::default());
            }
            if !r.text.trim().is_empty() {
                story.extend(crate::md::render(&r.text, col, t));
            }
            let skip = story.len().saturating_sub(height);
            let blank = |r: &Row| r.width() == 0;
            rows.extend(story.into_iter().skip(skip).skip_while(blank));
            while rows.len() > 3 && rows.last().is_some_and(blank) {
                rows.pop();
            }
            rows
        })
        .collect();
    let tall = lanes.iter().map(Vec::len).max().unwrap_or(0);
    (0..tall)
        .map(|y| {
            let mut spans = vec![];
            for (i, lane) in lanes.iter().enumerate() {
                let cell = lane.get(y).cloned().unwrap_or_default();
                let used = cell.width();
                spans.extend(cell.spans);
                if i + 1 < n {
                    spans.push(Span::raw(" ".repeat((col + gap).saturating_sub(used))));
                }
            }
            Row::new(spans)
        })
        .collect()
}

/// A race that is over: a line for each lane, and the winner's work follows below.
pub fn folded(app: &App, race: u32, w: usize) -> Vec<Row> {
    let t = &app.theme;
    let Some(r) = app.races.get(&race) else {
        return vec![];
    };
    let mut out = vec![Row::text(fit(&about(app, race), w), t.dim())];
    for run in r.runs.iter().filter_map(|r| app.runs.get(r)) {
        let won = r.winner == Some(run.last);
        let (sign, style, what) = state(run, won, t);
        let mut line = vec![
            Span::styled(format!("{sign} "), style),
            Span::styled(lane(run) + "  ", if won { t.strong() } else { t.dim() }),
            Span::styled(format!("{what}  "), style),
            Span::styled(format!("{}  ", clock(run.seconds(app.now))), t.faint()),
        ];
        let used: usize = line.iter().map(|s| width(&s.content)).sum();
        line.extend(files_line(app, run.id, w.saturating_sub(used + 2), t));
        out.push(Row::new(line).indent(2).act(Act::Lane(run.id)));
    }
    out
}
