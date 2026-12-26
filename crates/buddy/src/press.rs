//! Prints a plate at any size, and from then on only the cells that changed. What comes out is what `rw_themes::Press` prints.

use crate::quick::{STEP, blend, blend_step, quick};
use rw_themes::{H, Image, Mark, Plate, Rgb, Shape, W};
use std::{
    collections::HashMap,
    hash::{BuildHasherDefault, Hasher},
};

/// Where the plate lies in the image: the size of a cell and the place of its corner, in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct View {
    pub pitch: f32,
    pub x: f32,
    pub y: f32,
}

impl View {
    /// The cell under a pixel, with its fraction. It can lie outside the plate.
    pub fn cell(&self, x: f32, y: f32) -> (f32, f32) {
        ((x - self.x) / self.pitch, (y - self.y) / self.pitch)
    }
}

/// Pieces of the image, for sending only some of them.
pub struct Tiles {
    pub w: usize,
    pub h: usize,
    pub across: usize,
    down: usize,
    pub dirty: Vec<bool>,
}

impl Tiles {
    pub fn new(img: (usize, usize), tile: (usize, usize)) -> Self {
        let (across, down) = (img.0.div_ceil(tile.0), img.1.div_ceil(tile.1));
        Self {
            w: tile.0,
            h: tile.1,
            across,
            down,
            dirty: vec![true; across * down],
        }
    }

    pub fn touch(&mut self, r: Rect) {
        let mut dirty = std::mem::take(&mut self.dirty);
        self.each(r, |i| dirty[i] = true);
        self.dirty = dirty;
    }

    /// Every tile that has a part of this.
    pub fn each(&self, (x0, y0, x1, y1): Rect, mut f: impl FnMut(usize)) {
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        for j in y0 / self.h..=((y1 - 1) / self.h).min(self.down - 1) {
            for i in x0 / self.w..=((x1 - 1) / self.w).min(self.across - 1) {
                f(j * self.across + i);
            }
        }
    }

    /// Where a tile is in the image, and its size there.
    pub fn rect(&self, i: usize, img: &Image) -> (usize, usize, usize, usize) {
        let (x, y) = (i % self.across * self.w, i / self.across * self.h);
        (x, y, self.w.min(img.w - x), self.h.min(img.h - y))
    }
}

/// From and up to but without, in pixels.
pub type Rect = (usize, usize, usize, usize);

#[derive(Default)]
struct Mix(u64);

impl Hasher for Mix {
    fn write(&mut self, _: &[u8]) {}
    fn write_u64(&mut self, v: u64) {
        self.0 = v.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        self.0 ^= self.0 >> 29;
    }
    fn finish(&self) -> u64 {
        self.0
    }
}

struct Stamp {
    /// First column and row with anything on them, from the pixel that holds the centre.
    x: i32,
    y: i32,
    /// Pixels in a row and rows.
    w: usize,
    h: usize,
    /// Coverage of each byte, 0 to 256, and a step more, so that the last one can be read whole.
    a: Vec<u16>,
}

/// The dots at every size so far.
#[derive(Default)]
struct Stamps {
    all: Vec<Stamp>,
    by: HashMap<u64, u32, BuildHasherDefault<Mix>>,
    /// The ones used last, found without searching.
    near: Vec<(u64, u32)>,
}

impl Stamps {
    #[inline(always)]
    fn get(&mut self, shape: Shape, r: f32, fx: u64, fy: u64) -> &Stamp {
        const NEAR: usize = 8192;
        let r = fine(r) as u64;
        let key = (shape as u64) << 48 | r << 16 | fx << 8 | fy;
        if self.near.is_empty() {
            self.near.resize(NEAR, (u64::MAX, 0));
        }
        let slot = &mut self.near
            [(r as usize * 4 + shape as usize) ^ (fx * 1021 + fy * 71) as usize & (NEAR - 1)];
        if slot.0 != key {
            let next = self.all.len() as u32;
            let i = *self.by.entry(key).or_insert(next);
            if i == next {
                self.all.push(cut(shape, r as f32 / 256.0, fx, fy));
            }
            *slot = (key, i);
        }
        &self.all[slot.1 as usize]
    }

    fn tidy(&mut self) {
        if self.all.len() > 20_000 {
            *self = Self::default();
        }
    }
}

quick! {
    fn print(p: &mut Printer, plate: &Plate, img: &mut Image, view: View, tiles: &mut Tiles) {
        p.go::<WIDE>(plate, img, view, tiles);
    }
}

#[derive(Default)]
pub struct Printer {
    stamps: Stamps,
    view: View,
    size: (usize, usize),
    /// What each cell was printed from, and how many pixels its dots reach over its border.
    was: Vec<(u64, u16)>,
    now: Vec<(u64, u16)>,
    /// The cells to print, and how far around them.
    changed: Vec<(u16, u16)>,
    widest: usize,
    /// The marks of a cell, in the order of the plate: its first and last, and after each mark the next.
    first: Vec<u32>,
    last: Vec<u32>,
    next: Vec<u32>,
    /// `first` and `last` of the frame before.
    before: [Vec<u32>; 2],
    /// Dots were moved about, so their order may have changed as well as they themselves. Set it before printing.
    pub stirred: bool,
    near: Vec<u32>,
    /// The borders of the cells as far as they are inside the image, and where they would be.
    xs: Vec<usize>,
    ys: Vec<usize>,
    xs_real: Vec<i32>,
    ys_real: Vec<i32>,
    /// Where the middle of a column or a row is: the pixel, and the sixteenth of it.
    across: Vec<(i32, u64)>,
    down: Vec<(i32, u64)>,
}

const NONE: u32 = u32::MAX;

impl Printer {
    /// Everything has to be printed again.
    pub fn forget(&mut self) {
        self.size = (0, 0);
    }

    /// Brings `img` up to date and marks the tiles in which something changed. Pixels beside the plate are left alone.
    pub fn print(&mut self, plate: &Plate, img: &mut Image, view: View, tiles: &mut Tiles) {
        print(self, plate, img, view, tiles);
    }

    #[inline(always)]
    fn go<const WIDE: bool>(
        &mut self,
        plate: &Plate,
        img: &mut Image,
        view: View,
        tiles: &mut Tiles,
    ) {
        let p = view.pitch;
        let full = self.view != view || self.size != (img.w, img.h);
        if full {
            self.view = view;
            self.size = (img.w, img.h);
            let edge = |n: usize, at: f32| {
                (0..=n)
                    .map(|i| (at + i as f32 * p).round() as i32)
                    .collect()
            };
            (self.xs_real, self.ys_real) = (edge(W, view.x), edge(H, view.y));
            let inside = |v: &[i32], most: usize| {
                v.iter()
                    .map(|&v| v.clamp(0, most as i32) as usize)
                    .collect()
            };
            (self.xs, self.ys) = (inside(&self.xs_real, img.w), inside(&self.ys_real, img.h));
            let middle = |n: usize, at: f32| {
                let middle = |i: usize| at + (i as f32 + 0.5) * p;
                (0..n)
                    .map(|i| {
                        (
                            middle(i).floor() as i32,
                            ((middle(i) - middle(i).floor()) * 16.0).round() as u64,
                        )
                    })
                    .collect()
            };
            self.across = middle(W, view.x);
            self.down = middle(H, view.y);
        }
        self.stamps.tidy();
        // A dot that ends exactly on the border stays inside, but the borders are rounded to whole pixels.
        let inside = p / 2.0 - if p.fract() == 0.0 { 0.0 } else { 0.55 };
        self.now.clear();
        self.now.extend(
            plate
                .ground
                .iter()
                .map(|g| (u32::from_be_bytes([1, g[0], g[1], g[2]]) as u64, 0)),
        );
        for m in &plate.marks {
            let of = &mut self.now[m.cell as usize];
            let [r, g, b] = m.ink;
            let v =
                (m.r.to_bits() as u64) << 32 | u32::from_be_bytes([m.shape as u8, r, g, b]) as u64;
            of.0 = (of.0.rotate_left(23) ^ v).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            // As large as it will be cut.
            let r = fine(m.r * p) as f32 / 256.0 + if m.shape == Shape::Soft { 0.5 } else { 0.0 };
            if r > inside {
                of.1 = of.1.max((r - inside).ceil() as u16);
            }
        }
        self.chain(plate);
        self.widest = self.now.iter().map(|n| n.1).max().unwrap_or(0) as usize;
        self.changed.clear();
        if full {
            tiles.touch((self.xs[0], self.ys[0], self.xs[W], self.ys[H]));
        } else {
            for (i, (a, b)) in self.now.iter().zip(&self.was).enumerate() {
                let over = a.1.max(b.1);
                if a.0 != b.0 || self.stirred && self.swapped(i, over) {
                    self.changed.push((i as u16, over));
                }
            }
            for &(i, over) in &self.changed {
                tiles.touch(self.around(i as usize, over as usize));
            }
        }
        // One cell alone costs more than a cell of all of them.
        if full || self.changed.len() > W * H * 2 / 5 {
            self.everything::<WIDE>(plate, img);
        } else {
            self.pieces::<WIDE>(plate, img);
        }
        std::mem::swap(&mut self.now, &mut self.was);
    }

    #[inline(always)]
    fn chain(&mut self, plate: &Plate) {
        std::mem::swap(&mut self.first, &mut self.before[0]);
        std::mem::swap(&mut self.last, &mut self.before[1]);
        self.first.clear();
        self.first.resize(W * H, NONE);
        self.last.resize(W * H, NONE);
        self.next.clear();
        self.next.resize(plate.marks.len(), NONE);
        for (i, m) in plate.marks.iter().enumerate() {
            let cell = m.cell as usize;
            match self.first[cell] {
                NONE => self.first[cell] = i as u32,
                _ => self.next[self.last[cell] as usize] = i as u32,
            }
            self.last[cell] = i as u32;
        }
    }

    /// Whether a cell and one of its neighbours are printed in another order than last time. Of the pairs, each cell looks at half.
    #[inline(always)]
    fn swapped(&self, cell: usize, over: u16) -> bool {
        let (x, y) = (cell % W, cell / W);
        [(1, 0), (0, 1), (1, 1), (-1, 1)].iter().any(|&(dx, dy)| {
            let (u, v) = (x as i32 + dx, y + dy);
            if u < 0 || u >= W as i32 || v >= H {
                return false;
            }
            let other = v * W + u as usize;
            if over + self.now[other].1.max(self.was[other].1) == 0 {
                return false;
            }
            let order = |first: &[u32], last: &[u32]| {
                let (a, b) = ([first[cell], last[cell]], [first[other], last[other]]);
                [a[0] < b[0], a[0] < b[1], a[1] < b[0], a[1] < b[1]]
            };
            order(&self.first, &self.last) != order(&self.before[0], &self.before[1])
        })
    }

    /// The pixels of a cell and so many around it, as far as they are to be seen.
    fn around(&self, cell: usize, over: usize) -> Rect {
        let (x, y) = (cell % W, cell / W);
        let (xs, ys, over) = (&self.xs_real, &self.ys_real, over as i32);
        let near =
            |v: i32, all: &[usize]| v.clamp(all[0] as i32, all[all.len() - 1] as i32) as usize;
        (
            near(xs[x] - over, &self.xs),
            near(ys[y] - over, &self.ys),
            near(xs[x + 1] + over, &self.xs),
            near(ys[y + 1] + over, &self.ys),
        )
    }

    #[inline(always)]
    fn lay<const WIDE: bool>(&mut self, img: &mut Image, m: &Mark, clip: Rect) {
        let ((ix, fx), (iy, fy)) = (
            self.across[m.cell as usize % W],
            self.down[m.cell as usize / W],
        );
        let s = self.stamps.get(m.shape, m.r * self.view.pitch, fx, fy);
        lay::<WIDE>(s, img, (ix + s.x, iy + s.y), m.ink, clip);
    }

    #[inline(always)]
    fn everything<const WIDE: bool>(&mut self, plate: &Plate, img: &mut Image) {
        let whole = (self.xs[0], self.ys[0], self.xs[W], self.ys[H]);
        // The ground is filled just before the first dot that reaches it, so that it is still at hand.
        let ahead = (self.widest as f32 / self.view.pitch).ceil() as usize + 1;
        let mut filled = 0;
        for m in &plate.marks {
            while filled < H && filled < m.cell as usize / W + ahead {
                self.ground(plate, img, filled);
                filled += 1;
            }
            self.lay::<WIDE>(img, m, whole);
        }
        for y in filled..H {
            self.ground(plate, img, y);
        }
    }

    /// Fills a row of cells: the first line of pixels, and the others are copies of it.
    #[inline(always)]
    fn ground(&self, plate: &Plate, img: &mut Image, y: usize) {
        let line = (self.ys[y] * img.w + self.xs[0]) * 3..(self.ys[y] * img.w + self.xs[W]) * 3;
        if self.ys[y] == self.ys[y + 1] {
            return;
        }
        let cells = &plate.ground[y * W..][..W];
        let mut x = 0;
        while x < W {
            let (from, c) = (self.xs[x] - self.xs[0], cells[x]);
            while x < W && cells[x] == c {
                x += 1;
            }
            img.px[line.clone()].as_chunks_mut::<3>().0[from..self.xs[x] - self.xs[0]].fill(c);
        }
        for v in 1..self.ys[y + 1] - self.ys[y] {
            img.px.copy_within(line.clone(), line.start + v * img.w * 3);
        }
    }

    /// Each changed cell by itself, as far as its dots reach, with whatever else reaches there. One piece knows nothing of the others, so
    /// where two of them meet the same comes out twice.
    #[inline(always)]
    fn pieces<const WIDE: bool>(&mut self, plate: &Plate, img: &mut Image) {
        let mut near = std::mem::take(&mut self.near);
        for n in 0..self.changed.len() {
            let (cell, over) = (self.changed[n].0 as usize, self.changed[n].1 as usize);
            let clip = self.around(cell, over);
            if clip.0 >= clip.2 || clip.1 >= clip.3 {
                continue;
            }
            let (x, y) = (cell % W, cell / W);
            let far = ((over + self.widest) as f32 / self.view.pitch).ceil() as usize;
            near.clear();
            let ground = plate.ground[cell];
            let mut plain = true;
            for v in y.saturating_sub(far)..=(y + far).min(H - 1) {
                for c in v * W + x.saturating_sub(far)..=v * W + (x + far).min(W - 1) {
                    plain &= plate.ground[c] == ground;
                    if over + self.now[c].1 as usize > 0 || c == cell {
                        let mut i = self.first[c];
                        while i != NONE {
                            near.push(i);
                            i = self.next[i as usize];
                        }
                    }
                }
            }
            if plain {
                img.fill(clip.0, clip.1, clip.2, clip.3, ground);
            } else {
                for v in y.saturating_sub(far)..=(y + far).min(H - 1) {
                    for u in x.saturating_sub(far)..=(x + far).min(W - 1) {
                        let (x0, x1) = (self.xs[u].max(clip.0), self.xs[u + 1].min(clip.2));
                        let (y0, y1) = (self.ys[v].max(clip.1), self.ys[v + 1].min(clip.3));
                        img.fill(x0, y0, x1, y1, plate.ground[v * W + u]);
                    }
                }
            }
            // Mostly it is in order already.
            for i in 1..near.len() {
                let mut j = i;
                while j > 0 && near[j - 1] > near[j] {
                    near.swap(j - 1, j);
                    j -= 1;
                }
            }
            for &i in &near {
                self.lay::<WIDE>(img, &plate.marks[i as usize], clip);
            }
        }
        self.near = near;
    }
}

/// In parts of 256.
#[inline(always)]
fn fine(r: f32) -> u32 {
    (r * 256.0 + 0.5) as u32
}

/// The bytes of a line of pixels in this colour, in steps.
#[inline(always)]
pub fn inks([r, g, b]: Rgb) -> [[u16; STEP]; 3] {
    // Three times four, over and over.
    let four = [[r, g, b, r], [g, b, r, g], [b, r, g, b]].map(|f| f.map(u16::from));
    std::array::from_fn(|n| std::array::from_fn(|i| four[(n + i / 4) % 3][i % 4]))
}

/// Lays a dot down with its first pixel at `at`, but only inside `clip`.
#[inline(always)]
fn lay<const WIDE: bool>(
    s: &Stamp,
    img: &mut Image,
    at: (i32, i32),
    ink: Rgb,
    (x0, y0, x1, y1): Rect,
) {
    let (from, to) = (at.0.max(x0 as i32), (at.0 + s.w as i32).min(x1 as i32));
    let (top, end) = (at.1.max(y0 as i32), (at.1 + s.h as i32).min(y1 as i32));
    if from >= to || top >= end {
        return;
    }
    let line = img.w * 3;
    let (skip, n) = ((from - at.0) as usize * 3, (to - from) as usize * 3);
    let steps = n.div_ceil(STEP);
    let mut o = top as usize * line + from as usize * 3;
    let mut k = (top - at.1) as usize * s.w * 3 + skip;
    if o + ((end - top) as usize - 1) * line + steps * STEP <= img.px.len() {
        // A step is no whole number of pixels, but three of them are.
        let inks = inks(ink);
        // Beyond the end of a line everything stays as it is.
        let last = &ONLY[n - (steps - 1) * STEP];
        for _ in top..end {
            let px = img.px[o..o + steps * STEP].as_chunks_mut::<STEP>().0;
            let k0 = s.a[k..k + steps * STEP].as_chunks::<STEP>().0;
            let (px, px_last) = px.split_at_mut(steps - 1);
            for (i, (px, k)) in px.iter_mut().zip(k0).enumerate() {
                blend_step::<WIDE>(px, &inks[i % 3], k);
            }
            let k0 = std::array::from_fn(|i| k0[steps - 1][i] & last[i]);
            blend_step::<WIDE>(&mut px_last[0], &inks[(steps - 1) % 3], &k0);
            o += line;
            k += s.w * 3;
        }
        return;
    }
    for _ in top..end {
        for (i, (px, k)) in img.px[o..o + n].iter_mut().zip(&s.a[k..]).enumerate() {
            blend(px, ink[i % 3] as u16, *k);
        }
        o += line;
        k += s.w * 3;
    }
}

/// Lets so many through.
static ONLY: [[u16; STEP]; STEP + 1] = {
    let mut all = [[0; STEP]; STEP + 1];
    let mut n = 0;
    while n <= STEP {
        let mut i = 0;
        while i < n {
            all[n][i] = u16::MAX;
            i += 1;
        }
        n += 1;
    }
    all
};

/// The share of each pixel that a dot covers, as in `rw_themes`.
fn cut(shape: Shape, r: f32, fx: u64, fy: u64) -> Stamp {
    let (cx, cy) = (fx as f32 / 16.0, fy as f32 / 16.0);
    let reach = (r + 0.5).ceil() as i32 + 1;
    let span = |i: f32, c: f32, h: f32| ((c + h).min(i + 1.0) - (c - h).max(i)).max(0.0);
    let n = 2 * reach as usize + 1;
    let at = |i: usize| (i as i32 - reach) as f32;
    let mut all = Vec::with_capacity(n * n);
    let mut line = vec![0.0f32; n];
    for j in (0..n).map(at) {
        match shape {
            // `hypot`, without calling it.
            Shape::Soft => line.iter_mut().enumerate().for_each(|(i, c)| {
                let (x, y) = ((at(i) + 0.5 - cx) as f64, (j + 0.5 - cy) as f64);
                *c = (r + 0.5 - (x * x + y * y).sqrt() as f32).clamp(0.0, 1.0);
            }),
            Shape::Square => line
                .iter_mut()
                .enumerate()
                .for_each(|(i, c)| *c = span(at(i), cx, r) * span(j, cy, r)),
            Shape::Round => {
                line.fill(0.0);
                for k in 0..32 {
                    let v = j + (k as f32 + 0.5) / 32.0 - cy;
                    if v.abs() < r {
                        let h = (r * r - v * v).sqrt();
                        line.iter_mut()
                            .enumerate()
                            .for_each(|(i, c)| *c += span(at(i), cx, h));
                    }
                }
                line.iter_mut().for_each(|c| *c /= 32.0);
            }
        }
        all.extend(line.iter().map(|c| (c * 256.0).round() as u16));
    }
    let used = |f: &dyn Fn(usize, usize) -> u16| {
        let on = |i: &usize| (0..n).any(|j| f(*i, j) > 0);
        let first = (0..n).find(on).unwrap_or(0);
        first..(0..n).rev().find(on).map_or(first + 1, |i| i + 1)
    };
    let (xs, ys) = (used(&|x, y| all[y * n + x]), used(&|y, x| all[y * n + x]));
    let mut a = vec![];
    for y in ys.clone() {
        a.extend(all[y * n..][xs.clone()].iter().flat_map(|&k| [k; 3]));
    }
    a.extend([0; STEP]);
    Stamp {
        x: xs.start as i32 - reach,
        y: ys.start as i32 - reach,
        w: xs.len(),
        h: ys.len(),
        a,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rw_themes::{Area, Press};

    /// Changes laid on top of each other give what a fresh print gives, and what the themes' own press gives.
    #[test]
    fn printing_only_changes_is_the_same_picture() {
        let dot =
            |n: u64, k: u64| (n.wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(17) ^ (n * 31)) % k;
        for (pitch, at) in [(5.0, 0.0), (9.0, -100.0), (6.8, -3.0)] {
            let (w, h) = (640, 400);
            let view = View {
                pitch,
                x: at,
                y: at / 4.0,
            };
            let mut img = Image::new(w, h, [9; 3]);
            let mut p = Printer::default();
            let mut tiles = Tiles::new((w, h), (100, 100));
            for frame in 0..4u64 {
                let mut plate = Plate::default();
                plate.clear([4, 5, 6]);
                for layer in 0..2u64 {
                    for i in 0..(W * H) as u64 {
                        let v = i * 3 + layer + if dot(i, 9) == 0 { frame * 70_001 } else { 0 };
                        if dot(v, 3) > 0 {
                            let shape =
                                [Shape::Round, Shape::Soft, Shape::Square][dot(v + 5, 3) as usize];
                            let ink = [dot(v, 256) as u8, dot(v + 1, 256) as u8, 77];
                            plate.mark(
                                i as usize % W,
                                i as usize / W,
                                0.1 + dot(v + 2, 600) as f32 * 0.001,
                                ink,
                                shape,
                            );
                        }
                    }
                }
                p.print(&plate, &mut img, view, &mut tiles);
                let mut fresh = Image::new(w, h, [9; 3]);
                Printer::default().print(
                    &plate,
                    &mut fresh,
                    view,
                    &mut Tiles::new((w, h), (100, 100)),
                );
                assert!(img.px == fresh.px, "{pitch} {frame}");
                if at == 0.0 {
                    let mut theirs = Image::new(1000, 500, [9; 3]);
                    let area = Area {
                        x: 0,
                        y: 0,
                        w: 1000,
                        h: 500,
                    };
                    Press::default().print(&plate, &mut theirs, area);
                    for y in 0..h {
                        let (a, b) = (
                            &fresh.px[y * w * 3..][..w * 3],
                            &theirs.px[y * 3000..][..w * 3],
                        );
                        assert!(a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) < 2), "{y}");
                    }
                }
            }
        }
    }
}
