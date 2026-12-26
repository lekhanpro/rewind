//! The page of `/pets`: the companions as a slider, each with its trick.

use super::{BOLD, band::hints, put, rect};
use crate::{
    app::App,
    clean::{fit, width},
};
use ratatui::{buffer::Buffer, layout::Rect, style::Color};
use rw_buddy::Pet;

pub(crate) fn draw(app: &mut App, buf: &mut Buffer, all: Rect) {
    let t = app.theme;
    let Some(p) = &app.parade else { return };
    let who = p.who();
    let middle = |buf: &mut Buffer, y: u16, text: &str, style| {
        let text = fit(text, all.width as usize);
        let x = all.x + (all.width.saturating_sub(width(&text) as u16)) / 2;
        put(buf, all, x, y, &text, style);
    };
    let foot = rect(all.x + 2, all.bottom() - 1, all.width - 4, 1);
    let keys: &[(&str, &str)] = &[
        ("← →", "look around"),
        ("enter", "take this one"),
        ("n", "nobody"),
        ("esc", "back"),
    ];
    hints(&t, buf, foot, keys);
    let tight = all.height < 22;
    if !tight {
        middle(buf, all.y + 2, "Who should keep you company?", t.dim());
    }
    // From below: the keys, air, the row of dots, air, what it does, its name.
    let dots = all.bottom().saturating_sub(if tight { 2 } else { 4 });
    let says = dots.saturating_sub(2);
    let name = says.saturating_sub(1);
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
    let top = all.y + if tight { 0 } else { 4 };
    let stage = rect(all.x, top, all.width, name.saturating_sub(top + 1));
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
    match app.theme.solid(app.theme.ground) {
        Color::Rgb(r, g, b) => [r, g, b],
        _ if app.theme.light => [250, 250, 248],
        _ => [16, 16, 16],
    }
}
