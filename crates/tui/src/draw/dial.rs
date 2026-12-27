//! A bar to slide along, for a choice that has an order: how hard to think, how much to allow, how many lanes. The companion walks to the
//! chosen place and shows what it means.

use super::{BOLD, fill, put, put_right, rect, wipe};
use crate::{
    app::App,
    clean::{fit, width},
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
    let walks = pet.filter(|p| room >= p.1 + 5 + 2 * pad && all.width >= 60);
    let tall = walks.map_or(1, |p| p.1);
    let high = 1 + tall + 2 + 2;
    if room < high + pad || band.width < 24 {
        return None;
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
    put_right(buf, line(top), top, "← →   enter   esc", t.faint());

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
        let shown = names_fit(&d.stops, span) || chosen || i == 0 || i + 1 == n;
        let far = (i as i32 - d.at as i32).abs();
        let near = !names_fit(&d.stops, span) && !chosen && far == 1;
        if shown && !near {
            let w = width(&stop.name) as u16;
            let lx = x
                .saturating_sub(w / 2)
                .clamp(sheet.x + 1, sheet.right().saturating_sub(w + 1));
            let style = if chosen {
                t.hot().add_modifier(BOLD)
            } else {
                t.dim()
            };
            put(buf, sheet, lx, y + 1, &stop.name, style);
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
    // At the far end it throws sparks.
    if !still && level > 0.7 && walks.is_some() {
        let step = (secs * 7.0) as u16;
        let many = ((level - 0.7) / 0.3 * 9.0) as u16;
        for i in 0..many {
            let r = crate::anim::noise(i * 13 + 5, step / 3 + i);
            let rise = (step + i * 2) % (tall + 1);
            let sx = mark as i32 + ((r - 0.5) * 26.0) as i32;
            let sy = y.saturating_sub(1 + rise);
            let fade = rise as f32 / (tall + 1) as f32;
            if sx > sheet.x as i32 && sx < sheet.right() as i32 && sy > top {
                let sign = if (step + i) % 3 == 0 { "✦" } else { "·" };
                let color: Color = mix(glow(1.0), t.fill, fade);
                put(buf, sheet, sx as u16, sy, sign, Style::new().fg(color));
            }
        }
    }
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
    Some(sheet)
}

/// Whether all names stand beside each other.
fn names_fit(stops: &[crate::dial::Stop], span: u16) -> bool {
    let each = span as usize / stops.len().max(1);
    stops.iter().all(|s| width(&s.name) + 2 <= each)
}
