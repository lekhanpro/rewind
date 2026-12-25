//! The prompt. Its rule always says what enter will do.

use super::{bold, put, put_right, rect};
use crate::{
    app::{App, At, View, ms},
    clean::{fit, one_line, width},
    md,
    theme::mix,
};
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
    style::{Color, Style},
};
use rw_core::ROOT;

/// Rows for the rule and the text, and the first text row in view.
pub fn rows(app: &App, w: u16, height: u16) -> (u16, usize) {
    let (rows, (_, y)) = app.editor.layout(w as usize - 3);
    let most = (height as usize / 5).clamp(1, 8);
    let shown = rows.len().min(most);
    (1 + shown as u16, (y + 1).saturating_sub(shown))
}

pub fn ask_rows(app: &App, w: u16) -> u16 {
    app.asks.front().map_or(0, |q| {
        2 + detail(&q.detail, w, app).len() as u16 + (w < 60) as u16
    })
}

fn detail(text: &str, w: u16, app: &App) -> Vec<String> {
    let lines = md::wrap_plain(
        text,
        (w as usize).saturating_sub(4),
        Style::new().fg(app.theme.soft),
    );
    let mut out: Vec<String> = lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    // What is being agreed to must not be cut off without a word.
    if out.len() > 4 {
        let more = out.len() - 3;
        out.truncate(3);
        out.push(format!("and {more} more lines"));
    }
    out
}

/// What enter does, and whether that starts something new rather than carrying on.
pub fn intent(app: &App) -> (String, bool) {
    let here = app.anchor();
    let from = if here == ROOT {
        "the start".to_string()
    } else {
        format!("step {here}")
    };
    if let Some(a) = &app.armed {
        let check = a
            .check
            .as_ref()
            .map_or(String::new(), |c| format!(", check {c}"));
        return (format!("race {} lanes from {from}{check}", a.lanes), true);
    }
    match app.at {
        At::Live(_) if app.queued.is_some() => ("add to what is queued".into(), false),
        At::Live(_) => ("queue for when it finishes".into(), false),
        At::Step(ROOT) if app.tree.steps.len() <= 1 => ("start".into(), false),
        At::Step(_) if app.forks() => (format!("fork from {from}"), true),
        At::Step(_) => (format!("continue from {from}"), false),
    }
}

pub fn draw(app: &App, buf: &mut Buffer, area: Rect, ask: u16, first: usize) -> Option<Position> {
    let t = &app.theme;
    let mut y = area.y;
    if ask > 0 {
        question(app, buf, rect(area.x, y, area.width, ask));
        y += ask;
    }
    let (label, strong) = intent(app);
    let label = fit(&label, (area.width as usize).saturating_sub(8));
    let line = mix(t.rule, t.hot, if strong { 0.45 } else { 0.0 });
    put(buf, area, area.x, y, &"─".repeat(area.width as usize), line);
    let style = if strong {
        bold(t.hot)
    } else {
        Style::new().fg(t.soft)
    };
    put(buf, area, area.x + 2, y, &format!(" {label} "), style);
    if let Some((_, text)) = &app.queued {
        let room = (area.width as usize).saturating_sub(width(&label) + 18);
        if room > 6 {
            put_right(
                buf,
                area,
                y,
                &format!(" queued: {} ", fit(&one_line(text), room)),
                Style::new().fg(t.faint),
            );
        }
    }
    y += 1;

    let text = rect(
        area.x + 3,
        y,
        area.width - 3,
        area.bottom().saturating_sub(y),
    );
    put(
        buf,
        area,
        area.x,
        y,
        "›",
        if app.editor.is_empty() {
            t.faint
        } else {
            t.hot
        },
    );
    if app.editor.is_empty() {
        let hint = match (app.view, app.forks()) {
            _ if app.armed.is_some() => "Say what every lane should try",
            _ if app.tree.steps.len() <= 1 => "What should change?",
            (View::Race(_), _) => "",
            (_, true) => "Try something else from here",
            _ => "",
        };
        put(buf, text, text.x + 1, y, hint, t.faint);
        return Some(Position { x: text.x, y });
    }
    let (rows, (cx, cy)) = app.editor.layout(text.width as usize);
    for (i, r) in rows
        .iter()
        .skip(first)
        .take(text.height as usize)
        .enumerate()
    {
        put(buf, text, text.x, y + i as u16, r, t.bone);
    }
    if first > 0 {
        put(buf, area, area.x, y, "↑", t.faint);
    }
    Some(Position {
        x: text.x + cx as u16,
        y: y + (cy - first) as u16,
    })
}

/// A yes or no that cannot be missed: the only filled strip there is.
fn question(app: &App, buf: &mut Buffer, area: Rect) {
    let t = &app.theme;
    let Some(q) = app.asks.front() else { return };
    let shown = app.since(q.shown, ms(200));
    let back = mix(t.ground, t.hot, 0.13 * shown);
    let strip = rect(area.x, area.y, area.width, area.height.saturating_sub(1));
    buf.set_style(strip.intersection(buf.area), Style::new().bg(back));
    for y in strip.y..strip.bottom() {
        put(buf, strip, strip.x, y, "▎", mix(t.ground, t.hot, shown));
    }
    let on = |c: Color| Style::new().fg(mix(t.ground, c, shown)).bg(back);
    let narrow = area.width < 60;
    let answers = if narrow { 0 } else { 18 };
    let inner = rect(
        strip.x + 2,
        strip.y,
        strip.width.saturating_sub(3),
        strip.height,
    );
    let more = if app.asks.len() > 1 {
        format!("  1 of {}", app.asks.len())
    } else {
        String::new()
    };
    let text = fit(
        &format!("{}{more}", q.text),
        inner.width.saturating_sub(answers) as usize,
    );
    put(
        buf,
        inner,
        inner.x,
        inner.y,
        &text,
        bold(mix(t.ground, t.bone, shown)),
    );
    for (i, l) in detail(&q.detail, area.width, app).iter().enumerate() {
        put(buf, inner, inner.x, inner.y + 1 + i as u16, l, on(t.soft));
    }
    let y = if narrow { strip.bottom() - 1 } else { inner.y };
    let mut x = if narrow {
        inner.x
    } else {
        inner.right().saturating_sub(15)
    };
    for (key, word) in [("y", "yes"), ("n", "no")] {
        x = put(
            buf,
            inner,
            x,
            y,
            &format!(" {key} "),
            Style::new().fg(t.ground).bg(mix(t.ground, t.hot, shown)),
        );
        x = put(buf, inner, x + 1, y, word, on(t.bone)) + 2;
    }
}
