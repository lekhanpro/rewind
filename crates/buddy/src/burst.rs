//! A band of small square pixels. From one point rings of light run outwards through them, white at first, then lilac and violet, until the
//! dark ground is left; and then the next one.

use crate::{Depth, Rgb, kitty, paint};
use ratatui::{buffer::Buffer, layout::Rect, style::Color};
use std::time::Duration;

/// Light goes on in steps, as pixels do.
const STEP: f64 = 0.045;
/// Seconds from one ring to the next, and how bright each is, over and over.
const RINGS: [(f64, f64); 7] = [
    (0.95, 1.0),
    (0.80, 0.72),
    (0.34, 0.66),
    (1.10, 0.52),
    (0.36, 0.86),
    (0.36, 0.60),
    (1.25, 0.46),
];
/// How long the light needs from edge to edge.
const ACROSS: f64 = 0.85;
/// So many shades of brightness, in each of so many parts of the width.
const SHADES: usize = 25;
const PARTS: usize = 10;

const LEFT: [f64; 3] = [30.0, 20.0, 54.0];
const RIGHT: [f64; 3] = [50.0, 30.0, 88.0];
const VIOLET: [f64; 3] = [104.0, 66.0, 214.0];
const LILAC: [f64; 3] = [164.0, 150.0, 190.0];
const WHITE: [f64; 3] = [250.0, 246.0, 255.0];

fn mix(a: [f64; 3], b: [f64; 3], k: f64) -> [f64; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * k.clamp(0.0, 1.0))
}

fn noise(x: i64, y: i64) -> f64 {
    let mut h = (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (y as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    h = (h ^ (h >> 29)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    ((h ^ (h >> 32)) & 0xffff) as f64 / 65535.0
}

#[derive(Default)]
pub struct Burst {
    t: f64,
    /// How far it is there, and where that goes.
    on: f64,
    to: f64,
    still: bool,
    changed: bool,
    shown: Option<(u32, Rect, (u16, u16))>,
}

impl Burst {
    pub fn new(reduced_motion: bool) -> Self {
        Self {
            still: reduced_motion,
            ..Default::default()
        }
    }

    /// Comes, and begins with its brightest ring, or goes.
    pub fn turn(&mut self, on: bool) {
        if on && self.to == 0.0 {
            self.t = 0.0;
        }
        self.to = on as u8 as f64;
        if self.still {
            self.on = self.to;
        }
        self.changed = true;
    }

    /// 0 to 1, for whatever stands on it.
    pub fn there(&self) -> f32 {
        self.on as f32
    }

    pub fn tick(&mut self, dt: Duration) {
        let dt = dt.as_secs_f64();
        let before = (self.t / STEP) as u64;
        self.t += dt;
        if self.on != self.to {
            let by = dt / if self.to > 0.5 { 0.16 } else { 0.28 };
            self.on = match self.to > self.on {
                true => (self.on + by).min(self.to),
                false => (self.on - by).max(self.to),
            };
            self.changed = true;
        }
        self.changed |= self.on > 0.0 && !self.still && (self.t / STEP) as u64 != before;
    }

    pub fn next_frame(&self) -> Option<Duration> {
        let moves = self.on != self.to || (self.on > 0.0 && !self.still);
        moves.then(|| Duration::from_millis(45))
    }

    /// How bright the pixel is that lies `dx` and `dy` pixels from where the light comes from, with `wide` pixels in a row.
    fn light(&self, dx: f64, dy: f64, wide: f64) -> f64 {
        if self.still {
            // One ring that stays where it is.
            let d = dx.hypot(dy) / wide;
            return 0.62 * (-d * 5.0).exp();
        }
        let now = (self.t / STEP).floor() * STEP - 0.12;
        let speed = wide / ACROSS;
        let d = dx.hypot(dy);
        let round: f64 = RINGS.iter().map(|r| r.0).sum();
        let mut best = 0.0f64;
        let turn = (now / round).floor();
        // Those of this round, and of the last one that are still on their way.
        for r in [turn - 1.0, turn] {
            if r < 0.0 {
                continue;
            }
            let mut at = r * round;
            for (gap, strong) in RINGS {
                let age = now - at;
                at += gap;
                if !(0.0..2.4).contains(&age) {
                    continue;
                }
                // The light is there at once around the middle, and then runs.
                let since = age + 0.05 - d / speed;
                if since < 0.0 {
                    continue;
                }
                let far = (-1.5 * d / wide).exp();
                best = best.max(strong * far * (-since * 3.4).exp());
            }
        }
        best
    }

    /// The colours, one row of them for each part of the width: the ground itself, then brighter and brighter.
    fn colour(part: usize, near: f64, shade: usize) -> [f64; 3] {
        let base = mix(LEFT, RIGHT, part as f64 / (PARTS - 1) as f64);
        let b = shade as f64 / (SHADES - 1) as f64;
        let tint = mix(LILAC, VIOLET, near);
        // Not much light is violet everywhere; a lot of it has no colour of its own.
        let c = mix(base, tint, (b * 1.9).min(1.0));
        mix(c, WHITE, ((b - 0.5) / 0.42).clamp(0.0, 1.0))
    }

    fn shade(&self, x: i64, y: i64, from: (f64, f64), wide: f64) -> usize {
        let b = self.light(x as f64 - from.0, y as f64 - from.1, wide);
        let b = b * (0.84 + 0.32 * noise(x, y));
        ((b * (SHADES - 1) as f64).round() as usize).min(SHADES - 1)
    }

    fn part(x: usize, wide: usize) -> usize {
        (x * PARTS / wide.max(1)).min(PARTS - 1)
    }

    /// How violet the light is there: close to where it comes from.
    fn near(part: usize, from: f64, wide: f64) -> f64 {
        let at = (part as f64 + 0.5) / PARTS as f64;
        1.0 - ((at - from / wide).abs() * 1.5).min(1.0)
    }

    /// The bytes that show it in `area`, behind the letters and in front of their ground. The light comes from the column `from`, counted
    /// from the left of the area, at half its height. `ground` is what is there without it. Empty when nothing changed.
    pub fn image(&mut self, area: Rect, cell: (u16, u16), from: f64, ground: Rgb) -> Vec<u8> {
        if self.on == 0.0 {
            return self.clear();
        }
        let mut out = kitty::Out::new();
        let same = self.shown.is_some_and(|s| (s.1, s.2) == (area, cell));
        if same && !self.changed || area.is_empty() {
            return out.done();
        }
        self.changed = false;
        let (w, h) = (
            area.width as usize * cell.0 as usize,
            area.height as usize * cell.1 as usize,
        );
        // Two rows of pixels to a line of text, each with a dark line around it.
        let size = (cell.1 as usize / 2).max(4);
        let gap = (size / 7).max(1);
        let (cols, rows) = (w.div_ceil(size), h.div_ceil(size));
        let wide = cols as f64;
        let from = (from * cell.0 as f64 / size as f64, rows as f64 / 2.0);
        let ground = ground.map(f64::from);
        let mut colours: Vec<[u8; 3]> = vec![[0; 3]];
        for part in 0..PARTS {
            let near = Self::near(part, from.0, wide);
            for shade in 0..SHADES {
                let c = mix(ground, Self::colour(part, near, shade), self.on);
                colours.push(c.map(|v| v.round() as u8));
            }
        }
        let grid: Vec<u8> = (0..rows * cols)
            .map(|i| {
                let (x, y) = (i % cols, i / cols);
                (1 + Self::part(x, cols) * SHADES + self.shade(x as i64, y as i64, from, wide))
                    as u8
            })
            .collect();
        let png = kitty::png(w as u32, h as u32, &colours, false, |y, row| {
            let y = y as usize;
            let line = &grid[y / size * cols..][..cols];
            let between = y % size < gap;
            for (x, out) in row.iter_mut().enumerate() {
                let c = line[x / size];
                *out = match between || x % size < gap {
                    true => c - (c - 1) % SHADES as u8,
                    false => c,
                };
            }
        });
        let id = kitty::new_id();
        out.send(
            id,
            kitty::Data::Png(&png),
            w as u32,
            h as u32,
            kitty::Spot::new(area, cell, 0, 0).front(),
        );
        if let Some((old, ..)) = self.shown.replace((id, area, cell)) {
            out.delete(old);
        }
        out.done()
    }

    /// Takes it off the screen.
    pub fn clear(&mut self) -> Vec<u8> {
        let mut out = kitty::Out::new();
        if let Some((id, area, _)) = self.shown.take() {
            out.delete(id);
            out.blank(area);
        }
        self.changed = true;
        out.done()
    }

    /// The same as the ground of the cells: two pixels in each empty one, and one below every letter.
    pub fn render(&self, area: Rect, buf: &mut Buffer, from: f64, ground: Rgb, depth: Depth) {
        let area = area.intersection(buf.area);
        if self.on == 0.0 || area.is_empty() || depth == Depth::None {
            return;
        }
        let (cols, rows) = (area.width as usize, area.height as usize * 2);
        let wide = cols as f64;
        let ground = ground.map(f64::from);
        let from = (from, rows as f64 / 2.0);
        let colour = |x: usize, y: usize| -> Color {
            let part = Self::part(x, cols);
            let shade = self.shade(x as i64, y as i64, from, wide);
            let c = Self::colour(part, Self::near(part, from.0, wide), shade);
            // Every other one a little darker, as there is no room for lines between them.
            let c = mix(c, [0.0; 3], ((x + y) % 2) as f64 * 0.10);
            paint(mix(ground, c, self.on).map(|v| v.round() as u8), depth)
        };
        for y in 0..area.height as usize {
            let line = |x: usize| (area.x + x as u16, area.y + y as u16);
            let letters: Vec<bool> = (0..cols).map(|x| buf[line(x)].symbol() != " ").collect();
            // A space between two words is one still.
            let inside = |x: usize| x > 0 && x + 1 < cols && letters[x - 1] && letters[x + 1];
            for x in 0..cols {
                let cell = &mut buf[(area.x + x as u16, area.y + y as u16)];
                let (up, low) = (colour(x, 2 * y), colour(x, 2 * y + 1));
                if !letters[x] && !inside(x) {
                    cell.set_symbol("▀").set_fg(up);
                    cell.set_bg(low);
                } else {
                    cell.set_bg(low);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_light_runs_outwards_and_dies_down() {
        let mut b = Burst::new(false);
        b.turn(true);
        let mut far = vec![];
        for _ in 0..60 {
            b.tick(Duration::from_millis(16));
            far.push((b.light(0.0, 0.0, 100.0), b.light(-60.0, 0.0, 100.0)));
        }
        let first = |f: fn(&(f64, f64)) -> f64| far.iter().position(|v| f(v) > 0.05).unwrap();
        assert!(
            first(|v| v.0) < first(|v| v.1),
            "it is there first where it comes from"
        );
        assert!(far.iter().any(|v| v.0 > 0.8), "it begins white");
        assert!(far.last().unwrap().0 < 0.2, "and does not stay");
        b.turn(false);
        (0..40).for_each(|_| b.tick(Duration::from_millis(16)));
        assert_eq!((b.there(), b.next_frame()), (0.0, None));
    }

    #[test]
    fn it_fits_every_area() {
        let mut b = Burst::new(false);
        b.turn(true);
        b.tick(Duration::from_millis(300));
        for (w, h) in [(1, 1), (30, 3), (200, 12)] {
            let area = Rect::new(0, 0, w, h);
            assert!(!b.image(area, (9, 20), w as f64, [20; 3]).is_empty());
            assert!(
                b.image(area, (9, 20), w as f64, [20; 3]).is_empty(),
                "nothing changed"
            );
            b.render(area, &mut Buffer::empty(area), 0.0, [20; 3], Depth::True);
        }
        assert!(!b.clear().is_empty());
    }
}
