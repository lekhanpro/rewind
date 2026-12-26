//! One frame of the home screen: the picture, the name in its lettering, and the glass. In pixels, or with a "pixel" for each half of a
//! character.

use crate::{
    gallery::look_of,
    glass::{Blower, Moment},
    press::{Printer, Tiles, View},
    quick::{Sum, blend, quick, recolour},
    touch::{Touch, mix},
};
use ratatui::layout::Rect;
use rw_themes::{H, Image, Look, Plate, Press, Rgb, Shape, Theme, W};
use std::{
    f32::consts::{PI, TAU},
    ops::Range,
};

/// The page of the design.
const PAGE: (f32, f32) = (1536.0, 864.0);
/// The lettering is cut out of the pages with this much room around it, and how far down its middle and its baseline are.
const NAME: (usize, usize) = (500, 92);
const BASE: f32 = 75.0;

/// Where everything stands, in one of the two layouts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Places {
    /// The prompt, in character cells.
    pub prompt: Rect,
    /// The picture, in pixels.
    pub view: View,
    /// The middle of the name from the top and its size, 1 as in the original pages.
    pub name: (f32, f32),
}

/// `prompt` is the height of the prompt in rows, `cell` the size of a character in pixels.
pub fn places((cols, rows): (u16, u16), cell: (u16, u16), prompt: u16, gallery: bool) -> Places {
    let (cw, ch) = (cell.0.max(1) as f32, cell.1.max(1) as f32);
    let (w, h) = (cols as f32 * cw, rows as f32 * ch);
    let scale = (w / PAGE.0).min(h / PAGE.1);
    // As much room on the left as on the right.
    let middle = |wide: u16| wide - (cols - wide) % 2;
    if !gallery {
        let wide = (cols as f32 * 820.0 / PAGE.0).round().clamp(62.0, 116.0) as u16;
        let wide = middle(wide.min(cols.saturating_sub(4)));
        let y = (rows as f32 * 462.0 / PAGE.1).round() as u16;
        let y = y.min(rows.saturating_sub(prompt + 1));
        let room = y as f32 * ch;
        // In a small window the name takes more of it than in the design, so that it can be read.
        let size = scale.max((0.5 * room / 156.0).min(0.6 * w / 459.0).min(0.042 * ch));
        let name = (room - 122.0 * size).max(56.0 * size);
        // Whole pixels for a dot: the picture is a little larger and loses a little more at its edges.
        let pitch = (w / W as f32).max(h / H as f32);
        let pitch = if pitch > 3.0 {
            (pitch - 0.01).ceil()
        } else {
            pitch
        };
        let view = View {
            pitch,
            x: ((w - pitch * W as f32) / 2.0).round(),
            y: ((h - pitch * H as f32) / 2.0).round(),
        };
        return Places {
            prompt: Rect::new((cols - wide) / 2, y, wide, prompt),
            view,
            name: (name, 1.7 * size),
        };
    }
    let y = rows.saturating_sub(prompt + 2);
    let zone = ((rows as f32 * 128.0 / PAGE.1).round() as u16)
        .max(3)
        .min(y / 3);
    let high = y.saturating_sub(zone + 1).max(1) as f32 * ch;
    let mut pitch = (w * 1160.0 / PAGE.0 / W as f32).min(high / H as f32);
    if pitch.floor() >= pitch * 0.92 {
        pitch = pitch.floor();
    }
    let (pw, ph) = (pitch * W as f32, pitch * H as f32);
    let top = zone as f32 * ch;
    let view = View {
        pitch,
        x: ((w - pw) / 2.0).round(),
        y: (top + (high - ph) / 2.0).round(),
    };
    let wide = middle(
        ((pw / cw).round() as u16)
            .max(62)
            .min(cols.saturating_sub(4)),
    );
    // From the top of the d to the picture it takes 89 of the original's pixels.
    let size = (scale * 1.02)
        .max(0.05 * ch)
        .min((view.y - 8.0) / 92.0)
        .max(0.1);
    Places {
        prompt: Rect::new((cols - wide) / 2, y, wide, prompt),
        view,
        name: (view.y - (128.0 - 68.0) * size / 1.02, size),
    }
}

impl Places {
    /// On the way from one layout to the other.
    pub fn between(self, to: Places, k: f32) -> Places {
        if k <= 0.0 {
            return self;
        } else if k >= 1.0 {
            return to;
        }
        let go = |a: f32, b: f32| a + (b - a) * k;
        let whole = |a: u16, b: u16| go(a as f32, b as f32).round() as u16;
        let (a, b) = (self.prompt, to.prompt);
        let (left, right) = (whole(a.x, b.x), whole(a.right(), b.right()));
        Places {
            prompt: Rect::new(
                left,
                whole(a.y, b.y),
                right - left,
                whole(a.height, b.height),
            ),
            view: View {
                pitch: go(self.view.pitch, to.view.pitch),
                x: go(self.view.x, to.view.x),
                y: go(self.view.y, to.view.y),
            },
            name: (go(self.name.0, to.name.0), go(self.name.1, to.name.1)),
        }
    }
}

/// Everything that decides a frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Shot {
    pub id: &'static str,
    pub dark: bool,
    /// The time in the picture, since the theme appeared, and of the world, for what the mouse did.
    pub t: f64,
    pub age: f64,
    pub now: f64,
    pub term: (u16, u16),
    /// In pixels, or in parts of a character.
    pub cell: (u16, u16),
    pub places: Places,
    /// The glass, in character cells: the prompt with whatever hangs on it.
    pub glass: Rect,
    pub gallery: f32,
    /// Real pixels: dots are printed and the glass is glass.
    pub pixels: bool,
    /// The pointer in cells, and how much its light counts.
    pub light: (f32, f32, f32),
    /// Everything on its way to this colour, the prompt to the second one.
    pub fade: Option<(Rgb, Rgb, f32)>,
}

/// The name with soft edges, ready to lie on anything.
struct Name {
    key: (&'static str, bool),
    logo: rw_themes::Logo,
    done: bool,
    /// Colour times cover, and cover, 0 to 1. Both `framed`.
    ink: Vec<[f32; 4]>,
    edge: Vec<f32>,
    /// For each pixel, whether anything is in it, the next, or below them.
    busy: Vec<bool>,
}

/// The same at its size on the screen.
struct Sign {
    key: (f32, f32, (usize, usize)),
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    /// For each byte of a pixel the cover of the edge and of the ink, 0 to 255, and the ink.
    edge: Vec<u8>,
    a: Vec<u8>,
    ink: Vec<u8>,
    /// Blocks with something on them: the row, and from and up to but without which column.
    runs: Vec<(usize, usize, usize)>,
}

pub struct Scene {
    theme: Option<(&'static str, Box<dyn Theme>)>,
    plate: Plate,
    pub touch: Touch,
    seen: Vec<Rgb>,
    /// `seen` is right for the last frame everywhere, not only where it was needed.
    whole: bool,
    printer: Printer,
    press: Press,
    art: Image,
    /// Only the tiles with something over the picture, and all of them in characters.
    pub out: Image,
    pub tiles: Tiles,
    /// The tiles that are in `out`, and a number for what they last showed, 0 for unknown.
    laid: Vec<bool>,
    sums: Vec<u64>,
    page: Rgb,
    view: View,
    name: Option<Name>,
    sign: Option<Sign>,
    blower: Blower,
    /// The name in braille, for a page without graphics: which cell, its dots and their colour.
    pub braille: Vec<(usize, u8, Rgb)>,
    /// What lay over the picture last time, in pixels.
    over: Vec<crate::press::Rect>,
    faded: bool,
    stirred: bool,
}

impl Default for Scene {
    fn default() -> Self {
        Self {
            theme: None,
            plate: Plate::default(),
            touch: Touch::default(),
            seen: vec![[0; 3]; W * H],
            whole: false,
            printer: Printer::default(),
            press: Press::default(),
            art: Image::new(0, 0, [0; 3]),
            out: Image::new(0, 0, [0; 3]),
            tiles: Tiles::new((1, 1), (1, 1)),
            laid: vec![],
            sums: vec![],
            page: [0; 3],
            view: View::default(),
            name: None,
            sign: None,
            blower: Blower::default(),
            braille: vec![],
            over: vec![],
            faded: false,
            stirred: false,
        }
    }
}

/// Columns and rows of a piece that is sent on its own.
pub const TILE: (u16, u16) = (20, 9);

impl Scene {
    /// A click on a place in cells.
    pub fn poke(&mut self, id: &str, dark: bool, x: f32, y: f32, now: f64) {
        if !std::mem::replace(&mut self.whole, true) {
            see(&self.plate, &mut self.seen, 0, H);
        }
        self.touch.poke(id, dark, x, y, now, &self.seen);
    }

    /// The image with the newest pixels of a tile.
    pub fn piece(&self, tile: usize) -> &Image {
        if self.laid[tile] {
            &self.out
        } else {
            &self.art
        }
    }

    pub fn draw(&mut self, s: &Shot) {
        if self.theme.as_ref().is_none_or(|t| t.0 != s.id) {
            self.touch.clear();
            self.theme = rw_themes::by_id(s.id).map(|t| (s.id, t));
        }
        let Some((_, theme)) = &mut self.theme else {
            return;
        };
        let look = look_of(s.id, s.dark);
        theme.draw(s.dark, s.t.rem_euclid(theme.length()), &mut self.plate);
        self.whole = !s.pixels || self.touch.alive();
        if self.whole {
            see(&self.plate, &mut self.seen, 0, H);
        }
        if self.touch.alive() {
            self.touch
                .apply(s.id, s.dark, s.now, &mut self.plate, &self.seen);
            if !s.pixels {
                see(&self.plate, &mut self.seen, 0, H);
            }
        }
        let (w, h) = (
            s.term.0 as usize * s.cell.0 as usize,
            s.term.1 as usize * s.cell.1 as usize,
        );
        let tile = (
            TILE.0 as usize * s.cell.0 as usize,
            TILE.1 as usize * s.cell.1 as usize,
        );
        let resized = (self.art.w, self.art.h) != (w, h) || (self.tiles.w, self.tiles.h) != tile;
        if resized || self.page != look.page || self.view != s.places.view {
            if resized {
                self.out = Image::new(w, h, look.page);
                self.art = Image::new(w, h, look.page);
                self.tiles = Tiles::new((w, h), tile);
                self.laid = vec![false; self.tiles.dirty.len()];
                self.sums = vec![0; self.tiles.dirty.len()];
                self.over.clear();
            } else {
                self.art.fill(0, 0, w, h, look.page);
            }
            (self.page, self.view) = (look.page, s.places.view);
            self.printer.forget();
            self.tiles.dirty.fill(true);
        }
        if s.pixels {
            // Also once more after it, when all is back in its place.
            let stirred = std::mem::replace(&mut self.stirred, self.touch.alive());
            self.printer.stirred = stirred || self.stirred;
            self.printer
                .print(&self.plate, &mut self.art, s.places.view, &mut self.tiles);
        } else {
            shrink(&self.seen, &mut self.art, s.places.view);
            self.tiles.dirty.fill(true);
        }
        let name = self.lettering(s, &look);
        self.compose(s, &look, name);
    }

    /// Prepares the name. Returns the place it takes.
    fn lettering(&mut self, s: &Shot, look: &Look) -> Option<crate::press::Rect> {
        let key = (s.id, s.dark);
        let theme = &self.theme.as_ref()?.1;
        if self.name.as_ref().is_none_or(|n| n.key != key || !n.done) {
            let logo = theme.logo(s.dark, s.age);
            // The last strokes are written after a second, or two and a half with some hands.
            let done = s.age >= 3.0;
            match &mut self.name {
                Some(n) if n.key == key && n.logo.0 == logo.0 => n.done = done,
                _ => {
                    self.name = Some(Name::new(key, logo, look.page, &mut self.press, done));
                    self.sign = None;
                }
            }
        }
        // On the plain page there are only two colours, and braille has four times the dots of half blocks.
        let braille = !s.pixels && s.gallery >= 1.0;
        let k = if braille { 2 } else { 1 };
        let img = (self.art.w * k, self.art.h * k);
        let at = (s.places.name.0 * k as f32, s.places.name.1 * k as f32, img);
        if self.sign.as_ref().is_none_or(|k| k.key != at) {
            self.sign = Some(sign(self.name.as_ref()?, at, !s.pixels && !braille));
        }
        let sign = self.sign.as_ref()?;
        self.braille.clear();
        if braille {
            sign.dots(&mut self.braille);
            return None;
        }
        Some((sign.x, sign.y, sign.x + sign.w, sign.y + sign.h))
    }

    fn compose(&mut self, s: &Shot, look: &Look, name: Option<crate::press::Rect>) {
        let (cw, ch) = (s.cell.0 as usize, s.cell.1 as usize);
        let p = s.glass;
        let size = (p.width as usize * cw, p.height as usize * ch);
        let at = (p.x as usize * cw, p.y as usize * ch);
        let scale = ch as f32 / 19.2;
        let m = Blower::margin(scale);
        let mut over: Vec<_> = name.into_iter().collect();
        let glass = s.pixels && size.0 > 0 && size.1 > 0;
        if glass {
            let right = (at.0 + size.0 + m).min(self.art.w);
            over.push((
                at.0.saturating_sub(m),
                at.1.saturating_sub(m),
                right,
                (at.1 + size.1 + m).min(self.art.h),
            ));
        }
        let fade = s.fade.filter(|f| f.2 > 0.0);
        let all = fade.is_some() || !s.pixels;
        if all || self.faded {
            self.tiles.dirty.fill(true);
        }
        self.faded = fade.is_some();
        // Where only something over the picture may have changed, what comes out is compared with what was there.
        let art: Vec<bool> = self.tiles.dirty.clone();
        for r in self.over.iter().chain(&over) {
            self.tiles.touch(*r);
        }
        self.over = over;
        self.laid.fill(all);
        for r in &self.over {
            self.tiles.each(*r, |i| self.laid[i] = true);
        }
        // The picture under it.
        for (i, _) in self.laid.iter().enumerate().filter(|d| *d.1) {
            let (x, y, w, h) = self.tiles.rect(i, &self.art);
            for y in y..y + h {
                let row = (y * self.art.w + x) * 3..(y * self.art.w + x + w) * 3;
                self.out.px[row.clone()].copy_from_slice(&self.art.px[row]);
            }
        }
        if let Some(n) = self.sign.as_ref().filter(|_| name.is_some()) {
            if !self.whole && s.gallery <= 0.5 {
                let v = |y: usize| {
                    (s.places.view.cell(0.0, y as f32).1.floor() as i32).clamp(0, H as i32) as usize
                };
                see(
                    &self.plate,
                    &mut self.seen,
                    v(n.y).saturating_sub(2),
                    (v(n.y + n.h) + 3).min(H),
                );
            }
            n.lay(&mut self.out, &self.seen, s, look.page);
        }
        if let Some((to, _, k)) = fade {
            let table: [[u8; 256]; 3] =
                std::array::from_fn(|c| std::array::from_fn(|v| mix([v as u8; 3], to, k)[c]));
            recolour(&mut self.out.px, &table);
        }
        if glass {
            let now = Moment {
                t: (s.now % 3600.0) as f32,
                dark: s.dark,
                field: look.field,
                light: (s.light.0 * cw as f32, s.light.1 * ch as f32, s.light.2),
                plain: fade.map_or(([0; 3], 0.0), |f| (f.1, f.2)),
            };
            self.blower
                .draw(s.id, &self.art, &mut self.out, at, size, scale, &now);
        }
        for i in 0..self.laid.len() {
            if art[i] || !self.laid[i] {
                self.sums[i] = 0;
                continue;
            }
            let (x, y, w, h) = self.tiles.rect(i, &self.out);
            let mut sum = Sum::new();
            for y in y..y + h {
                sum.add(&self.out.px[(y * self.out.w + x) * 3..][..w * 3]);
            }
            let was = std::mem::replace(&mut self.sums[i], sum.done());
            self.tiles.dirty[i] = was != self.sums[i];
        }
    }
}

quick! {
    /// How each cell looks from far away, in the rows from `y0` up to but without `y1`.
    fn see(plate: &Plate, seen: &mut [Rgb], y0: usize, y1: usize) {
        let cells = y0 * W..y1 * W;
        seen[cells.clone()].copy_from_slice(&plate.ground[cells.clone()]);
        for m in &plate.marks {
            if !cells.contains(&(m.cell as usize)) {
                continue;
            }
            let cover = match m.shape {
                Shape::Square => (2.0 * m.r).powi(2),
                // Reaching over the borders of its cell, it still leaves the corners open.
                _ => PI * m.r * m.r * if m.r > 0.5 { 0.92 } else { 1.0 },
            };
            let c = &mut seen[m.cell as usize];
            *c = mix(*c, m.ink, cover.min(1.0));
        }
    }
}

/// The picture where one of its cells is about a pixel: every pixel takes the mean of what lies under it.
fn shrink(seen: &[Rgb], img: &mut Image, view: View) {
    let parts = |n: usize, at: f32, cells: usize| -> Vec<Vec<(usize, f32)>> {
        (0..n)
            .map(|i| {
                let (a, b) = (
                    (i as f32 - at) / view.pitch,
                    (i as f32 + 1.0 - at) / view.pitch,
                );
                // What only just touches a pixel does not count: it would grey the edge of the picture.
                if (a + b) / 2.0 < 0.0 || (a + b) / 2.0 > cells as f32 {
                    return vec![];
                }
                (a.max(0.0) as usize..(b.ceil() as usize).min(cells))
                    .map(|c| (c, (b.min(c as f32 + 1.0) - a.max(c as f32)).max(0.0)))
                    .collect()
            })
            .collect()
    };
    let (xs, ys) = (parts(img.w, view.x, W), parts(img.h, view.y, H));
    for (y, rows) in ys.iter().enumerate() {
        for (x, cols) in xs.iter().enumerate() {
            let (mut sum, mut all) = ([0.0f32; 3], 0.0);
            for &(v, a) in rows {
                for &(u, b) in cols {
                    let c = seen[v * W + u];
                    (0..3).for_each(|i| sum[i] += c[i] as f32 * a * b);
                    all += a * b;
                }
            }
            if all > 0.0 {
                img.px[(y * img.w + x) * 3..][..3]
                    .copy_from_slice(&sum.map(|v| (v / all).round() as u8));
            }
        }
    }
}

impl Name {
    /// `grab` of the design: from fine dots on the page colour to solid letters that can lie on anything.
    fn new(
        key: (&'static str, bool),
        logo: rw_themes::Logo,
        page: Rgb,
        press: &mut Press,
        done: bool,
    ) -> Self {
        let (w, h) = NAME;
        let mut img = Image::new(w, h, page);
        press.letter(&logo, &mut img, w as f32 / 2.0, BASE, rw_themes::PITCH);
        let px = img.px.as_chunks::<3>().0;
        let off: Vec<f32> = px
            .iter()
            .map(|p| (0..3).map(|c| p[c].abs_diff(page[c])).max().unwrap_or(0) as f32)
            .collect();
        let most = off.iter().fold(60.0, |a: f32, &b| a.max(b));
        let mut ink: Vec<[f32; 4]> = px
            .iter()
            .zip(&off)
            .map(|(p, &d)| {
                let a = (d / most * 1.5 - 0.06).clamp(0.0, 1.0);
                if a <= 0.02 {
                    return [0.0; 4];
                }
                let c = |i: usize| {
                    (page[i] as f32 + (p[i] as f32 - page[i] as f32) / a).clamp(0.0, 255.0) * a
                };
                [c(0), c(1), c(2), a]
            })
            .collect();
        let used = |v: &[[f32; 4]]| {
            let on = |i: &usize| v[*i][3] > 0.0;
            let rows = (0..w * h).filter(on).map(|i| i / w);
            let cols = (0..w * h).filter(on).map(|i| i % w);
            let (x0, x1) = (cols.clone().min().unwrap_or(0), cols.max().unwrap_or(0));
            let (y0, y1) = (rows.clone().min().unwrap_or(0), rows.max().unwrap_or(0));
            (
                x0.saturating_sub(5)..(x1 + 6).min(w),
                y0.saturating_sub(5)..(y1 + 6).min(h),
            )
        };
        let (xs, ys) = used(&ink);
        if !key.1 {
            // Dark letters on light art are drawn a little fatter.
            let thin = ink.clone();
            for y in ys.clone() {
                for x in xs.clone() {
                    let o = &mut ink[y * w + x];
                    for (u, v) in [(0.9, 0.0), (-0.9, 0.0), (0.0, 0.9), (0.0, -0.9)] {
                        let n = soft(&thin, x as f32 - u, y as f32 - v);
                        (0..4).for_each(|i| o[i] = n[i] + o[i] * (1.0 - n[3]));
                    }
                }
            }
        }
        let radii = if key.1 { [2.6, 5.0] } else { [3.0, 6.5] };
        let around: Vec<(f32, f32)> = radii
            .iter()
            .flat_map(|r| (0..24).map(move |i| (i as f32 / 24.0 * TAU, r / 2.2)))
            .map(|(a, r)| (a.cos() * r, a.sin() * r))
            .collect();
        let cover: Vec<f32> = ink.iter().map(|p| p[3]).collect();
        let edge = edges(&cover, &around, xs, ys);
        // A pixel of nothing all around, so that places on the border lie between four as well.
        let (ink, edge) = (framed(&ink), framed(&edge));
        let w = w + 2;
        // Whether anything is in a pixel, the next, or below them.
        let on = |at: usize| {
            ink.get(at).is_some_and(|p| p[3] > 0.0) || edge.get(at).is_some_and(|&e| e > 0.0)
        };
        let busy = (0..ink.len())
            .map(|i| on(i) || on(i + 1) || on(i + w) || on(i + w + 1))
            .collect();
        Name {
            key,
            logo,
            done,
            ink,
            edge,
            busy,
        }
    }

    /// Where a place of the lettering is, if anything is there.
    #[inline(always)]
    fn at(&self, x: f32, y: f32) -> Option<Between> {
        let (ix, iy) = (x.floor(), y.floor());
        if ix < -1.0 || iy < -1.0 || ix >= NAME.0 as f32 || iy >= NAME.1 as f32 {
            return None;
        }
        let line = NAME.0 + 2;
        let at = (iy + 1.0) as usize * line + (ix + 1.0) as usize;
        self.busy[at].then_some(Between {
            at,
            line,
            fx: x - ix,
            fy: y - iy,
        })
    }
}

quick! {
    /// The soft edge around the letters: how much of them is near each pixel.
    fn edges(cover: &[f32], around: &[(f32, f32)], xs: Range<usize>, ys: Range<usize>) -> Vec<f32> {
        let (w, h) = NAME;
        let mut edge = vec![0.0; w * h];
        // As far as `around` goes, there has to be something.
        let far = around.iter().map(|a| a.0.abs().max(a.1.abs())).fold(0.0, f32::max).ceil() as usize + 1;
        for y in ys {
            let rows = y.saturating_sub(far)..(y + far + 1).min(h);
            let filled: Vec<bool> = (0..w).map(|x| rows.clone().any(|v| cover[v * w + x] > 0.0)).collect();
            for x in xs.clone() {
                if !filled[x.saturating_sub(far)..(x + far + 1).min(w)].contains(&true) {
                    continue;
                }
                let mut open = 1.0;
                for (u, v) in around {
                    let (sx, sy) = (x as f32 - u, y as f32 - v);
                    let (ix, iy) = (sx.floor(), sy.floor());
                    let inside = ix >= 0.0 && iy >= 0.0 && ix < (w - 1) as f32 && iy < (h - 1) as f32;
                    let near = if inside {
                        Between { at: iy as usize * w + ix as usize, line: w, fx: sx - ix, fy: sy - iy }.mix(cover)
                    } else {
                        soft(cover, sx, sy)
                    };
                    open *= 1.0 - near;
                    if open < 0.01 {
                        break;
                    }
                }
                edge[y * w + x] = 1.0 - open * open;
            }
        }
        edge
    }
}

/// The lettering with an empty pixel all around.
fn framed<T: Copy + Default>(px: &[T]) -> Vec<T> {
    let none = T::default();
    let mut out = vec![none; NAME.0 + 2];
    for row in px.chunks(NAME.0) {
        out.push(none);
        out.extend(row);
        out.push(none);
    }
    out.resize(out.len() + NAME.0 + 2, none);
    out
}

/// A place between four pixels of the lettering: the first of them, how many are in a line, and how far it is to the others.
struct Between {
    at: usize,
    line: usize,
    fx: f32,
    fy: f32,
}

impl Between {
    #[inline(always)]
    fn mix<T: Copy + Soft>(&self, px: &[T]) -> T {
        let &Between { at, line, fx, fy } = self;
        let row = |at: usize| px[at].times(1.0 - fx).plus(px[at + 1].times(fx));
        row(at).times(1.0 - fy).plus(row(at + line).times(fy))
    }
}

/// The same with nothing beyond the borders.
fn soft<T: Copy + Default + Soft>(px: &[T], x: f32, y: f32) -> T {
    let (w, h) = (NAME.0 as i32, NAME.1 as i32);
    let (ix, iy) = (x.floor(), y.floor());
    let at = |i: i32, j: i32| {
        let (u, v) = (ix as i32 + i, iy as i32 + j);
        if u < 0 || v < 0 || u >= w || v >= h {
            T::default()
        } else {
            px[(v * w + u) as usize]
        }
    };
    let (fx, fy) = (x - ix, y - iy);
    let row = |j: i32| at(0, j).times(1.0 - fx).plus(at(1, j).times(fx));
    row(0).times(1.0 - fy).plus(row(1).times(fy))
}

/// What can be mixed.
trait Soft {
    fn times(self, k: f32) -> Self;
    fn plus(self, o: Self) -> Self;
}

impl Soft for f32 {
    #[inline(always)]
    fn times(self, k: f32) -> f32 {
        self * k
    }
    #[inline(always)]
    fn plus(self, o: f32) -> f32 {
        self + o
    }
}

impl Soft for [f32; 4] {
    #[inline(always)]
    fn times(self, k: f32) -> [f32; 4] {
        self.map(|v| v * k)
    }
    #[inline(always)]
    fn plus(self, o: [f32; 4]) -> [f32; 4] {
        std::array::from_fn(|i| self[i] + o[i])
    }
}

quick! {
    /// `coarse`: a pixel is half a character. The thin edge would be lost in it, and with it a name that has the colours of the picture.
    fn sign(name: &Name, key: (f32, f32, (usize, usize)), coarse: bool) -> Sign {
        let (middle, k, (iw, ih)) = key;
        let (w, h) = (NAME.0 as f32 * k, NAME.1 as f32 * k);
        let (left, top) = (iw as f32 / 2.0 - w / 2.0, middle - h / 2.0);
        let (x, y) = (left.floor().max(0.0) as usize, top.floor().max(0.0) as usize);
        let (x1, y1) = (((left + w).ceil().max(0.0) as usize).min(iw), ((top + h).ceil().max(0.0) as usize).min(ih));
        let (w, h) = (x1.saturating_sub(x), y1.saturating_sub(y));
        // Smaller than the original, several of its pixels make one.
        let n = (1.0 / k).ceil().max(1.0) as usize;
        let (mut rims, mut cover, mut inks) = (vec![0; w * h * 3], vec![0; w * h * 3], vec![0; w * h * 3]);
        let part: Vec<f32> = (0..n).map(|q| (q as f32 + 0.5) / n as f32).collect();
        for j in 0..h {
            for i in 0..w {
                let (mut ink, mut rim) = ([0.0; 4], 0.0);
                let mut any = false;
                for v in &part {
                    let sy = ((y + j) as f32 + v - top) / k - 0.5;
                    for u in &part {
                        let sx = ((x + i) as f32 + u - left) / k - 0.5;
                        let Some(at) = name.at(sx, sy) else { continue };
                        any = true;
                        ink = ink.plus(at.mix(&name.ink));
                        rim += at.mix(&name.edge);
                    }
                }
                if !any {
                    continue;
                }
                let all = (n * n) as f32;
                let a = ink[3] / all;
                let rgb: Rgb = if a > 0.0 { std::array::from_fn(|q| (ink[q] / all / a).round().clamp(0.0, 255.0) as u8) } else { [0; 3] };
                // Laid down twice, as in the design, which makes it solid.
                let a = 1.0 - (1.0 - a) * (1.0 - a);
                let rim = if coarse { (rim / all * 2.0).min(1.0) } else { rim / all };
                let (rim, a) = ((rim * 255.0).round() as u8, (a * 255.0).round() as u8);
                let o = (j * w + i) * 3..(j * w + i + 1) * 3;
                rims[o.clone()].fill(rim);
                cover[o.clone()].fill(if rim > 0 || a == 255 { a } else { 0 });
                inks[o].copy_from_slice(&rgb);
            }
        }
        let mut runs: Vec<(usize, usize, usize)> = vec![];
        for j in 0..h.div_ceil(BLOCK) {
            for i in 0..w.div_ceil(BLOCK) {
                let (from, to) = (i * BLOCK * 3, ((i + 1) * BLOCK).min(w) * 3);
                let on = |v: &[u8], y: usize| v[y * w * 3..][from..to].iter().any(|&k| k > 0);
                if (j * BLOCK..((j + 1) * BLOCK).min(h)).any(|y| on(&rims, y) || on(&cover, y)) {
                    match runs.last_mut() {
                        Some(r) if r.0 == j && r.2 == i => r.2 += 1,
                        _ => runs.push((j, i, i + 1)),
                    }
                }
            }
        }
        Sign { key, x, y, w, h, edge: rims, a: cover, ink: inks, runs }
    }
}

impl Sign {
    /// Two by four pixels in a character.
    fn dots(&self, out: &mut Vec<(usize, u8, Rgb)>) {
        const BITS: [u8; 8] = [0x01, 0x08, 0x02, 0x10, 0x04, 0x20, 0x40, 0x80];
        let across = self.key.2.0 / 2;
        let mut cells = std::collections::BTreeMap::<usize, (u8, [u32; 3], u32)>::new();
        for (n, (&[a, ..], &ink)) in self
            .a
            .as_chunks::<3>()
            .0
            .iter()
            .zip(self.ink.as_chunks::<3>().0)
            .enumerate()
        {
            if a <= 120 {
                continue;
            }
            let (x, y) = (self.x + n % self.w, self.y + n / self.w);
            let c = cells.entry(y / 4 * across + x / 2).or_default();
            c.0 |= BITS[y % 4 * 2 + x % 2];
            (0..3).for_each(|i| c.1[i] += ink[i] as u32 * a as u32);
            c.2 += a as u32;
        }
        out.extend(
            cells
                .into_iter()
                .map(|(i, (bits, sum, n))| (i, bits, sum.map(|v| (v / n) as u8))),
        );
    }

    fn lay(&self, out: &mut Image, seen: &[Rgb], s: &Shot, page: Rgb) {
        lay(self, out, seen, s, page);
    }
}

/// The edge has the colour of the picture under it, which changes little within so many pixels.
const BLOCK: usize = 4;

quick! {
    fn lay(n: &Sign, out: &mut Image, seen: &[Rgb], s: &Shot, page: Rgb) {
        let view = s.places.view;
        let at = |i: f32, j: f32| seen[(j.clamp(0.0, H as f32 - 1.0) as usize) * W + i.clamp(0.0, W as f32 - 1.0) as usize];
        let rim = |i: usize, j: usize| {
            if s.gallery > 0.5 {
                return page;
            }
            let middle = BLOCK as f32 / 2.0;
            let (u, v) = view.cell((n.x + i * BLOCK) as f32 + middle, (n.y + j * BLOCK) as f32 + middle);
            let (u, v) = (u - 0.5, v - 0.5);
            let (fu, fv) = (u - u.floor(), v - v.floor());
            let up = mix(at(u, v), at(u + 1.0, v), fu);
            let low = mix(at(u, v + 1.0), at(u + 1.0, v + 1.0), fu);
            let (to, k) = if s.dark { ([0, 4, 10], 0.52) } else { ([255, 253, 246], 0.74) };
            mix(mix(up, low, fv), to, k)
        };
        let part = |k: u8| k as u16 + (k >> 7) as u16;
        let mut rims = vec![[0u8; 3]; n.w];
        for &(j, from, to) in &n.runs {
            let (x0, x1) = (from * BLOCK, (to * BLOCK).min(n.w));
            for (i, c) in (from..to).zip(rims[x0..x1].chunks_mut(BLOCK)) {
                c.fill(rim(i, j));
            }
            let len = (x1 - x0) * 3;
            let c = &rims[x0..x1].as_flattened()[..len];
            for y in j * BLOCK..((j + 1) * BLOCK).min(n.h) {
                let o = (y * n.w + x0) * 3;
                let (edge, a, ink) = (&n.edge[o..][..len], &n.a[o..][..len], &n.ink[o..][..len]);
                let px = &mut out.px[((n.y + y) * out.w + n.x + x0) * 3..][..len];
                for i in 0..len {
                    blend(&mut px[i], c[i] as u16, part(edge[i]));
                    blend(&mut px[i], ink[i] as u16, part(a[i]));
                }
            }
        }
    }
}
