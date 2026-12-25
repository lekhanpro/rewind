//! Lanes of a race side by side.

use super::{bold, clock, dim, put, put_line, put_right, rect, side, talk};
use crate::{
    anim::out_cubic,
    app::{App, PULSE, Run, ms},
    clean::{fit, fit_end, one_line},
    theme::mix,
};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Style},
};
use rw_core::*;

/// The narrowest column in which a lane still says something.
const COLUMN: u16 = 26;

pub fn draw(app: &mut App, buf: &mut Buffer, area: Rect, id: u32) {
    let t = app.theme;
    let race = &app.races[&id];
    let (runs, over, winner) = (race.runs.clone(), race.over, race.winner);
    let what = if race.text.is_empty() {
        "Race".to_string()
    } else {
        race.text.clone()
    };
    let from = if race.from == ROOT {
        "the start".into()
    } else {
        format!("step {}", race.from)
    };
    let check = race
        .check
        .as_ref()
        .map_or(String::new(), |c| format!("   check {c}"));
    let facts = format!("{} lanes from {from}{check}", runs.len());
    put(
        buf,
        area,
        area.x,
        area.y,
        &fit(&what, area.width as usize),
        bold(t.bone),
    );
    put(
        buf,
        area,
        area.x,
        area.y + 1,
        &fit(&facts, area.width as usize),
        t.faint,
    );
    let top = area.y + 3;
    let body = rect(area.x, top, area.width, area.bottom().saturating_sub(top));
    if runs.is_empty() || body.height == 0 {
        return;
    }
    let n = runs.len() as u16;
    let gap = if area.width >= 100 { 4 } else { 2 };
    let col = (area.width.saturating_sub(gap * (n - 1))) / n;
    let here = app.run_at();
    let fade = over.map_or(0.0, |o| out_cubic(app.since(Some(o), ms(360))));
    // The same number of file rows in every lane keeps their work side by side.
    let files = runs
        .iter()
        .map(|&id| {
            side::changes_of(
                app,
                app.tree.steps.iter().filter(|s| s.run == id).map(|s| s.id),
            )
            .len()
        })
        .max()
        .unwrap_or(0)
        .clamp(1, (body.height as usize / 5).clamp(1, 5)) as u16;
    for (i, id) in runs.iter().enumerate() {
        let Some(last) = app.runs.get(id).map(|r| r.last) else {
            continue;
        };
        let won = winner == Some(last);
        let lane = if col >= COLUMN {
            rect(body.x + i as u16 * (col + gap), body.y, col, body.height)
        } else {
            let h = (body.height / n).max(2);
            rect(
                body.x,
                body.y + i as u16 * h,
                body.width,
                h.min(body.bottom().saturating_sub(body.y + i as u16 * h)),
            )
        };
        if lane.height == 0 {
            continue;
        }
        column(app, buf, lane, *id, here == Some(*id), won, files);
        if over.is_some() && !won {
            dim(
                buf,
                rect(lane.x, lane.y + 1, lane.width, lane.height - 1),
                t.ground,
                0.55 * fade,
            );
        }
        app.hits.lanes.push((lane, *id));
    }
}

fn verdict(app: &App, run: &Run, won: bool) -> (String, Color) {
    let t = &app.theme;
    match run.state {
        RunState::Done { passed: Some(true) } if won => ("✓ wins".into(), t.pass),
        RunState::Done { passed: Some(true) } => ("✓ passed".into(), t.pass),
        RunState::Done {
            passed: Some(false),
        } => ("✕ check failed".into(), t.gone),
        RunState::Done { passed: None } if won => ("wins".into(), t.pass),
        RunState::Done { passed: None } => ("done".into(), t.soft),
        RunState::Failed => ("✕ broke off".into(), t.gone),
        RunState::Cancelled => ("stopped".into(), t.dim),
        RunState::Checking => ("checking".into(), t.bone),
        RunState::Waiting => ("waiting for you".into(), t.hot),
        _ => ("running".into(), t.soft),
    }
}

fn column(
    app: &mut App,
    buf: &mut Buffer,
    area: Rect,
    id: RunId,
    here: bool,
    won: bool,
    files: u16,
) {
    let t = app.theme;
    let run = &app.runs[&id];
    let flash = match (run.state, run.ended) {
        (RunState::Done { passed: Some(true) }, Some(e)) => 1.0 - app.since(Some(e), PULSE),
        _ => 0.0,
    };
    let edge = if here {
        t.hot
    } else if won {
        t.pass
    } else {
        t.rule
    };
    let edge = mix(edge, t.pass, flash);
    let line = if here || won { "━" } else { "─" };
    put(
        buf,
        area,
        area.x,
        area.y,
        &line.repeat(area.width as usize),
        edge,
    );
    if flash > 0.0 {
        let glow = area.intersection(buf.area);
        for y in glow.y..glow.bottom() {
            let down = (y - glow.y) as f32 / glow.height as f32;
            buf.set_style(
                rect(glow.x, y, glow.width, 1),
                Style::new().bg(mix(t.ground, t.pass, flash * 0.2 * (1.0 - down))),
            );
        }
    }
    let mut y = area.y + 1;
    let (word, color) = verdict(app, run, won);
    let x = put(
        buf,
        area,
        area.x,
        y,
        &format!("Lane {}", run.lane + 1),
        bold(if here { t.bone } else { t.soft }),
    );
    put(buf, area, x + 2, y, &clock(run.seconds(app.now)), t.faint);
    if won {
        put_right(buf, area, y, &format!(" {word} "), bold(t.ground).bg(color));
    } else {
        put_right(buf, area, y, &word, color);
    }
    y += 1;

    let steps: Vec<StepId> = app
        .tree
        .steps
        .iter()
        .filter(|s| s.run == id)
        .map(|s| s.id)
        .collect();
    let made = side::changes_of(app, steps.iter().copied());
    let (added, removed) = side::sums(&made);
    let action = last_action(app, id);
    let note = run.note.clone();
    let finished = !run.active();
    if area.height < 9 {
        // Stacked lanes: numbers and the newest action, on one row or two.
        let s = if made.len() == 1 { "" } else { "s" };
        let mut x = area.x;
        if area.height < 3 {
            // Between the time and the verdict.
            (x, y) = (area.x + 15, y - 1);
        }
        x = put(buf, area, x, y, &format!("{} file{s}", made.len()), t.dim) + 2;
        for span in talk::counts(added, removed, &t) {
            x = put(buf, area, x, y, &span.content, span.style);
        }
        let text = if finished && !note.is_empty() {
            note
        } else {
            action
        };
        if area.height >= 4 {
            (x, y) = (area.x, y + 1);
        } else {
            x += 3;
        }
        if area.height >= 3 {
            put(
                buf,
                area,
                x,
                y,
                &fit(&text, area.right().saturating_sub(x) as usize),
                t.soft,
            );
        }
        return;
    }

    y += 1;
    let s = if made.len() == 1 { "" } else { "s" };
    let head = if made.is_empty() {
        "nothing changed yet".into()
    } else {
        format!("{} file{s}", made.len())
    };
    put(buf, area, area.x, y, &head, t.dim);
    side::totals(app, buf, rect(area.x, y, area.width, 1), added, removed);
    y += 1;
    for c in made.iter().take(files as usize) {
        let mut row = rect(area.x + 2, y, area.width.saturating_sub(2), 1);
        side::totals(app, buf, row, c.added, c.removed);
        row.width = row.width.saturating_sub(10);
        put(
            buf,
            row,
            row.x,
            y,
            &fit_end(&one_line(&c.path.to_string_lossy()), row.width as usize),
            t.soft,
        );
        y += 1;
    }
    if made.len() > files as usize {
        put(
            buf,
            area,
            area.x + 2,
            y,
            &format!("{} more", made.len() - files as usize),
            t.faint,
        );
    }

    let foot = if finished && !note.is_empty() { 2 } else { 0 };
    let y = area.y + 5 + files + 1;
    let log = rect(
        area.x,
        y,
        area.width,
        area.bottom().saturating_sub(y + foot),
    );
    let w = area.width as usize;
    let mut rows = vec![];
    for s in steps {
        if app.tree.steps[s as usize].kind == StepKind::Model {
            rows.extend(talk::step_rows(app, s, w).iter().cloned());
        }
    }
    rows.extend(talk::run_rows(app, &app.runs[&id], w, 4));
    if rows.first().is_some_and(|r| r.line.spans.is_empty()) {
        rows.remove(0);
    }
    let skip = rows.len().saturating_sub(log.height as usize);
    for (i, r) in rows.iter().skip(skip).enumerate() {
        put_line(buf, log, log.y + i as u16, &r.line);
    }
    if skip > 0 {
        dim(
            buf,
            rect(log.x, log.y, log.width, 1.min(log.height)),
            t.ground,
            0.5,
        );
    }
    if foot > 0 {
        let color = if app.runs[&id].passed() == Some(true) {
            t.pass
        } else {
            t.gone
        };
        put(buf, area, area.x, area.bottom() - 1, &fit(&note, w), color);
    }
}

/// The newest thing a lane did, in a few words.
fn last_action(app: &App, id: RunId) -> String {
    let run = &app.runs[&id];
    if let Some(tool) = run.tools.last() {
        return format!(
            "{} {}",
            one_line(&tool.call.name),
            talk::subject(&tool.call)
        );
    }
    match run.text.trim_end().lines().last() {
        Some(l) => l.to_string(),
        None => app
            .tree
            .steps
            .iter()
            .rev()
            .find(|s| s.run == id)
            .map(|s| s.title.clone())
            .unwrap_or_default(),
    }
}
