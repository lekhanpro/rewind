//! The page of `/pets`: the companions as a slider, each with its trick.

use super::{
    BOLD,
    band::{hints, notice},
    put, rect,
};
use crate::{
    app::App,
    clean::{fit, width},
};
use ratatui::{buffer::Buffer, layout::Rect, style::Color};
use rw_buddy::{Parade, Pet};

pub(crate) fn draw(app: &mut App, buf: &mut Buffer, all: Rect) {
    let t = app.theme;
    let Some(p) = &app.parade else { return };
    let who = p.who();
    let middle = |buf: &mut Buffer, y: u16, text: &str, style| {
        let text = fit(text, all.width as usize);
        let x = all.x + (all.width.saturating_sub(width(&text) as u16)) / 2;
        put(buf, all, x, y, &text, style);
    };
    // From top to bottom: the question, air, the stage, air, its name, what it does, air, the dots. All of it stands
    // together a little above the middle, and the keys at the end like everywhere.
    let tight = all.height < 22;
    let (above, below) = if tight { (0, 5) } else { (2, 6) };
    let room = all.height.saturating_sub(above + below + 1);
    let high = Parade::rows((all.width, room), app.cell);
    let whole = above + high + below;
    let free = all.height.saturating_sub(whole + 1);
    let y = all.y + (free * 2).div_ceil(5);
    let stage = rect(all.x, y + above, all.width, high);
    let name = stage.bottom() + (below - 5);
    let (says, dots) = (name + 1, name + 3);
    if !tight {
        middle(buf, y, "Who should keep you company?", t.dim());
    }
    let here = app.has_buddy() && app.pet == who;
    let title = format!("{} the {}", who.name(), who.animal());
    middle(buf, name, &title, t.hot().add_modifier(BOLD));
    let trick = match here {
        true => format!("{}, and is with you now", who.trick()),
        false => who.trick().to_string(),
    };
    middle(buf, says, &trick, t.dim());
    let n = Pet::ALL.len() as u16;
    let from = all.x + all.width.saturating_sub(n * 2 - 1) / 2;
    for (i, p) in Pet::ALL.into_iter().enumerate() {
        let (sign, style) = if p == who {
            ("●", t.hot())
        } else {
            ("·", t.faint())
        };
        put(buf, all, from + 2 * i as u16, dots, sign, style);
    }
    let keys: &[(&str, &str)] = &[
        ("← →", "look around"),
        ("enter", "take this one"),
        ("n", "nobody"),
        ("esc", "back"),
    ];
    let foot = rect(all.x + 2, all.bottom() - 1, all.width - 4, 1);
    if !notice(app, buf, foot) {
        hints(&t, buf, foot, keys);
    }
    app.hits.parade = stage;
    if app.cell.is_some() {
        app.pictures.parade = Some(stage);
    } else {
        let ground = ground(app);
        p.render(stage, buf, ground, app.depth());
    }
}

/// The ground as numbers, also where the terminal did not say it.
pub(crate) fn ground(app: &App) -> [u8; 3] {
    rgb(app.theme.solid(app.theme.ground), app.theme.light)
}

pub(crate) fn rgb(c: Color, light: bool) -> [u8; 3] {
    match c {
        Color::Rgb(r, g, b) => [r, g, b],
        _ if light => [250, 250, 248],
        _ => [16, 16, 16],
    }
}
