//! One frame. Top to bottom: a line of facts, the stage (conversation and files, or a race, or a panel), the
//! prompt, the tape, a line of keys.

pub mod panels;
mod pixels;
mod prompt;
mod race;
pub mod side;
pub mod talk;
pub mod tape;

use crate::{
    anim::{in_out, noise, progress},
    app::{App, At, DISSOLVE, INTRO, Overlay, Tone, View, ms},
    clean::{fit, fit_end, width},
    theme::mix,
};
use ratatui::{
    Frame,
    buffer::Buffer,
    layout::{Position, Rect},
    style::{Color, Modifier, Style},
    text::Line,
};
use rw_core::RunId;
use tachyonfx::Effect;

/// Where things were drawn, for the mouse.
#[derive(Default)]
pub struct Hits {
    pub(crate) tape: Rect,
    pub(crate) side: Rect,
    pub(crate) steps: Vec<(Rect, At)>,
    pub(crate) tools: Vec<(Rect, String)>,
    pub(crate) files: Vec<(Rect, usize)>,
    pub(crate) lanes: Vec<(Rect, RunId)>,
    pub(crate) wide: bool,
    pub(crate) zoom: usize,
}

impl Hits {
    pub(crate) fn step_near(&self, x: u16, y: u16) -> Option<At> {
        let away = |r: &Rect| {
            let dx = if x < r.x {
                r.x - x
            } else {
                (x + 1).saturating_sub(r.right())
            };
            let dy = if y < r.y {
                r.y - y
            } else {
                (y + 1).saturating_sub(r.bottom())
            };
            (dy, dx)
        };
        self.steps
            .iter()
            .min_by_key(|(r, _)| away(r))
            .map(|&(_, at)| at)
    }
}

pub(crate) fn contains(r: Rect, x: u16, y: u16) -> bool {
    r.contains(Position { x, y })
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

pub(crate) fn put_line(buf: &mut Buffer, area: Rect, y: u16, line: &Line<'_>) {
    let mut x = area.x;
    for s in &line.spans {
        x = put(buf, area, x, y, &s.content, s.style);
    }
}

pub(crate) fn bold(c: Color) -> Style {
    Style::new().fg(c).add_modifier(Modifier::BOLD)
}

fn rect(x: u16, y: u16, w: u16, h: u16) -> Rect {
    Rect {
        x,
        y,
        width: w,
        height: h,
    }
}

/// Fade everything drawn in `area` toward the ground.
pub(crate) fn dim(buf: &mut Buffer, area: Rect, ground: Color, by: f32) {
    if by <= 0.0 {
        return;
    }
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            if let Some(c) = buf.cell_mut((x, y)) {
                c.fg = mix(c.fg, ground, by);
                c.bg = mix(c.bg, ground, by);
            }
        }
    }
}

pub(crate) fn play(
    slot: &mut Option<Effect>,
    dt: std::time::Duration,
    buf: &mut Buffer,
    area: Rect,
) {
    if let Some(fx) = slot {
        let ms = dt.as_millis().min(1000) as u32;
        fx.process(
            tachyonfx::Duration::from_millis(ms),
            buf,
            area.intersection(*buf.area()),
        );
        if fx.done() {
            *slot = None;
        }
    }
}

pub fn draw(app: &mut App, frame: &mut Frame) {
    let all = frame.area();
    let t = app.theme;
    let dt = std::mem::take(&mut app.fx_dt);
    let buf = frame.buffer_mut();
    buf.set_style(all, Style::new().fg(t.soft).bg(t.ground));
    app.hits = Hits::default();
    if all.width < 24 || all.height < 9 {
        put(buf, all, all.x, all.y, "Rewind needs more room", t.dim);
        return t.reduce(buf);
    }

    let edge = if all.width >= 100 { 2 } else { 1 };
    let page = rect(all.x + edge, all.y, all.width - 2 * edge, all.height);
    let roomy = all.height >= 26;

    let tape_rows = tape::rows(app, all.height);
    let (prompt_rows, cursor_row) = prompt::rows(app, page.width, all.height);
    let hint_y = all.bottom() - 1;
    let tape = rect(
        page.x,
        hint_y - tape_rows - roomy as u16,
        page.width,
        tape_rows,
    );
    let ask = prompt::ask_rows(app, page.width).min(all.height / 3);
    let prompt = rect(
        page.x,
        tape.y.saturating_sub(prompt_rows + ask + roomy as u16),
        page.width,
        prompt_rows + ask,
    );
    let stage_y = all.y + if all.height >= 22 { 2 } else { 1 };
    let stage = rect(
        page.x,
        stage_y,
        page.width,
        prompt.y.saturating_sub(stage_y + roomy as u16),
    );

    header(app, buf, rect(page.x, all.y, page.width, 1));
    match app.view {
        _ if app.overlay.is_some() => {
            panels::draw(app, buf, stage);
            play(&mut app.panel_fx, dt, buf, stage);
        }
        View::Race(id) if app.races.contains_key(&id) => race::draw(app, buf, stage, id),
        _ => talk_and_files(app, buf, stage, dt),
    }
    dissolve(app, buf, stage);
    let cursor = prompt::draw(app, buf, prompt, ask, cursor_row);
    tape::draw(app, buf, tape);
    hint(app, buf, rect(page.x, hint_y, page.width, 1));

    let mut cursor = app.overlay.is_none().then_some(cursor).flatten();
    if let Some(start) = app.intro {
        let p = progress(app.now, start, INTRO);
        panels::opening(app, buf, all, stage, p);
        cursor = None;
    }
    t.reduce(buf);
    if let Some(c) = cursor.filter(|c| all.contains(*c)) {
        frame.set_cursor_position(c);
    }
}

fn talk_and_files(app: &mut App, buf: &mut Buffer, stage: Rect, dt: std::time::Duration) {
    if app.tree.steps.len() <= 1 && app.runs.is_empty() {
        app.hits.wide = true;
        return panels::empty(app, buf, stage);
    }
    app.hits.wide = stage.width >= 104;
    if !app.hits.wide {
        if app.show_files {
            side::draw(app, buf, stage);
            play(&mut app.diff_fx, dt, buf, stage);
        } else {
            talk::draw(app, buf, stage);
        }
        return;
    }
    let gap = 4;
    // Prose stops at a readable width; what is left over goes to the code.
    let side_w = (stage.width * 42 / 100)
        .max(stage.width.saturating_sub(106))
        .min(130);
    let talk = rect(stage.x, stage.y, stage.width - side_w - gap, stage.height);
    let side = rect(stage.right() - side_w, stage.y, side_w, stage.height);
    talk::draw(app, buf, talk);
    for y in stage.y..stage.bottom() {
        put(
            buf,
            stage,
            side.x - 2,
            y,
            "│",
            mix(app.theme.rule, app.theme.ground, 0.35),
        );
    }
    side::draw(app, buf, side);
    let below = rect(
        side.x,
        side.y + 1,
        side.width,
        side.height.saturating_sub(1),
    );
    play(&mut app.diff_fx, dt, buf, below);
}

/// The old view gives way to the new one behind a soft front that moves the way the playhead does.
fn dissolve(app: &mut App, buf: &mut Buffer, stage: Rect) {
    let (hot, ground) = (app.theme.hot, app.theme.ground);
    if let Some(tr) = &app.transition
        && let Some(old) = tr.old.as_ref().filter(|o| o.area == stage)
    {
        let t = in_out(progress(app.now, tr.start, DISSOLVE)) * 1.35;
        for y in stage.y..stage.bottom() {
            let mut keep_pair = None;
            for x in stage.x..stage.right() {
                let along = (x - stage.x) as f32 / stage.width.max(1) as f32;
                let along = if tr.forward { along } else { 1.0 - along };
                let front = t - (along + (noise(x, y) - 0.5) * 0.16 + 0.15);
                let was = &old[(x, y)];
                // Both halves of a wide character must come from the same picture.
                let use_old = keep_pair.take().unwrap_or(front < 0.0);
                let wide = width(was.symbol()) > 1 || width(buf[(x, y)].symbol()) > 1;
                if wide {
                    keep_pair = Some(use_old);
                }
                if use_old {
                    buf[(x, y)] = was.clone();
                }
                let near = (1.0 - front.abs() / 0.16).max(0.0);
                if near > 0.0 {
                    let c = &mut buf[(x, y)];
                    c.fg = mix(mix(c.fg, ground, near * 0.55), hot, near * 0.22);
                    c.bg = mix(c.bg, hot, near * 0.045);
                }
            }
        }
    }
    let mut shot = Buffer::empty(stage);
    for y in stage.y..stage.bottom() {
        for x in stage.x..stage.right() {
            shot[(x, y)] = buf[(x, y)].clone();
        }
    }
    app.shot = Some(shot);
}

fn header(app: &App, buf: &mut Buffer, area: Rect) {
    let t = &app.theme;
    let mut x = put(buf, area, area.x, area.y, "◂◂ ", t.hot);
    x = put(buf, area, x, area.y, "rewind", bold(t.bone));

    let (state, color) = match &app.applied {
        Some((s, ..)) => (format!("step {s} is in your folder"), t.pass),
        None => ("your folder is untouched".to_string(), t.dim),
    };
    let mut used = rw_core::Usage::default();
    app.tree.steps.iter().for_each(|s| used += s.usage);
    let tokens = format!("{} in  {} out", short(used.input), short(used.output));
    let mut right = area.right();
    if area.width >= 56 {
        right = put_right(buf, area, area.y, &state, color).saturating_sub(3);
    }
    if used.output > 0 && area.width >= 110 {
        let left = rect(area.x, area.y, right.saturating_sub(area.x), 1);
        right = put_right(buf, left, area.y, &tokens, t.faint).saturating_sub(3);
    }
    let room = (right.saturating_sub(x + 3)) as usize;
    let project = fit_end(&app.project, room.min(48));
    let x = put(buf, area, x + 3, area.y, &project, t.soft);
    let room = (right.saturating_sub(x + 3)) as usize;
    if room > 8 {
        put(buf, area, x + 3, area.y, &fit(&app.model, room), t.faint);
    }
}

pub(crate) fn short(n: u64) -> String {
    match n {
        0..1000 => n.to_string(),
        1000..10_000 => format!("{:.1}k", n as f64 / 1000.0),
        10_000..1_000_000 => format!("{}k", n / 1000),
        _ => format!("{:.1}m", n as f64 / 1e6),
    }
}

pub(crate) fn clock(secs: u64) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

fn hint(app: &App, buf: &mut Buffer, area: Rect) {
    let t = &app.theme;
    // News matters more than keys: when both do not fit, whole keys go.
    let news = app
        .notice
        .as_ref()
        .map_or(0, |n| (width(&n.0) as u16 + 2).min(area.width));
    let room = area.right() - news;
    let mut keys = |pairs: &[(&str, &str)]| {
        let mut x = area.x;
        for (k, what) in pairs {
            if x as usize + width(k) + width(what) + 1 > room as usize {
                break;
            }
            x = put(buf, area, x, area.y, k, t.soft);
            x = put(buf, area, x + 1, area.y, what, t.faint) + 3;
        }
    };
    let typed = app.editor.text();
    if typed.starts_with('/') && !typed.contains(char::is_whitespace) && app.overlay.is_none() {
        let some: Vec<_> = crate::keys::COMMANDS
            .iter()
            .filter(|(n, _)| n.starts_with(typed))
            .copied()
            .collect();
        if !some.is_empty() {
            keys(&some);
        }
    } else {
        contextual(app, typed, &mut keys);
    }
    if let Some((text, tone, until)) = &app.notice {
        let age = 6.0 - until.saturating_sub(app.now).as_secs_f32();
        let color = match tone {
            Tone::Plain => t.bone,
            Tone::Good => t.pass,
            Tone::Bad => t.gone,
        };
        let shown = if app.reduced {
            1.0
        } else {
            (age / ms(200).as_secs_f32()).min(1.0)
        };
        put_right(
            buf,
            area,
            area.y,
            &fit(text, area.width as usize),
            mix(t.ground, color, shown),
        );
    }
}

fn contextual(app: &App, typed: &str, keys: &mut impl FnMut(&[(&str, &str)])) {
    let live = app.live().next().is_some();
    if let Some(o) = &app.overlay {
        match o {
            Overlay::Help => keys(&[("esc", "close")]),
            Overlay::Apply {
                plan: Some(p),
                sent: false,
                ..
            } if p.conflicts.is_empty() && !p.changes.is_empty() => {
                keys(&[("enter", "copy them"), ("esc", "back"), ("↑ ↓", "scroll")])
            }
            Overlay::Apply { .. } => keys(&[("esc", "back"), ("↑ ↓", "scroll")]),
            Overlay::Unapply { .. } => keys(&[("enter", "put them back"), ("esc", "leave them")]),
        }
    } else if !app.asks.is_empty() {
        if app.editor.is_empty() {
            keys(&[("y", "yes, this once"), ("n", "no")])
        } else {
            keys(&[("alt+y", "yes, this once"), ("alt+n", "no")])
        }
    } else if !typed.is_empty() {
        keys(&[
            (
                "enter",
                if app.queued.is_some() || matches!(app.at, At::Live(_)) {
                    "queue"
                } else {
                    "send"
                },
            ),
            ("alt+enter", "new line"),
            (
                "ctrl+r",
                if app.armed.is_some() {
                    "no race"
                } else {
                    "race it"
                },
            ),
            ("ctrl+← →", "scrub"),
        ])
    } else if app.tree.steps.len() <= 1 && !live {
        keys(&[
            ("tab", "use the example"),
            ("?", "help"),
            ("ctrl+c", "quit"),
        ])
    } else if let View::Race(_) = app.view {
        keys(&[
            ("← →", "lane"),
            ("enter", "open it"),
            ("a", "apply"),
            ("esc", "leave the race"),
            ("?", "help"),
        ])
    } else {
        let mut v = vec![("← →", "scrub")];
        if app.lanes.count > 1 {
            v.push(("↑ ↓", "lanes"));
        }
        v.push(("tab", if app.hits.wide { "next file" } else { "files" }));
        if app.layer_step().is_some() {
            v.push(("a", "apply"));
        }
        if app.applied.is_some() {
            v.push(("u", "unapply"));
        }
        v.push(("ctrl+r", "race"));
        if live {
            v.push(("ctrl+c", "stop"));
        }
        v.push(("?", "help"));
        keys(&v)
    }
}
