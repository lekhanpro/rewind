//! Every command has a motion of its own: a wave of bars that does what the command does. It plays once when a command is run, and again
//! and again below the list of commands for the one that is marked.

use super::{put, rect};
use crate::{
    anim::{noise, out_cubic},
    app::App,
    theme::{Theme, mix},
};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Style},
};
use std::time::Duration;

/// How long it takes.
pub(crate) const PLAY: Duration = Duration::from_millis(1150);
/// The same with the rest before it begins anew.
const AGAIN: f32 = 1.7;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Motion {
    /// Out from where it was typed.
    Ripple,
    /// Time runs to the left.
    Back,
    /// Comes down and stays a moment.
    Land,
    /// What was, and what is.
    Part,
    /// Both ends come together.
    Squeeze,
    /// A light looks everywhere.
    Scan,
    /// Half, and half of that, until it is found.
    Halve,
    /// Takes off.
    Launch,
    /// Swept clean.
    Sweep,
    Heartbeat,
    /// Several run, and one is first.
    Lanes,
    Twinkle,
    /// As if somebody wrote.
    Write,
    /// All colours go by.
    Parade,
    /// The light goes out.
    Fade,
    /// Round and round.
    Turn,
    /// Steps up, one after the other.
    Steps,
}

fn motion(name: &str) -> Motion {
    use Motion::*;
    match name {
        "undo" | "rewind" | "unapply" | "history" | "sessions" => Back,
        "apply" => Land,
        "diff" => Part,
        "compact" => Squeeze,
        "check" | "find" | "search" => Scan,
        "bisect" => Halve,
        "copy" | "export" => Launch,
        "new" => Sweep,
        "jobs" | "status" => Heartbeat,
        "race" | "agents" | "team" | "workflow" | "guests" => Lanes,
        "theme" | "pets" | "skills" | "plugins" | "mcp" => Twinkle,
        "btw" | "rename" | "memory" | "init" | "vim" => Write,
        "help" => Parade,
        "quit" => Fade,
        "loop" | "autocheck" | "fallback" | "helpers" => Turn,
        "goal" | "plan" | "effort" | "mode" | "cost" | "context" => Steps,
        _ => Ripple,
    }
}

/// A place of its own on the ring of colours for every name.
fn hue(name: &str) -> f32 {
    let sum = name
        .bytes()
        .fold(17u16, |h, b| h.wrapping_mul(31).wrapping_add(b as u16));
    noise(sum, 3)
}

fn bump(d: f32, wide: f32) -> f32 {
    (-(d / wide) * (d / wide)).exp()
}

/// How high the bar at `x` stands at `t`, both 0 to 1, and how far its colour is from that of the command.
fn wave(m: Motion, x: f32, t: f32) -> (f32, f32) {
    let ease = out_cubic(t);
    // Comes quickly and leaves slowly.
    let alive = (t * 9.0).min(1.0) * (1.0 - ((t - 0.62) / 0.38).clamp(0.0, 1.0));
    let sway = |k: f32, v: f32| 0.5 + 0.5 * (x * k - t * v).sin();
    let (h, c) = match m {
        Motion::Ripple => (
            bump(x - ease * 1.15, 0.09) + 0.25 * sway(40.0, 9.0) * bump(x - ease * 0.8, 0.3),
            x * 0.4,
        ),
        Motion::Back => {
            let front = 1.1 - ease * 1.2;
            let tail = if x > front {
                (1.0 - (x - front) * 1.6).max(0.0)
            } else {
                0.0
            };
            (tail * (0.35 + 0.65 * sway(46.0, -34.0)), (1.0 - x) * 0.4)
        }
        Motion::Land => {
            let drop = (t * 2.6 - (x - 0.5).abs() * 0.9).clamp(0.0, 1.0);
            // It arrives, gives a little and rests.
            let spring = 1.0 - (1.0 - drop).powi(2) * (drop * 13.0).cos().abs();
            (
                0.62 * drop * spring + 0.3 * bump(drop - 0.35, 0.16),
                0.08 * x,
            )
        }
        Motion::Part => {
            let away = (x - 0.5).abs() * 2.0;
            (
                bump(away - ease, 0.16) + 0.35 * ((away < ease) as u8 as f32) * sway(60.0, 6.0),
                0.0,
            )
        }
        Motion::Squeeze => {
            let away = (x - 0.5).abs() * 2.0;
            let edge = 1.0 - ease * 0.93;
            (
                (away < edge) as u8 as f32 * (0.2 + 0.8 * ease) * (0.7 + 0.3 * sway(50.0, 12.0)),
                away * 0.3,
            )
        }
        Motion::Scan => {
            let at = 0.5 - 0.5 * (t * std::f32::consts::PI * 2.0).cos();
            (bump(x - at, 0.045) + 0.16 * sway(90.0, 0.0), x * 0.25)
        }
        Motion::Halve => {
            let (mut lo, mut hi, target) = (0.0f32, 1.0f32, 0.68);
            for _ in 0..(t * 9.0) as usize {
                let half = (lo + hi) / 2.0;
                if target < half { hi = half } else { lo = half }
            }
            let inside = (lo..=hi).contains(&x) as u8 as f32;
            (
                inside * (0.35 + 0.65 * (1.0 - (hi - lo))) + 0.07,
                0.35 * (hi - lo),
            )
        }
        Motion::Launch => {
            let up = (t * 1.7 - x * 0.7).clamp(0.0, 1.0);
            (up * (1.0 - up) * 4.0, x * 0.35)
        }
        Motion::Sweep => {
            let front = ease * 1.1;
            (
                if x > front {
                    0.55 * sway(70.0, 0.0) + 0.2
                } else {
                    bump(x - front, 0.03)
                },
                x * 0.3,
            )
        }
        Motion::Heartbeat => {
            let at = x - t * 1.25;
            (
                bump(at + 0.05, 0.018)
                    + 0.55 * bump(at + 0.1, 0.02)
                    + bump(at + 0.35, 0.018)
                    + 0.55 * bump(at + 0.4, 0.02)
                    + 0.08,
                0.0,
            )
        }
        Motion::Lanes => {
            let one = |pace: f32, tall: f32| {
                let head = ease * pace;
                if x < head {
                    tall * (1.0 - (head - x) * 3.2).max(0.0)
                } else {
                    0.0
                }
            };
            let all = [one(1.06, 1.0), one(0.86, 0.7), one(0.68, 0.45)];
            let best = (0..3)
                .max_by(|a, b| all[*a].total_cmp(&all[*b]))
                .unwrap_or(0);
            (all[best], best as f32 * 0.33)
        }
        Motion::Twinkle => {
            let r = noise((x * 997.0) as u16, 11);
            let lit = bump((t - 0.1 - r * 0.7) * 6.0, 1.0);
            (lit * (0.35 + 0.65 * noise((x * 997.0) as u16, 29)), r)
        }
        Motion::Write => {
            let head = (ease * 34.0).floor() / 34.0;
            let word = noise((x * 34.0) as u16, 5) > 0.18;
            let caret = bump(x - head, 0.012);
            ((x < head && word) as u8 as f32 * 0.38 + caret, x * 0.2)
        }
        Motion::Parade => (0.35 + 0.5 * sway(26.0, 16.0), x - t),
        Motion::Fade => ((1.0 - ease) * (0.8 - 0.6 * (x - 0.5).abs()), 0.0),
        Motion::Turn => {
            let one = |shift: f32| bump(((x - t * 1.3 + shift).rem_euclid(1.0)) - 0.5, 0.09);
            (one(0.0) + 0.6 * one(0.5), x * 0.3)
        }
        Motion::Steps => {
            let n = 12.0;
            let step = (x * n).floor() / n;
            let there = ((ease * 1.15 - step) * 9.0).clamp(0.0, 1.0);
            (there * (0.12 + 0.88 * step), step * 0.35)
        }
    };
    ((h * alive).clamp(0.0, 1.0), c)
}

/// Bars that stand on the last row of `r`. They never cover a letter: only what is empty is painted.
fn paint(buf: &mut Buffer, t: &Theme, r: Rect, name: &str, at: f32) {
    let r = r.intersection(buf.area);
    if r.is_empty() || !(0.0..1.0).contains(&at) {
        return;
    }
    let (m, own) = (motion(name), hue(name));
    for x in (r.x..r.right()).step_by(2) {
        let f = (x - r.x) as f32 / r.width.max(1) as f32;
        let (h, c) = wave(m, f, at);
        let eighths = (h * r.height as f32 * 8.0).round() as u16;
        for row in 0..r.height {
            let here = eighths.saturating_sub(row * 8).min(8);
            if here == 0 {
                break;
            }
            let y = r.bottom() - 1 - row;
            let cell = &buf[(x, y)];
            if cell.symbol() != " " {
                continue;
            }
            // Where nothing was drawn the ground is the terminal's own.
            let ground = match cell.bg {
                Color::Reset => t.ground,
                c => c,
            };
            let color = match m {
                Motion::Part if f < 0.5 => t.gone,
                Motion::Part => t.pass,
                Motion::Land => mix(t.pass, t.hot, c),
                _ => super::dial::spectrum(own + c, t.light),
            };
            let up = (row as f32 + here as f32 / 8.0) / r.height as f32;
            let color = mix(ground, color, 0.45 + 0.55 * up);
            let sign = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"][here as usize - 1];
            put(buf, r, x, y, sign, Style::new().fg(color));
        }
    }
}

/// The one of the command that was run last, over the finished frame.
pub(crate) fn play(app: &App, buf: &mut Buffer, all: Rect) {
    let Some((name, since)) = &app.flash else {
        return;
    };
    // What has a bar of its own needs no second one.
    if app.reduced || app.dial.is_some() || app.theme.flat() {
        return;
    }
    let at = app.now.saturating_sub(*since).as_secs_f32() / PLAY.as_secs_f32();
    let r = if app.popup.is_some() {
        rect(all.x, app.hits.popup.y.saturating_sub(1), all.width, 1)
    } else if app.page.is_some() || app.desk.open {
        // Above the line with the keys, where pages end.
        rect(all.x, all.bottom().saturating_sub(4), all.width, 3)
    } else if let Some(band) = app.hits.band {
        match app.home.is_some() {
            true => rect(band.x + 3, band.y, band.width.saturating_sub(6), 1),
            false => rect(band.x, band.y.saturating_sub(2), band.width, 3),
        }
    } else {
        return;
    };
    paint(buf, &app.theme, r, name, at);
}

/// Below the list of commands, for the marked one.
pub(crate) fn preview(app: &App, buf: &mut Buffer, r: Rect, name: &str, age: f32) {
    let at = if app.reduced {
        0.4
    } else {
        (age % AGAIN) / PLAY.as_secs_f32()
    };
    if !app.theme.flat() {
        paint(buf, &app.theme, r, name, at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_motion_stays_in_its_rows_and_ends() {
        for (name, ..) in crate::popup::COMMANDS {
            let m = motion(name);
            let mut most = 0.0f32;
            for t in 0..=40 {
                for x in 0..=60 {
                    let (h, c) = wave(m, x as f32 / 60.0, t as f32 / 40.0);
                    assert!((0.0..=1.0).contains(&h) && c.is_finite(), "{name}");
                    most = most.max(h);
                }
            }
            assert!(most > 0.4, "{name} can hardly be seen: {most}");
            assert!(wave(m, 0.5, 1.0).0 < 0.02, "{name} does not end");
        }
    }
}
