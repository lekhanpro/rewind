//! All companions in a row to choose from: one in the middle, large and doing its trick, the others small beside it.

use crate::{
    Act, Buddy, Depth, Pet, Rgb, kitty,
    pet::{H, W},
};
use ratatui::{buffer::Buffer, layout::Rect, style::Color};
use std::{collections::HashMap, time::Duration};

/// How often a trick is shown before the one in the middle takes a rest.
const TIMES: f64 = 6.0;

/// No companion is higher than this many rows. In a large window it would be a wall and no company.
const MOST: usize = 18;

/// How large one of its pixels is for the one in the middle: as large as it goes with its neighbours whole beside it.
fn big(w: usize, h: usize, cell: (u16, u16)) -> usize {
    let most = MOST * cell.1 as usize / H;
    (h / H).min(w * 10 / (W * 22)).min(most).max(1)
}

pub struct Parade {
    list: Vec<Buddy>,
    /// Who is in the middle, counted on without end, so that the row closes to a circle.
    to: i64,
    at: f64,
    /// Steps a second.
    speed: f64,
    /// Since when it is there.
    t: f64,
    still: bool,
    changed: bool,
    shown: Option<(u32, Rect, (u16, u16))>,
}

struct Seen<'a> {
    who: &'a Buddy,
    /// Steps from the middle, 0 is there.
    off: f64,
}

impl Parade {
    pub fn new(first: Pet, reduced_motion: bool, light: bool) -> Self {
        let make = |who| {
            let mut b = Buddy::new(who, true, 1);
            b.on_light(light);
            b
        };
        let to = Pet::ALL.iter().position(|p| *p == first).unwrap_or(0) as i64;
        let mut p = Self {
            list: Pet::ALL.into_iter().map(make).collect(),
            to,
            at: to as f64,
            speed: 0.0,
            t: 0.0,
            still: reduced_motion,
            changed: true,
            shown: None,
        };
        p.begin(light);
        p
    }

    fn index(&self) -> usize {
        self.to.rem_euclid(self.list.len() as i64) as usize
    }

    pub fn who(&self) -> Pet {
        Pet::ALL[self.index()]
    }

    fn begin(&mut self, light: bool) {
        let (i, still) = (self.index(), self.still);
        let mut b = Buddy::new(Pet::ALL[i], still, 1);
        b.on_light(light);
        b.set(Act::Trick);
        self.list[i] = b;
        (self.t, self.changed) = (0.0, true);
    }

    /// To the next one on the right, or on the left with -1.
    pub fn go(&mut self, by: i64, light: bool) {
        // Whoever leaves the middle stands still again.
        let i = self.index();
        self.list[i] = Buddy::new(Pet::ALL[i], true, 1);
        self.list[i].on_light(light);
        self.to += by;
        if self.still {
            (self.at, self.speed) = (self.to as f64, 0.0);
        }
        self.begin(light);
    }

    /// How many rows it fills in an area of this size, so that nothing around it stands far away.
    pub fn rows(area: (u16, u16), cell: Option<(u16, u16)>) -> u16 {
        let Some(cell) = cell else {
            return area.1.min((H / 2) as u16);
        };
        let (w, h) = (
            area.0 as usize * cell.0 as usize,
            area.1 as usize * cell.1 as usize,
        );
        // One more for the ground they stand on.
        let high = (H + 1) * big(w, h, cell);
        area.1.min(high.div_ceil((cell.1 as usize).max(1)) as u16)
    }

    /// True when it looks different now.
    pub fn tick(&mut self, dt: Duration) -> bool {
        let dt = dt.as_secs_f64();
        let far = self.at - self.to as f64;
        if far != 0.0 {
            // A spring that never swings past: it sets off softly, also from the middle of the way, and comes to rest.
            const PULL: f64 = 13.0;
            let (rest, push) = ((-PULL * dt).exp(), (self.speed + PULL * far) * dt);
            self.at = self.to as f64 + (far + push) * rest;
            self.speed = (self.speed - PULL * push) * rest;
            if (self.to as f64 - self.at).abs() < 0.004 && self.speed.abs() < 0.1 {
                (self.at, self.speed) = (self.to as f64, 0.0);
            }
            self.changed = true;
        }
        let before = self.t;
        self.t += dt;
        let i = self.index();
        let old = self.list[i].dots().1;
        self.list[i].tick(Duration::from_secs_f64(dt));
        let enough = TIMES * crate::kind::TRICK;
        if before < enough && self.t >= enough {
            self.list[i].set(Act::Idle);
        }
        self.changed |= self.list[i].dots().1 != old;
        self.changed
    }

    /// None: nothing moves any more.
    pub fn next_frame(&self) -> Option<Duration> {
        if self.at != self.to as f64 {
            return Some(Duration::from_millis(25));
        }
        self.list[self.index()].next_frame()
    }

    /// Those to be seen, the farthest first.
    fn seen(&self, most: f64) -> Vec<Seen<'_>> {
        let n = self.list.len() as f64;
        let mut all: Vec<Seen> = self
            .list
            .iter()
            .enumerate()
            .map(|(i, who)| {
                let off = (i as f64 - self.at + n / 2.0).rem_euclid(n) - n / 2.0;
                Seen { who, off }
            })
            .filter(|s| s.off.abs() < most)
            .collect();
        all.sort_by(|a, b| b.off.abs().total_cmp(&a.off.abs()));
        all
    }

    /// The bytes that show it in `area`, empty when nothing changed.
    pub fn image(&mut self, area: Rect, cell: (u16, u16), ground: Rgb) -> Vec<u8> {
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
        let mut colours: Vec<[u8; 3]> = vec![ground];
        let mut known: HashMap<[u8; 3], u8> = HashMap::new();
        let mut px = vec![0u8; w * h];
        let big = big(w, h, cell) as f64;
        let mix = |a: f64, b: f64, k: f64| a + (b - a) * k;
        for s in self.seen(2.6) {
            let d = s.off.abs();
            let (near, far) = (d.min(1.0), (d - 1.0).clamp(0.0, 1.0));
            let size = mix(mix(big, big * 0.5, near), big * 0.32, far);
            let clear = mix(mix(1.0, 0.42, near), 0.16, far) * (2.6 - d).clamp(0.0, 1.0);
            let side = W as f64 * big;
            let x = w as f64 / 2.0
                + s.off.signum() * mix(mix(0.0, side * 0.80, near), side * 1.28, far)
                - W as f64 * size / 2.0;
            let floor = h as f64 - big;
            let y = floor - H as f64 * size;
            let (columns, dots) = s.who.dots();
            let index: Vec<u8> = dots
                .iter()
                .map(|c| {
                    let Some(c) = c else { return 0 };
                    let c: [u8; 3] = std::array::from_fn(|i| {
                        mix(f64::from(ground[i]), f64::from(c[i]), clear) as u8
                    });
                    *known.entry(c).or_insert_with(|| {
                        if colours.len() > 255 {
                            return 0;
                        }
                        colours.push(c);
                        (colours.len() - 1) as u8
                    })
                })
                .collect();
            let (x0, x1) = (x.round() as i64, (x + W as f64 * size).round() as i64);
            let (y0, y1) = (y.round() as i64, floor.round() as i64);
            for py in y0.max(0)..y1.min(h as i64) {
                let row = (((py - y0) as f64 / size) as usize).min(H - 1);
                for qx in x0.max(0)..x1.min(w as i64) {
                    let col = (((qx - x0) as f64 / size) as usize).min(columns - 1);
                    let c = index[row * columns + col];
                    if c != 0 {
                        px[py as usize * w + qx as usize] = c;
                    }
                }
            }
        }
        let png = kitty::png(w as u32, h as u32, &colours, true, |y, row| {
            let from = y as usize * w;
            row.copy_from_slice(&px[from..from + w]);
        });
        let id = kitty::new_id();
        let at = kitty::Spot::new(area, cell, 0, 0).front();
        out.send(id, kitty::Data::Png(&png), w as u32, h as u32, at);
        // The new one first, so that it never blinks.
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

    /// The same in characters, two pixels in each.
    pub fn render(&self, area: Rect, buf: &mut Buffer, ground: Rgb, depth: Depth) {
        let area = area.intersection(buf.area);
        let high = (H / 2) as i64;
        let top = i64::from(area.bottom()) - high;
        for s in self.seen(1.9) {
            let clear = 1.0 - 0.7 * s.off.abs().min(1.0);
            let middle = i64::from(area.x) + i64::from(area.width) / 2;
            let left = middle - W as i64 / 2 + (s.off * (W + 4) as f64).round() as i64;
            let (columns, dots) = s.who.dots();
            let ink = |c: [u8; 3]| -> Color {
                crate::paint(
                    std::array::from_fn(|i| {
                        let (g, c) = (f64::from(ground[i]), f64::from(c[i]));
                        (g + (c - g) * clear) as u8
                    }),
                    depth,
                )
            };
            for row in 0..high {
                for col in 0..W as i64 {
                    let (x, y) = (left + col, top + row);
                    if x < i64::from(area.x)
                        || x >= i64::from(area.right())
                        || y < i64::from(area.y)
                    {
                        continue;
                    }
                    let of = |k: i64| dots[(row * 2 + k) as usize * columns + col as usize];
                    let cell = &mut buf[(x as u16, y as u16)];
                    match (of(0), of(1)) {
                        (None, None) => {}
                        (Some(a), None) => drop(cell.set_symbol("▀").set_fg(ink(a))),
                        (None, Some(b)) => drop(cell.set_symbol("▄").set_fg(ink(b))),
                        (Some(a), Some(b)) => {
                            cell.set_symbol("▀").set_fg(ink(a)).set_bg(ink(b));
                        }
                    }
                }
            }
        }
    }
}
