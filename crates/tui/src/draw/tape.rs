//! The tape: the whole tree on a few rows. Along it is depth, down it are tracks. A bar's height is how much its
//! step changed; solid bars are edits, dotted ones were made by shell commands. The playhead stands after the step
//! it shows, which is where the next prompt attaches.

use super::{clock, pixels, put, rect, talk};
use crate::{
    anim::out_cubic,
    app::{App, At, BORN, Cell, PULSE, ms},
    clean::{fit, width},
    theme::mix,
};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Style},
};
use rw_core::*;
use std::{collections::HashMap, time::Duration};

pub const EIGHTHS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
const DOTS: [&str; 5] = [" ", "⣀", "⣤", "⣶", "⣿"];
/// Columns per step. The level after the last one fits everything on screen.
pub const ZOOMS: [f32; 6] = [8.0, 6.0, 4.0, 3.0, 2.0, 1.0];
const COUNTER: u16 = 16;

fn most_rows(height: u16) -> u16 {
    match height {
        0..20 => 3,
        20..26 => 4,
        26..34 => 6,
        _ => 8,
    }
}

fn lane_height(lanes: usize, most: u16) -> u16 {
    (1..=3)
        .rev()
        .find(|h| lanes as u16 * h <= most)
        .unwrap_or(1)
}

/// Rows for the whole tape: a ruler and the tracks.
pub fn rows(app: &mut App, height: u16) -> u16 {
    let most = most_rows(height);
    let lanes = app.lanes.count.min(most as usize);
    let want = (lanes as u16 * lane_height(lanes, most)).max(3) as f32;
    if app.tape.rows.to == 0.0 {
        app.tape.rows = crate::anim::Ease::at(want);
    } else if app.tape.rows.to != want {
        let dur = app.moving(ms(240));
        app.tape.rows.go(want, app.now, dur);
    }
    1 + app.tape.rows.get(app.now).round() as u16
}

/// 0 to 1, on a log scale: a one line fix must show and a rewrite must not drown everything else.
fn level(lines: u32) -> f32 {
    if lines == 0 {
        0.0
    } else {
        ((lines as f32).ln_1p() / 600f32.ln())
            .powf(1.5)
            .clamp(0.02, 1.0)
    }
}

#[derive(Clone, Copy)]
struct Bar {
    level: f32,
    shell: bool,
    gone: bool,
}

/// The step's files spread over `cols` columns: a small skyline.
fn skyline(changes: &[Change], cols: usize) -> Vec<Bar> {
    if changes.is_empty() {
        return vec![
            Bar {
                level: 0.0,
                shell: false,
                gone: false
            };
            cols
        ];
    }
    let n = changes.len();
    (0..cols)
        .map(|i| {
            let (a, b) = (
                i * n / cols,
                ((i + 1) * n).div_ceil(cols).max(i * n / cols + 1),
            );
            let part = &changes[a..b.min(n)];
            let lines = part
                .iter()
                .map(|c| c.added.saturating_add(c.removed))
                .max()
                .unwrap_or(0)
                .max(1);
            Bar {
                level: level(lines),
                shell: part.iter().all(|c| c.by_shell),
                gone: part.iter().all(|c| c.kind == ChangeKind::Deleted),
            }
        })
        .collect()
}

/// One column of a bar standing on row `bottom`, `h` rows at most.
fn column(buf: &mut Buffer, area: Rect, x: i32, bottom: i32, h: u16, bar: Bar, color: Color) {
    if x < area.x as i32 || x >= area.right() as i32 {
        return;
    }
    if bar.level <= 0.0 {
        return;
    }
    // From the rail, which runs halfway up the row, to just short of the track above.
    let top = h as f32 * 8.0 - 1.0;
    let mut eighths = (4.0 + bar.level * (top - 4.0)).round() as i32;
    for r in 0..h as i32 {
        let y = bottom - r;
        if y < area.y as i32 || y >= area.bottom() as i32 {
            break;
        }
        let part = eighths.clamp(0, 8) as usize;
        let s = if bar.shell {
            DOTS[part.div_ceil(2)]
        } else {
            EIGHTHS[part]
        };
        if part > 0 {
            put(buf, area, x as u16, y as u16, s, color);
        }
        eighths -= 8;
    }
}

pub fn draw(app: &mut App, buf: &mut Buffer, area: Rect) {
    app.hits.tape = area;
    if app.tree.steps.is_empty() || area.height < 2 {
        return;
    }
    let t = app.theme;
    let wide = area.width >= 96;
    let track = if wide {
        rect(area.x + COUNTER, area.y, area.width - COUNTER, area.height)
    } else {
        area
    };
    if wide {
        side_counter(app, buf, area);
    }
    let bed = mix(t.ground, t.raised, 0.65);
    let tracks = rect(track.x, track.y + 1, track.width, track.height - 1);
    buf.set_style(tracks.intersection(buf.area), Style::new().bg(bed));

    frame_view(app, track.width);
    let now = app.now;
    let (zoom, scroll) = (app.tape.zoom.get(now), app.tape.scroll.get(now));
    let x_of = |d: f32| track.x as f32 + 1.0 + (d - scroll) * zoom;
    let most = tracks.height as usize;
    let h = lane_height(app.lanes.count.min(most), tracks.height);
    let here = app.index(app.at).unwrap_or(0);
    let my_lane = app.lanes.lane.get(here).copied().unwrap_or(0);
    let first_lane = (my_lane + 1).saturating_sub(most / h as usize) as f32;
    let row_of = |lane: f32| {
        tracks.y as i32 + ((lane - first_lane) * h as f32).round() as i32 + h as i32 - 1
    };

    let steps = app.tree.steps.len();
    let total = app.lanes.lane.len();
    let cell_of = |app: &App, i: usize| -> Cell {
        match app.item(i) {
            At::Step(s) => app.cells[s as usize],
            At::Live(r) => app.live_cells.get(&r).copied().unwrap_or(app.cells[0]),
        }
    };
    let cells: Vec<Cell> = (0..total).map(|i| cell_of(app, i)).collect();

    // Bends first, bars over them.
    let mut joints: HashMap<(i32, i32), (u8, f32)> = HashMap::new();
    if zoom >= 1.6 {
        for i in 0..total {
            let Some(p) = parent_of(app, i).filter(|&p| p < total) else {
                continue;
            };
            let (from, to) = (
                row_of(cells[p].lane.get(now)),
                row_of(cells[i].lane.get(now)),
            );
            if to <= from {
                continue;
            }
            let x = x_of(app.lanes.depth[i] as f32).round() as i32 - 1;
            let lit = cells[i].lit.get(now);
            for y in from..=to {
                // Which arms the piece has: left, down, right, up.
                let bits = if y == from {
                    0b1110
                } else if y == to {
                    0b0011
                } else {
                    0b0101
                };
                let j = joints.entry((x, y)).or_insert((0, 0.0));
                *j = (j.0 | bits, j.1.max(lit));
            }
        }
    }

    let pulse_of = |c: &Cell| {
        c.pulse
            .map_or(0.0, |p| 1.0 - app.since(Some(p), PULSE))
            .max(0.0)
    };
    let mut order: Vec<usize> = (0..total).collect();
    order.sort_by(|&a, &b| cells[a].lit.to.total_cmp(&cells[b].lit.to));
    let mut tallest: HashMap<(i32, i32), f32> = HashMap::new();
    let mut hits = vec![];
    for i in order {
        let c = &cells[i];
        let born = out_cubic(app.since(c.born, BORN));
        // A new step slides in from the right and stands up as it arrives.
        let slide = (1.0 - born) * 7.0;
        let d = app.lanes.depth[i] as f32;
        let (x0, x1) = (
            (x_of(d) + slide).round() as i32,
            (x_of(d + 1.0) + slide).round() as i32,
        );
        if x1 < track.x as i32 || x0 >= track.right() as i32 {
            continue;
        }
        let lane = c.lane.get(now);
        let bottom = row_of(lane);
        if bottom < tracks.y as i32 || bottom - h as i32 >= tracks.bottom() as i32 {
            continue;
        }
        let lit = c.lit.get(now);
        let chosen = i == here;
        let shade = |c: Color| mix(bed, c, 0.14 + 0.86 * lit);
        let base = shade(mix(t.rule, t.faint, 0.8));
        for x in x0..x1.max(x0 + 1) {
            if x >= tracks.x as i32
                && bottom < tracks.bottom() as i32
                && !tallest.contains_key(&(x, bottom))
            {
                let (rail, color) = if chosen {
                    ("━", t.hot)
                } else {
                    ("─", base)
                };
                put(buf, tracks, x as u16, bottom as u16, rail, color);
            }
        }
        let gutter = (x1 - x0 >= 2) as i32;
        let cols = (x1 - x0 - gutter).max(1) as usize;
        let kind = match app.item(i) {
            At::Step(s) => Some(&app.tree.steps[s as usize]),
            At::Live(_) => None,
        };
        let bars: Vec<Bar> = match (kind, app.item(i)) {
            (Some(s), _) => skyline(&s.changes, cols),
            (None, At::Live(r)) => {
                let heights = app
                    .runs
                    .get(&r)
                    .map(|r| talk::level_bars(app, r, cols))
                    .unwrap_or_default();
                heights
                    .iter()
                    .map(|&b| Bar {
                        level: b as f32 / 8.0,
                        shell: false,
                        gone: false,
                    })
                    .collect()
            }
            _ => vec![],
        };
        let flash = pulse_of(c);
        for (k, mut bar) in bars.into_iter().enumerate() {
            let x = x0 + k as i32;
            if tallest
                .get(&(x, bottom))
                .is_some_and(|&l| l > bar.level && !chosen)
            {
                continue;
            }
            tallest.insert((x, bottom), bar.level);
            bar.level *= born;
            let color = if chosen || (kind.is_none() && lit > 0.9) {
                t.hot
            } else if bar.gone {
                shade(t.gone)
            } else {
                shade(if bar.shell { t.sand } else { t.bone })
            };
            column(buf, tracks, x, bottom, h, bar, mix(color, t.pass, flash));
        }
        // A prompt is a cut in the tape.
        if kind.is_some_and(|s| s.kind != StepKind::Model) && zoom >= 2.0 {
            let color = if chosen { t.hot } else { shade(t.dim) };
            for r in 0..h as i32 {
                if x0 >= tracks.x as i32 && bottom - r >= tracks.y as i32 {
                    put(buf, tracks, x0 as u16, (bottom - r) as u16, "▏", color);
                }
            }
        }
        if let At::Step(s) = app.item(i)
            && let Some(passed) = app
                .runs
                .get(&app.tree.steps[s as usize].run)
                .filter(|r| r.last == s)
                .and_then(|r| r.passed())
            && (app.lanes.count > 1 || !passed)
            && x1 >= tracks.x as i32
        {
            let (mark, color) = if passed {
                ("✓", t.pass)
            } else {
                ("✕", t.gone)
            };
            let color = if passed {
                mix(color, t.bone, flash)
            } else {
                shade(color)
            };
            put(buf, tracks, x1 as u16 + 1, bottom as u16, mark, color);
        }
        let top = (bottom - h as i32 + 1).max(tracks.y as i32) as u16;
        let left = x0.max(track.x as i32) as u16;
        let right = x1.clamp(left as i32 + 1, track.right() as i32) as u16;
        hits.push((rect(left, top, right - left, h), app.item(i)));
    }
    app.hits.steps = hits;
    for ((x, y), (bits, lit)) in joints {
        if x >= tracks.x as i32 && y < tracks.bottom() as i32 && y >= tracks.y as i32 {
            let s = match bits {
                0b1110 => "┬",
                0b0011 => "╰",
                0b0101 => "│",
                0b0111 => "├",
                _ => "┼",
            };
            put(
                buf,
                tracks,
                x as u16,
                y as u16,
                s,
                mix(bed, t.soft, 0.25 + 0.6 * lit),
            );
        }
    }

    ruler(app, buf, track, zoom, &x_of, steps);
    playhead(
        app,
        buf,
        track,
        x_of(app.head.get(now)) - 1.0,
        x_of(app.tail.get(now)) - 1.0,
    );
}

fn parent_of(app: &App, i: usize) -> Option<usize> {
    match app.item(i) {
        At::Step(s) => app.tree.steps[s as usize].parent.map(|p| p as usize),
        At::Live(r) => app.runs.get(&r).map(|r| r.last as usize),
    }
}

/// Choose zoom and scroll so the playhead stays in view, and ease toward them.
fn frame_view(app: &mut App, w: u16) {
    let room = w as f32 - 4.0;
    let length = app.lanes.length as f32 + 1.0;
    let fit = (room / length).min(ZOOMS[0]);
    let level = app.tape.manual.unwrap_or_else(|| {
        // Never bigger than 6 by itself, never too small to tell steps apart.
        (1..ZOOMS.len() - 1)
            .find(|&i| ZOOMS[i] <= fit)
            .unwrap_or(ZOOMS.len() - 2)
    });
    app.hits.zoom = level;
    let zoom = ZOOMS.get(level).copied().unwrap_or(fit.min(1.0));
    let view = room / zoom;
    let depth = app
        .index(app.at)
        .and_then(|i| app.lanes.depth.get(i))
        .copied()
        .unwrap_or(0) as f32;
    let now = app.now;
    let old = app.tape.scroll.to;
    let (low, high) = (depth + 2.0 - view * 0.8, depth - view * 0.2);
    let scroll = old
        .clamp(low.min(high), high.max(low))
        .clamp(0.0, (length - view).max(0.0));
    if !app.tape.settled {
        app.tape.zoom = crate::anim::Ease::at(zoom);
        app.tape.scroll = crate::anim::Ease::at(scroll);
        app.tape.settled = true;
    } else {
        let dur = if app.reduced { Duration::ZERO } else { ms(260) };
        let moved = app.tape.zoom.go(zoom, now, dur);
        if app.tape.scroll.go(scroll, now, dur) || moved {
            app.moving(ms(260));
        }
    }
}

fn ruler(
    app: &App,
    buf: &mut Buffer,
    track: Rect,
    zoom: f32,
    x_of: &impl Fn(f32) -> f32,
    steps: usize,
) {
    let t = &app.theme;
    let gap = [1usize, 2, 5, 10, 20, 50, 100]
        .into_iter()
        .find(|&n| n as f32 * zoom >= 4.0)
        .unwrap_or(200);
    for d in (0..).step_by(gap) {
        let x = x_of(d as f32).round() as i32;
        if x >= track.right() as i32 {
            break;
        }
        if x >= track.x as i32 {
            put(
                buf,
                track,
                x as u16,
                track.y,
                "╷",
                mix(t.rule, t.ground, 0.15),
            );
        }
    }
    // Numbers belong to the top track, at round distances.
    let every = [1usize, 2, 5, 10, 20, 50, 100, 200]
        .into_iter()
        .find(|&n| n as f32 * zoom >= 12.0)
        .unwrap_or(500);
    for i in
        (0..steps).filter(|&i| app.lanes.lane[i] == 0 && app.lanes.depth[i].is_multiple_of(every))
    {
        let x = x_of(app.lanes.depth[i] as f32).round() as i32;
        let label = i.to_string();
        if x >= track.x as i32 && x + (label.len() as i32) < track.right() as i32 {
            put(
                buf,
                track,
                x as u16,
                track.y,
                &label,
                mix(t.faint, t.ground, 0.15),
            );
        }
    }
    if let Some((s, ..)) = &app.applied
        && let Some(&d) = app.lanes.depth.get(*s as usize)
    {
        let x = x_of(d as f32 + 0.4).round() as i32;
        if x >= track.x as i32 {
            put(buf, track, x as u16, track.y, "▼", t.pass);
        }
    }
}

fn playhead(app: &App, buf: &mut Buffer, track: Rect, x: f32, tail: f32) {
    let t = &app.theme;
    let (lo, hi) = (track.x as f32, track.right() as f32 - 1.0);
    let (x, tail) = (x.clamp(lo, hi), tail.clamp(lo, hi));
    let speed = (tail - x).abs();
    for cx in track.x..track.right() {
        let d = cx as f32 - x;
        let mut glow = (-(d / 3.2).powi(2)).exp() * 0.26;
        // Moving fast smears the tape on the side it came from.
        let along = if speed > 0.5 { d / (tail - x) } else { -1.0 };
        let smear = if (0.0..=1.0).contains(&along) {
            (1.0 - along).powi(2) * (speed / 10.0).min(1.0)
        } else {
            0.0
        };
        glow = glow.max(smear * 0.42);
        if glow < 0.01 {
            continue;
        }
        for y in track.y..track.bottom() {
            let c = &mut buf[(cx, y)];
            let on_ruler = if y == track.y { 0.45 } else { 1.0 };
            c.bg = mix(c.bg, t.hot, glow * on_ruler);
            if smear > 0.05 {
                c.fg = mix(c.fg, t.hot, smear * 0.8);
            }
        }
    }
    let px = x.round() as u16;
    for y in track.y + 1..track.bottom() {
        put(buf, track, px, y, "│", t.hot);
    }

    let id = app.anchor();
    let title = match app.at {
        At::Live(_) => "now".to_string(),
        At::Step(_) if id == ROOT => "start".to_string(),
        At::Step(_) => app
            .tree
            .get(id)
            .map(|s| s.title.clone())
            .unwrap_or_default(),
    };
    let number = if matches!(app.at, At::Live(_)) {
        String::new()
    } else {
        format!(" {id}")
    };
    let room = (track.width as usize)
        .saturating_sub(number.len() + 4)
        .min(44);
    let title = fit(&title, room);
    let need = (1 + number.len() + 2 + width(&title) + 1) as u16;
    // The flag flies to the right, or to the left near the end of the tape.
    let from = if px + need <= track.right() {
        px
    } else {
        px.saturating_sub(need - 3).max(track.x)
    };
    // Take whole numbers off the ruler, not half of one.
    let digit = |buf: &Buffer, x: u16| {
        buf[(x, track.y)]
            .symbol()
            .starts_with(|c: char| c.is_ascii_digit())
    };
    let (mut a, mut b) = (
        from.saturating_sub(1).max(track.x),
        (from + need).min(track.right()),
    );
    while a > track.x && digit(buf, a) && digit(buf, a - 1) {
        a -= 1;
    }
    while b < track.right() && digit(buf, b) && digit(buf, b - 1) {
        b += 1;
    }
    for cx in a..b {
        buf[(cx, track.y)].set_symbol(" ");
    }
    let mut at = from;
    if from == px {
        at = put(buf, track, at, track.y, "▼", t.hot);
        at = put(buf, track, at, track.y, &number, super::bold(t.hot));
        put(buf, track, at + 1, track.y, &title, t.soft);
    } else {
        at = put(buf, track, at, track.y, &title, t.soft);
        put(
            buf,
            track,
            at + 1,
            track.y,
            number.trim_start(),
            super::bold(t.hot),
        );
        put(buf, track, px, track.y, "▼", t.hot);
    }
}

fn side_counter(app: &App, buf: &mut Buffer, area: Rect) {
    let t = &app.theme;
    let y = area.y + 1;
    let digits = rect(area.x, y, COUNTER - 2, 3);
    pixels::counter(
        buf,
        digits,
        app.count.get(app.now),
        mix(t.rule, t.ground, 0.2),
        t.bone,
    );
    let first = app
        .tree
        .steps
        .iter()
        .map(|s| s.at)
        .find(|&a| a > 0)
        .unwrap_or(0);
    let time = app
        .tree
        .get(app.anchor())
        .map_or(0, |s| s.at.saturating_sub(first) / 1000);
    let of = format!("of {}  {}", app.tree.steps.len() - 1, clock(time));
    put(
        buf,
        rect(area.x, area.y, COUNTER - 2, area.height),
        area.x,
        y + 4,
        &of,
        t.faint,
    );
    put(buf, area, area.x, area.y, "step", t.faint);
}
