//! A bar to slide along, for a choice that has an order: how hard to think, how much to allow, how many lanes. The companion walks to the
//! chosen place and shows what it means.

use super::{BOLD, fill, put, put_right, rect, wipe};
use crate::{
    app::App,
    clean::{fit, width},
    dial::What,
    theme::mix,
};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Style},
};

/// What the bar is about, drawn over the composer like a list. Returns the ground it takes.
pub(crate) fn draw(app: &mut App, buf: &mut Buffer, band: Rect, all: Rect) -> Option<Rect> {
    let t = app.theme;
    let home = app.home.is_some();
    let glass = app.home.as_ref().is_some_and(|h| h.panel.is_some());
    let pet = app.buddy.as_ref().map(|b| b.size(app.cell));
    let (now, still) = (app.now, app.reduced);
    let d = app.dial.as_ref()?;
    let n = d.stops.len();
    if n == 0 {
        return None;
    }
    let from = band
        .bottom()
        .saturating_sub(if band.height >= 5 { 2 } else { 0 });
    let below = all.bottom().saturating_sub(from);
    let above = band.y.saturating_sub(all.y);
    let down = home && below >= 7;
    let pad = (all.height >= 20) as u16;
    let room = if down { below } else { above };
    // Title, then the companion or a line of air, the bar, its names, air, what it means.
    // Nobody walks on the one about effort. At its far end the whole band turns instead.
    let effort = d.what == What::Effort;
    let walks = pet.filter(|p| !effort && room >= p.1 + 5 + 2 * pad && all.width >= 60);
    let tall = match walks {
        Some(p) => p.1,
        None if effort && room >= 7 + 2 * pad => 2,
        None => 1,
    };
    let high = 1 + tall + 2 + 2;
    if room < high + pad || band.width < 24 {
        // No room for a bar: only what is chosen, and that there is more on both sides.
        if room == 0 {
            return None;
        }
        let sheet = rect(band.x, if down { from } else { band.y - 1 }, band.width, 1);
        let line = rect(sheet.x + 2, sheet.y, sheet.width.saturating_sub(2), 1);
        wipe(buf, sheet);
        fill(buf, sheet, t.fill);
        let stop = &d.stops[d.at];
        let name = format!("‹ {} ›", stop.name);
        let x = put(buf, line, line.x, line.y, &name, t.hot());
        let about = fit(&stop.about, line.right().saturating_sub(x + 2) as usize);
        put(buf, line, x + 2, line.y, &about, t.dim());
        return Some(sheet);
    }
    let top = if down { from } else { band.y - high - pad };
    let sheet = rect(
        band.x,
        top - if down { 0 } else { pad },
        band.width,
        high + pad + if down { 1 } else { pad },
    );
    let sheet = sheet.intersection(all);
    wipe(buf, sheet);
    fill(buf, sheet, t.fill);
    let inset = 2 + home as u16 + 2 * glass as u16;
    let line = |y: u16| rect(sheet.x + inset, y, sheet.width.saturating_sub(2 * inset), 1);

    put(buf, line(top), sheet.x + inset, top, d.title(), t.strong());
    // Everywhere else the last line of the screen says it.
    if home {
        put_right(buf, line(top), top, "← →   enter   esc", t.faint());
    }

    // The bar keeps to the middle, so that the ways on it stay short.
    let span = line(top).width.min(84).saturating_sub(6).max(12);
    let x0 = sheet.x + (sheet.width - span) / 2;
    let y = top + 1 + tall;
    let at = |i: f32| x0 as f32 + i * (span - 1) as f32 / (n - 1).max(1) as f32;
    let here = if still { d.at as f32 } else { d.x.get(now) };
    let mark = at(here).round() as u16;
    let part = |x: u16| (x - x0) as f32 / (span - 1) as f32;
    let secs = now.as_secs_f32();
    let level = here / (n - 1).max(1) as f32;
    // From quiet to the accent, and at the far end on towards white hot.
    let glow = |f: f32| {
        let warm = mix(t.trace, t.hot, (f * 1.35).min(1.0));
        mix(
            warm,
            t.solid(t.ink),
            ((f - 0.72) / 0.28).clamp(0.0, 1.0) * 0.55,
        )
    };
    // The bar grows out of its beginning when it opens.
    let open = if still { 1.0 } else { d.opened(now) };
    for x in x0..x0 + span {
        let f = part(x);
        if f > open {
            break;
        }
        let lit = x <= mark;
        let color = if lit {
            let wave = if still {
                0.0
            } else {
                (x as f32 * 0.42 - secs * (2.0 + 9.0 * level)).sin() * (0.08 + 0.26 * level)
            };
            match wave >= 0.0 {
                true => mix(glow(f), t.solid(t.ink), wave),
                false => mix(glow(f), t.ground, -wave),
            }
        } else {
            t.rule
        };
        put(
            buf,
            sheet,
            x,
            y,
            if lit { "━" } else { "─" },
            Style::new().fg(color),
        );
    }
    let label = |i: usize| {
        let w = width(&d.stops[i].name) as u16;
        let x = at(i as f32).round() as u16;
        let most = sheet.right().saturating_sub(w + 1);
        (
            x.saturating_sub(w / 2)
                .clamp(sheet.x + 1, most.max(sheet.x + 1)),
            w,
        )
    };
    let fit_all = (1..n).all(|i| label(i - 1).0 + label(i - 1).1 < label(i).0);
    let mut spots = vec![];
    for (i, stop) in d.stops.iter().enumerate() {
        let x = at(i as f32).round() as u16;
        spots.push(x);
        if part(x) > open {
            continue;
        }
        let (sign, style) = if i as f32 <= here + 0.01 {
            ("●", Style::new().fg(glow(part(x))))
        } else {
            ("○", t.faint())
        };
        put(buf, sheet, x, y, sign, style);
        let chosen = i == d.at;
        // The chosen name is always there, and the others where they do not touch it.
        let (lx, w) = label(i);
        let (cx, cw) = label(d.at);
        let apart = lx + w < cx || cx + cw < lx;
        if chosen || (apart && (fit_all || i % 2 == 0 || i + 1 == n)) {
            let style = if chosen {
                t.hot().add_modifier(BOLD)
            } else {
                t.dim()
            };
            put(buf, sheet, lx, y + 1, &stop.name, style);
            // A light passes over the word that was just chosen.
            let run = now.saturating_sub(d.turned).as_secs_f32();
            if chosen && d.moved && !still && run < 0.7 {
                let front = lx as f32 - 3.0 + run / 0.7 * (w as f32 + 6.0);
                for cx in lx..(lx + w).min(sheet.right()) {
                    let near = (cx as f32 - front) / 1.4;
                    let lit = mix(t.hot, t.solid(t.ink), (-near * near).exp());
                    buf[(cx, y + 1)].set_style(Style::new().fg(lit));
                }
            }
        }
    }
    put(
        buf,
        sheet,
        mark,
        y,
        "◆",
        Style::new().fg(glow(level.max(0.5))).add_modifier(BOLD),
    );
    let about = &d.stops[d.at].about;
    let text = fit(about, line(top).width as usize);
    let ax = sheet.x + (sheet.width.saturating_sub(width(&text) as u16)) / 2;
    put(buf, sheet, ax, y + 3, &text, t.dim());

    // It stands on the bar, right above the mark.
    let stand = walks.map(|(w, h)| {
        let x = mark
            .saturating_sub(w / 2)
            .clamp(sheet.x, sheet.right().saturating_sub(w));
        rect(x, y - h, w, h)
    });
    app.hits.dial = Some(super::DialAt {
        bar: rect(x0, y.saturating_sub(1), span, 3),
        spots,
        stand,
    });
    // The pixels keep away from the round corners of the glass.
    let area = rect(
        sheet.x + 2 * glass as u16,
        sheet.y,
        sheet.width - 4 * glass as u16,
        sheet.height,
    );
    pixels(app, buf, area, (mark - area.x) as f64 + 0.5);
    Some(sheet)
}

/// The pixels of the highest effort, behind whatever stands in `area`. The light comes from the column `from`.
pub(crate) fn pixels(app: &mut App, buf: &mut Buffer, area: Rect, from: f64) {
    let Some(burst) = app.burst.as_ref().filter(|b| b.there() > 0.0) else {
        return;
    };
    let t = app.theme;
    let on = burst.there();
    // Letters have to be read on violet, whatever the theme is.
    for p in area.intersection(buf.area).positions() {
        let cell = &mut buf[p];
        if cell.symbol() == " " {
            continue;
        }
        let bright = cell.modifier.contains(BOLD) || cell.fg == t.hot;
        let to = if bright {
            Color::Rgb(255, 255, 255)
        } else {
            Color::Rgb(214, 205, 240)
        };
        cell.fg = mix(t.solid(cell.fg), to, on);
    }
    let ground = super::pets::rgb(t.solid(t.fill), t.light);
    if app.cell.is_some() {
        app.pictures.burst = Some((area, from, ground));
    } else {
        burst.render(area, buf, from, ground, app.depth());
    }
}

/// Colours that run into each other and end where they begin. `at` counts rounds.
pub(crate) fn spectrum(at: f32, light: bool) -> Color {
    const DARK: [u32; 6] = [0xa78bfa, 0xf472b6, 0xfb7185, 0xfbbf24, 0x4ade80, 0x38bdf8];
    const LIGHT: [u32; 6] = [0x7c3aed, 0xdb2777, 0xe11d48, 0xb45309, 0x15803d, 0x0369a1];
    let all = if light { LIGHT } else { DARK };
    let of = |i: usize| {
        let c = all[i % all.len()];
        Color::Rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
    };
    let x = at.rem_euclid(1.0) * all.len() as f32;
    mix(of(x as usize), of(x as usize + 1), x.fract())
}
