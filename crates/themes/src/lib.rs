//! The home screen's living pictures. Each theme draws a plate of 200 by 100 round dots as a pure function of time, and
//! brings its own colours and its own lettering of the name. The designs are final: docs/design/themes holds the
//! approved originals, and `tools/compare.py` measures how close a port is. See PORTING.md.
//!
//! Printing dots as round marks was learned from ascii.rest (MIT). Paintings are in the public domain; see `credit`.

use std::collections::HashMap;

pub mod almond;
pub mod blackhole;
pub mod collision;
pub mod crane;
pub mod fuji;
pub mod glass;
pub mod kit;
pub mod koi;
pub mod leonardo;
pub mod monet;
pub mod nebula;
pub mod neurons;
pub mod starry;
pub mod wave;

type Maker = fn() -> Box<dyn Theme>;

/// Every theme, in the order they are offered. Making one may take a moment: it unpacks its painting.
pub const THEMES: &[(&str, Maker)] = &[
    ("koi", || Box::new(koi::Port::new())),
    ("starry", || Box::new(starry::Port::new())),
    ("wave", || Box::new(wave::Port::new())),
    ("fuji", || Box::new(fuji::Port::new())),
    ("almond", || Box::new(almond::Port::new())),
    ("monet", || Box::new(monet::Port::new())),
    ("glass", || Box::new(glass::Port::new())),
    ("crane", || Box::new(crane::Port::new())),
    ("blackhole", || Box::new(blackhole::Port::new())),
    ("collision", || Box::new(collision::Port::new())),
    ("nebula", || Box::new(nebula::Port::new())),
    ("neurons", || Box::new(neurons::Port::new())),
    ("leonardo", || Box::new(leonardo::Port::new())),
];

pub fn all() -> Vec<Box<dyn Theme>> {
    THEMES.iter().map(|(_, make)| make()).collect()
}

/// Makes only the one asked for.
pub fn by_id(id: &str) -> Option<Box<dyn Theme>> {
    THEMES
        .iter()
        .find(|(k, _)| *k == id)
        .map(|(_, make)| make())
}

pub const W: usize = 200;
pub const H: usize = 100;
/// Side of a picture cell in page pixels, the unit of the logo.
pub const PITCH: f32 = 5.0;

pub type Rgb = [u8; 3];

/// How a mark meets the pixels around it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Shape {
    /// A disc; each pixel takes the share of it that is covered. What canvas `arc` and the supersampled stamps give.
    #[default]
    Round,
    /// A disc whose edge fades over one pixel: `clamp(r + 0.5 - distance)`, in pixels.
    Soft,
    /// A square with half side `r`.
    Square,
}

/// One mark, centred on its cell.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mark {
    /// `y * W + x`
    pub cell: u16,
    /// In cells: 0.5 touches the neighbours, more overlaps them.
    pub r: f32,
    pub ink: Rgb,
    pub shape: Shape,
}

/// A picture: every cell filled with its ground, then the marks laid down in order, later over earlier, across cell
/// borders but never outside the picture.
#[derive(Clone)]
pub struct Plate {
    pub ground: Vec<Rgb>,
    pub marks: Vec<Mark>,
}

impl Default for Plate {
    fn default() -> Self {
        Plate {
            ground: vec![[0; 3]; W * H],
            marks: Vec::with_capacity(W * H * 2),
        }
    }
}

impl Plate {
    /// Takes all marks away and gives every cell the same ground. `Theme::draw` starts with this.
    pub fn clear(&mut self, ground: Rgb) {
        self.ground.clear();
        self.ground.resize(W * H, ground);
        self.marks.clear();
    }

    pub fn mark(&mut self, x: usize, y: usize, r: f32, ink: Rgb, shape: Shape) {
        debug_assert!(x < W && y < H);
        if r > 0.0 {
            self.marks.push(Mark {
                cell: (y * W + x) as u16,
                r,
                ink,
                shape,
            });
        }
    }

    /// The picture boiled down to one dot a cell, for terminals that can only print characters.
    pub fn cells(&self) -> Vec<Dot> {
        let mut out: Vec<Dot> = self
            .ground
            .iter()
            .map(|&ground| Dot {
                r: 0.0,
                ink: ground,
                ground,
            })
            .collect();
        for m in &self.marks {
            let d = &mut out[m.cell as usize];
            if d.r >= 0.5 {
                d.ground = d.ink;
            }
            d.ink = m.ink;
            d.r = m.r;
            if m.shape == Shape::Square && m.r >= 0.5 {
                d.ground = m.ink;
                d.r = 0.0;
            }
        }
        out
    }
}

/// One cell of `Plate::cells`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Dot {
    /// Radius in cells, 0 for none.
    pub r: f32,
    pub ink: Rgb,
    /// What shows around the dot.
    pub ground: Rgb,
}

/// Colours of the page and of the text around the picture.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub page: Rgb,
    /// Behind the prompt.
    pub field: Rgb,
    pub text: Rgb,
    pub dim: Rgb,
    /// The mode.
    pub accent: Rgb,
    pub cursor: Rgb,
}

/// A fine dot of the lettering, in page pixels (`PITCH` to a picture cell).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LogoDot {
    /// From the middle of the picture, to the right.
    pub x: f32,
    /// From the baseline, downwards; the picture begins 28 below it.
    pub y: f32,
    pub r: f32,
    pub ink: Rgb,
    /// 0 to 1, over the page colour.
    pub alpha: f32,
}

/// The name in this theme's lettering, drawn in order.
#[derive(Clone, Debug, Default)]
pub struct Logo(pub Vec<LogoDot>);

pub trait Theme: Send {
    /// Short and lowercase, for settings.
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    /// Painter, title, year and source, or that it is our own.
    fn credit(&self) -> &'static str;
    /// Seconds until everything repeats.
    fn length(&self) -> f64;
    /// The version it was designed for first.
    fn prefers_dark(&self) -> bool;
    fn look(&self, dark: bool) -> Look;
    /// `t` seconds after it appeared: letters may write themselves in during the first second, then rest.
    fn logo(&self, dark: bool, t: f64) -> Logo;
    /// The picture at time `t`. Same `t`, same plate, whatever was drawn before. `plate` may hold an earlier picture.
    fn draw(&mut self, dark: bool, t: f64, plate: &mut Plate);
}

/// Pixels, three bytes each, row by row.
#[derive(Clone)]
pub struct Image {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

impl Image {
    pub fn new(w: usize, h: usize, fill: Rgb) -> Self {
        Image {
            w,
            h,
            px: fill.repeat(w * h),
        }
    }

    /// Fills the pixels from `x0`, `y0` up to but without `x1`, `y1`.
    pub fn fill(&mut self, x0: usize, y0: usize, x1: usize, y1: usize, c: Rgb) {
        let x1 = x1.min(self.w);
        for y in y0..y1.min(self.h) {
            if x0 < x1 {
                self.px[(y * self.w + x0) * 3..(y * self.w + x1) * 3]
                    .as_chunks_mut::<3>()
                    .0
                    .fill(c);
            }
        }
    }
}

/// Where in an image to print, in pixels.
#[derive(Clone, Copy, Debug)]
pub struct Area {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

struct Stamp {
    /// First column and row, from the pixel that holds the centre.
    from: i32,
    n: usize,
    /// Coverage, 0 to 256.
    a: Vec<u16>,
}

/// Turns plates and logos into pixels. Keep one: it remembers the shapes of the dots.
#[derive(Default)]
pub struct Press(HashMap<(Shape, u32, u8, u8), Stamp>);

impl Press {
    pub fn print(&mut self, plate: &Plate, img: &mut Image, area: Area) {
        let area = Area {
            w: area.w.min(img.w - area.x.min(img.w)),
            h: area.h.min(img.h - area.y.min(img.h)),
            ..area
        };
        let (p, q) = (area.w as f32 / W as f32, area.h as f32 / H as f32);
        let at = |i: usize, p: f32| (i as f32 * p).round() as usize;
        for y in 0..H {
            for x in 0..W {
                let (x0, x1) = (area.x + at(x, p), area.x + at(x + 1, p));
                img.fill(
                    x0,
                    area.y + at(y, q),
                    x1,
                    area.y + at(y + 1, q),
                    plate.ground[y * W + x],
                );
            }
        }
        for m in &plate.marks {
            let (x, y) = (m.cell as usize % W, m.cell as usize / W);
            let at = ((x as f32 + 0.5) * p, (y as f32 + 0.5) * q);
            self.stamp(img, area, at, m.r * p, m.shape, m.ink, 1.0);
        }
    }

    /// `middle` and `base` say where the middle of the picture and the baseline are, `cell` how many pixels a cell has.
    pub fn letter(&mut self, logo: &Logo, img: &mut Image, middle: f32, base: f32, cell: f32) {
        let (k, whole) = (
            cell / PITCH,
            Area {
                x: 0,
                y: 0,
                w: img.w,
                h: img.h,
            },
        );
        for d in &logo.0 {
            let at = (middle + d.x * k, base + d.y * k);
            self.stamp(img, whole, at, d.r * k, Shape::Round, d.ink, d.alpha);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn stamp(
        &mut self,
        img: &mut Image,
        area: Area,
        at: (f32, f32),
        r: f32,
        shape: Shape,
        ink: Rgb,
        alpha: f32,
    ) {
        if r <= 0.0 || alpha <= 0.0 {
            return;
        }
        let (ix, iy) = (at.0.floor(), at.1.floor());
        let part = |v: f32| (v * 16.0).round() as u8;
        let key = (
            shape,
            (r * 256.0).round() as u32,
            part(at.0 - ix),
            part(at.1 - iy),
        );
        if self.0.len() > 20_000 {
            self.0.clear();
        }
        let s = self.0.entry(key).or_insert_with(|| cut(key));
        let alpha = (alpha.min(1.0) * 256.0).round() as i32;
        let (left, top) = (ix as i32 + s.from, iy as i32 + s.from);
        for j in 0..s.n {
            let y = top + j as i32;
            if y < 0 || y >= area.h as i32 {
                continue;
            }
            let (skip, end) = (
                (-left).max(0) as usize,
                (area.w as i32 - left).clamp(0, s.n as i32) as usize,
            );
            if skip >= end {
                continue;
            }
            let o = ((area.y + y as usize) * img.w + area.x + (left + skip as i32) as usize) * 3;
            let row = &mut img.px[o..o + (end - skip) * 3];
            for (d, &a) in row
                .as_chunks_mut::<3>()
                .0
                .iter_mut()
                .zip(&s.a[j * s.n + skip..j * s.n + end])
            {
                match (a as i32 * alpha) >> 8 {
                    0 => {}
                    256 => *d = ink,
                    a => {
                        for c in 0..3 {
                            d[c] = (d[c] as i32 + (((ink[c] as i32 - d[c] as i32) * a + 128) >> 8))
                                as u8;
                        }
                    }
                }
            }
        }
    }
}

fn cut((shape, r, fx, fy): (Shape, u32, u8, u8)) -> Stamp {
    let (r, cx, cy) = (r as f32 / 256.0, fx as f32 / 16.0, fy as f32 / 16.0);
    let reach = (r + 0.5).ceil() as i32 + 1;
    let n = 2 * reach as usize + 1;
    // how much of the pixel from `i` to `i + 1` lies between `c - h` and `c + h`
    let span = |i: f32, c: f32, h: f32| ((c + h).min(i + 1.0) - (c - h).max(i)).max(0.0);
    let cover = |i: f32, j: f32| match shape {
        Shape::Soft => (r + 0.5 - (i + 0.5 - cx).hypot(j + 0.5 - cy)).clamp(0.0, 1.0),
        Shape::Square => span(i, cx, r) * span(j, cy, r),
        Shape::Round => {
            let row = |k: usize| {
                let v = j + (k as f32 + 0.5) / 32.0 - cy;
                if v.abs() < r {
                    span(i, cx, (r * r - v * v).sqrt())
                } else {
                    0.0
                }
            };
            (0..32).map(row).sum::<f32>() / 32.0
        }
    };
    let mut a = Vec::with_capacity(n * n);
    for j in -reach..=reach {
        a.extend((-reach..=reach).map(|i| (cover(i as f32, j as f32) * 256.0).round() as u16));
    }
    Stamp { from: -reach, n, a }
}
