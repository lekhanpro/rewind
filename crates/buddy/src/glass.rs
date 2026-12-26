//! The box around the prompt: glass that bends the picture at its curved rim and is frosted and tinted inside. `glass` of
//! docs/design/home-centre/inject.html, with everything that does not move worked out once.

use crate::{
    gallery::{Glass, Wob},
    quick::quick,
};
use rw_themes::{Image, Rgb};
use std::{
    f32::consts::{PI, TAU},
    ops::Range,
};

/// Beyond the outline, for waves that reach over it, in pixels of the design.
const MARGIN: f32 = 7.0;
const ROUND: usize = 1024;
const FINE: usize = 512;

/// A sine from a table: exact enough for light on glass.
struct Sine([f32; ROUND]);

impl Sine {
    fn at(&self, x: f32) -> f32 {
        self.0[(x * (ROUND as f32 / TAU) + 65536.0 * 16.0) as usize % ROUND]
    }
}

/// What never changes, for every pixel, each in its own list so that many can be worked on at once.
#[derive(Default)]
struct Spots {
    /// The way out of the glass, and how far the outline is; less than 0 is inside.
    nx: Vec<f32>,
    ny: Vec<f32>,
    sd: Vec<f32>,
    /// Where in the table of the moving outline, and how much of it counts.
    wave: Vec<i32>,
    much: Vec<f32>,
    /// How much more tint a fibre takes.
    fibre: Vec<f32>,
    /// For each row, from and up to but without which column nothing of the curved edge is seen.
    flat: Vec<(usize, usize)>,
}

/// What changes from frame to frame, worked out for all pixels together.
struct Now {
    left: i32,
    top: i32,
    m: i32,
    s: f32,
    t: f32,
    hx: f32,
    hy: f32,
    grain: f32,
    bw: usize,
    bh: usize,
    /// Where the light comes from.
    lx: f32,
    ly: f32,
    base: [f32; 3],
    shine: [f32; 3],
    thick: f32,
    plain: ([f32; 3], f32),
}

#[derive(Clone, PartialEq)]
struct Key {
    size: (usize, usize),
    scale: f32,
    id: String,
}

pub struct Blower {
    key: Option<Key>,
    kind: Glass,
    spots: Spots,
    /// Pixels with the margin.
    w: usize,
    h: usize,
    sine: Sine,
    blur: Vec<[f32; 3]>,
    /// By depth: the bend, by distance from the outline: the light.
    bend: [f32; FINE + 1],
    rim: [f32; FINE + 1],
    glow: [f32; FINE + 1],
    /// By how much a place faces the light, from -1 to 1.
    lit: [f32; FINE + 1],
    /// One row of `blur`, mixed from two.
    row: Vec<[f32; 3]>,
    /// How far the outline has moved, for every place of the table.
    waves: Vec<f32>,
    lines: Vec<u16>,
    /// Without the quick way, to compare.
    one_by_one: bool,
}

/// What changes from frame to frame.
pub struct Moment {
    pub t: f32,
    pub dark: bool,
    pub field: Rgb,
    /// Where the pointer is, in pixels of the image, and how much it counts.
    pub light: (f32, f32, f32),
    /// The glass turns into a plain strip of this colour.
    pub plain: (Rgb, f32),
}

fn cl(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

fn mix(a: f32, b: f32, k: f32) -> f32 {
    a + (b - a) * k
}

impl Default for Blower {
    fn default() -> Self {
        Self {
            key: None,
            kind: crate::gallery::glass_of(""),
            spots: Spots::default(),
            w: 0,
            h: 0,
            sine: Sine(std::array::from_fn(|i| {
                (i as f32 / ROUND as f32 * TAU).sin()
            })),
            blur: vec![],
            bend: std::array::from_fn(|i| (1.0 - i as f32 / FINE as f32).powf(2.1)),
            rim: [0.0; FINE + 1],
            glow: [0.0; FINE + 1],
            lit: std::array::from_fn(|i| {
                let v = i as f32 / FINE as f32 * 2.0 - 1.0;
                0.22 + 0.95 * cl(v).powf(1.6) + 0.55 * cl(-v).powf(2.4)
            }),
            row: vec![],
            waves: vec![],
            lines: vec![],
            one_by_one: false,
        }
    }
}

impl Blower {
    /// The pixels around a box that may change.
    pub fn margin(scale: f32) -> usize {
        (MARGIN * scale).ceil() as usize
    }

    fn shape(&mut self, id: &str, size: (usize, usize), s: f32) {
        let key = Key {
            size,
            scale: s,
            id: id.into(),
        };
        if self.key.as_ref() == Some(&key) {
            return;
        }
        self.key = Some(key);
        self.kind = crate::gallery::glass_of(id);
        let g = self.kind;
        let m = Self::margin(s);
        (self.w, self.h) = (size.0 + 2 * m, size.1 + 2 * m);
        let (hx, hy) = (size.0 as f32 / 2.0 / s, size.1 as f32 / 2.0 / s);
        let r = g.corner.min(hy);
        // How far inside the light still reaches: the whole edge.
        for i in 0..=FINE {
            let deep = i as f32 / FINE as f32 * g.edge;
            self.rim[i] = (-((deep - 1.3) / 1.35).powi(2)).exp();
            self.glow[i] = (-((deep - g.edge * 0.32) / (g.edge * 0.22)).powi(2)).exp();
        }
        let (sine, mut n) = (&self.sine, Spots::default());
        let inner = inner(&g);
        for j in 0..self.h {
            let y = (j as f32 + 0.5 - m as f32) / s - hy;
            let mut flat = (0, 0);
            for i in 0..self.w {
                let x = (i as f32 + 0.5 - m as f32) / s - hx;
                let (qx, qy) = (x.abs() - hx + r, y.abs() - hy + r);
                let (mut nx, mut ny, sd);
                if qx > 0.0 && qy > 0.0 {
                    let l = qx.hypot(qy).max(1e-3);
                    (nx, ny, sd) = (qx / l, qy / l, l - r);
                } else if qx > qy {
                    (nx, ny, sd) = (1.0, 0.0, qx - r);
                } else {
                    (nx, ny, sd) = (0.0, 1.0, qy - r);
                }
                nx = nx.copysign(x) * (nx != 0.0) as u8 as f32;
                ny = ny.copysign(y) * (ny != 0.0) as u8 as f32;
                let (wave, much) = match g.wob {
                    Wob::None => (0, 0.0),
                    Wob::Round(..) => {
                        let a = (y / hy).atan2(x / hx);
                        (
                            (((a + PI) / TAU * ROUND as f32) as usize % ROUND) as i32,
                            1.0,
                        )
                    }
                    Wob::Along(_) => (i as i32, 1.0),
                    Wob::Sea => (
                        i as i32,
                        cl(-ny) * (1.0 - (x.abs() / (hx * 0.95)).min(1.0).powi(6)),
                    ),
                };
                n.nx.push(nx);
                n.ny.push(ny);
                n.sd.push(sd);
                n.wave.push(wave);
                n.much.push(much);
                let fibre =
                    g.fibre && sine.at(x * 0.9 + y * 13.7) * sine.at(y * 2.3 - x * 0.07) > 0.93;
                n.fibre.push(if fibre { 1.1 } else { 1.0 });
                if sd < inner {
                    flat = (if flat.1 == 0 { i } else { flat.0 }, i + 1);
                }
            }
            n.flat.push(flat);
        }
        self.spots = n;
    }

    fn wave(&mut self, t: f32, s: f32) {
        let middle = self.w as f32 / 2.0;
        self.waves.clear();
        let mut along = |f: &dyn Fn(f32) -> f32| {
            self.waves
                .extend((0..self.w).map(|i| f((i as f32 + 0.5 - middle) / s)))
        };
        match self.kind.wob {
            Wob::None => self.waves.push(0.0),
            Wob::Round(a, b) => self.waves.extend((0..ROUND).map(|i| {
                let u = i as f32 / ROUND as f32 * TAU - PI;
                (u * a[0] + t * a[1]).sin() * a[2] + (u * b[0] + t * b[1]).sin() * b[2]
            })),
            Wob::Along(a) => along(&|x| (x * a[0] + t * a[1]).sin() * a[2]),
            Wob::Sea => {
                along(&|x| (x * 0.022 + t * 1.15).sin() * 4.2 + (x * 0.047 - t * 0.8).sin() * 2.2)
            }
        }
    }

    /// The frost: means of small squares.
    fn frost(&mut self, art: &Image, now: &Now, grain: usize) {
        let clip = |a: i32, most: usize| a.clamp(0, most as i32 - 1) as usize;
        let from = clip(now.left, art.w);
        let to = clip(now.left + (now.bw * grain) as i32 - 1, art.w);
        self.blur.clear();
        for v in 0..now.bh {
            let y0 = clip(now.top + (v * grain) as i32, art.h);
            let y1 = clip(now.top + ((v + 1) * grain) as i32 - 1, art.h);
            // First down all columns, then along.
            self.lines.clear();
            self.lines.resize((to + 1 - from) * 3, 0);
            for y in y0..=y1 {
                add(
                    &mut self.lines,
                    &art.px[(y * art.w + from) * 3..(y * art.w + to + 1) * 3],
                );
            }
            let columns = self.lines.as_chunks::<3>().0;
            for u in 0..now.bw {
                let x0 = clip(now.left + (u * grain) as i32, art.w);
                let x1 = clip(now.left + ((u + 1) * grain) as i32 - 1, art.w);
                let mut sum = [0u32; 3];
                for p in &columns[x0 - from..=x1 - from] {
                    (0..3).for_each(|c| sum[c] += p[c] as u32);
                }
                let n = ((y1 - y0 + 1) * (x1 - x0 + 1)) as f32;
                self.blur.push(sum.map(|v| v as f32 / n));
            }
        }
    }

    /// Lays the glass over `out`, bending what is in `art`. The box begins at `at`; `s` is the size of a pixel of the design.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        id: &str,
        art: &Image,
        out: &mut Image,
        at: (usize, usize),
        size: (usize, usize),
        s: f32,
        now: &Moment,
    ) {
        self.shape(id, size, s);
        let g = self.kind;
        let m = Self::margin(s) as i32;
        let (hx, hy) = (size.0 as f32 / 2.0 / s, size.1 as f32 / 2.0 / s);
        let (px, py) = (
            (now.light.0 - at.0 as f32) / s - hx,
            (now.light.1 - at.1 as f32) / s - hy,
        );
        let far = px.hypot(py).max(1.0);
        let field = now.field.map(|v| v as f32);
        let grain = (g.frost * s).round().max(2.0) as usize;
        let n = Now {
            left: at.0 as i32 - m,
            top: at.1 as i32 - m,
            m,
            s,
            t: now.t,
            hx,
            hy,
            grain: grain as f32,
            bw: self.w.div_ceil(grain) + 1,
            bh: self.h.div_ceil(grain) + 1,
            lx: mix(-0.5, px / far, now.light.2),
            ly: mix(-0.86, py / far, now.light.2),
            base: if now.dark {
                [field[0] * 0.9, field[1] * 0.9, field[2] * 0.95]
            } else {
                [
                    mix(field[0], 255.0, 0.55),
                    mix(field[1], 255.0, 0.55),
                    mix(field[2], 255.0, 0.5),
                ]
            },
            shine: g.shine.map(|v| v as f32),
            thick: g.tint * if now.dark { 1.24 } else { g.day },
            plain: (now.plain.0.map(|v| v as f32), now.plain.1),
        };
        self.frost(art, &n, grain);
        self.wave(now.t, s);
        let columns =
            (-n.left).max(0) as usize..self.w.min((out.w as i32 - n.left).max(0) as usize);
        for j in 0..self.h {
            let y = n.top + j as i32;
            if y < 0 || y >= out.h as i32 {
                continue;
            }
            let row_y = self.between(&n, j, if g.lens { 0.16 } else { 0.0 });
            let mut from = columns.start;
            #[cfg(target_arch = "x86_64")]
            if std::is_x86_feature_detected!("avx2") && !self.one_by_one {
                // SAFETY: the processor has it.
                from = unsafe { wide::row(self, &n, art, out, j, row_y, columns.clone()) };
            }

            self.row(&n, art, out, j, row_y, from..columns.end);
        }
    }

    /// Pixel by pixel. `wide::row` does the same for eight at once.
    #[allow(clippy::too_many_arguments)]
    fn row(
        &self,
        n: &Now,
        art: &Image,
        out: &mut Image,
        j: usize,
        row_y: f32,
        columns: Range<usize>,
    ) {
        let g = self.kind;
        let &Now {
            left,
            top,
            m,
            s,
            t,
            hx,
            hy,
            bw,
            bh,
            lx,
            ly,
            base,
            shine,
            thick,
            ..
        } = n;
        let (w, h) = (self.w, self.h);
        let y = top + j as i32;
        let v = (j as f32 + 0.5 - m as f32) / s - hy;
        let lens = if g.lens { 0.055 } else { 0.0 };
        // Behind the curved edge the glass is flat, and most of what follows is the same for every pixel there.
        let flat = self.spots.flat[j];
        let clear_y = (top + (row_y + 0.5) as i32).clamp(0, art.h as i32 - 1) as usize * art.w;
        let sine = &self.sine;
        for i in columns {
            let x = left + i as i32;
            let q = j * w + i;
            if (flat.0..flat.1).contains(&i) {
                let u = (i as f32 + 0.5 - m as f32) / s - hx;
                let sx = i as f32 - u * lens * s;
                let clear = &art.px[(clear_y
                    + (left + (sx + 0.5) as i32).clamp(0, art.w as i32 - 1) as usize)
                    * 3..][..3];
                let f = ((sx + 0.5) / n.grain - 0.5).max(0.0);
                let i = (f as usize).min(bw - 2);
                let f = f - i as f32;
                let (a, b) = (&self.row[i], &self.row[i + 1]);
                let mut tint = base;
                if g.blush {
                    let k = (u / hx + 1.0) / 2.0;
                    tint[0] += 8.0 * sine.at(k * 3.0 + t * 0.3);
                    tint[2] -= 6.0 * k;
                }
                let mut k = thick.min(0.93);
                if g.mist {
                    k *= 0.9
                        + 0.18
                            * (0.5
                                + 0.5
                                    * sine.at(u * 0.012
                                        + t * 0.35
                                        + sine.at(v * 0.05 + t * 0.2) * 1.2));
                }
                let px = &mut out.px[(y as usize * out.w + x as usize) * 3..][..3];
                for q in 0..3 {
                    let c = mix(mix(clear[q] as f32, mix(a[q], b[q], f), 0.94), tint[q], k);
                    px[q] = (mix(c, n.plain.0[q], n.plain.1) + 0.5) as u8;
                }
                continue;
            }
            let (nx, ny) = (self.spots.nx[q], self.spots.ny[q]);
            let sd = self.spots.sd[q]
                + self.spots.much[q] * self.waves[self.spots.wave[q] as usize % self.waves.len()];
            let alpha = cl(0.5 - sd * s);
            if alpha <= 0.0 {
                continue;
            }
            let u = (i as f32 + 0.5 - m as f32) / s - hx;
            let d = cl(-sd / g.edge);
            let step = (d * FINE as f32) as usize;
            let c = self.bend[step];
            let (mut ox, mut oy) = (-nx * c * g.bend, -ny * c * g.bend);
            if g.swirl > 0.0 {
                ox += sine.at(v * 0.05 + u * 0.013 + t * 0.5) * g.swirl * d;
                oy += sine.at(u * 0.034 - v * 0.03 - t * 0.4) * g.swirl * d;
            }
            if g.lens {
                ox -= u * 0.055 * d;
                oy -= v * 0.16 * d;
            }
            let (sx, sy) = (i as f32 + ox * s, j as f32 + oy * s);
            let sx = sx.clamp(0.0, w as f32 - 1.0);
            let sy = sy.clamp(0.0, h as f32 - 1.0);
            let ax = (left + (sx + 0.5) as i32).clamp(0, art.w as i32 - 1) as usize;
            let ay = (top + (sy + 0.5) as i32).clamp(0, art.h as i32 - 1) as usize;
            let clear = &art.px[(ay * art.w + ax) * 3..][..3];
            let (fx, fy) = (
                ((sx + 0.5) / n.grain - 0.5).max(0.0),
                ((sy + 0.5) / n.grain - 0.5).max(0.0),
            );
            let (ix, iy) = ((fx as usize).min(bw - 2), (fy as usize).min(bh - 2));
            let (fx, fy) = (fx - ix as f32, fy - iy as f32);
            let up = &self.blur[iy * bw + ix..][..2];
            let low = &self.blur[(iy + 1) * bw + ix..][..2];
            let frost = cl(d * 2.2) * 0.94;
            let mut tint = base;
            if g.blush {
                let k = (u / hx + 1.0) / 2.0;
                tint[0] += 8.0 * sine.at(k * 3.0 + t * 0.3);
                tint[2] -= 6.0 * k;
            }
            let mut k = (thick * (0.35 + 0.65 * cl(d * 1.6))).min(0.93);
            if g.mist {
                k *= 0.9
                    + 0.18
                        * (0.5
                            + 0.5
                                * sine
                                    .at(u * 0.012 + t * 0.35 + sine.at(v * 0.05 + t * 0.2) * 1.2));
            }
            k *= self.spots.fibre[q];
            let mut rgb: [f32; 3] = std::array::from_fn(|q| {
                let soft = mix(
                    mix(up[0][q], up[1][q], fx),
                    mix(low[0][q], low[1][q], fx),
                    fy,
                );
                mix(mix(clear[q] as f32, soft, frost), tint[q], k)
            });
            let mut light = shine;
            if g.film {
                let p = u * 0.012 + v * 0.05 + c * 5.0 + t * 0.45;
                light = [
                    200.0 + 55.0 * sine.at(p),
                    200.0 + 55.0 * sine.at(p + 2.1),
                    215.0 + 40.0 * sine.at(p + 4.2),
                ];
                (0..3).for_each(|q| rgb[q] = mix(rgb[q], light[q], 0.2 * c));
            }
            if step < FINE {
                let lr = nx * lx + ny * ly;
                let near = self.band(sd, step)
                    * self.lit[((lr + 1.0) * (FINE as f32 / 2.0)).clamp(0.0, FINE as f32) as usize];
                let k = cl(g.rim * (near + self.glow[step] * 0.17 * cl(lr)));
                (0..3).for_each(|q| rgb[q] = mix(rgb[q], light[q], k));
            }
            let px = &mut out.px[(y as usize * out.w + x as usize) * 3..][..3];
            for q in 0..3 {
                let c = mix(rgb[q], n.plain.0[q], n.plain.1);
                px[q] = (mix(px[q] as f32, c, alpha) + 0.5) as u8;
            }
        }
    }

    /// The light on the outline. Outside of it, it fades as it does inside.
    fn band(&self, sd: f32, step: usize) -> f32 {
        if sd > 0.0 {
            (-((sd + 1.3) / 1.35).powi(2)).exp()
        } else {
            self.rim[step]
        }
    }

    /// Mixes the row of the frost that lies behind a row of the flat part. Returns where that is.
    fn between(&mut self, n: &Now, j: usize, lens: f32) -> f32 {
        let v = (j as f32 + 0.5 - n.m as f32) / n.s - n.hy;
        let row_y = (j as f32 - v * lens * n.s).clamp(0.0, self.h as f32 - 1.0);
        self.row.clear();
        let flat = self.spots.flat[j];
        if flat.0 < flat.1 {
            let f = ((row_y + 0.5) / n.grain - 0.5).max(0.0);
            let i = (f as usize).min(n.bh - 2);
            let f = f - i as f32;
            let (up, low) = (
                &self.blur[i * n.bw..][..n.bw],
                &self.blur[(i + 1) * n.bw..][..n.bw],
            );
            self.row.extend(
                up.iter()
                    .zip(low)
                    .map(|(a, b)| -> [f32; 3] { std::array::from_fn(|q| mix(a[q], b[q], f)) }),
            );
        }
        row_y
    }
}

/// Whatever is this far inside the outline is not touched by the curved edge.
fn inner(g: &Glass) -> f32 {
    if g.swirl != 0.0 || g.film || g.fibre {
        return f32::MIN;
    }
    let most = match g.wob {
        Wob::None => 0.0,
        Wob::Round(a, b) => a[2] + b[2],
        Wob::Along(a) => a[2],
        Wob::Sea => 6.4,
    };
    -g.edge - most
}

quick! {
    fn add(sums: &mut [u16], line: &[u8]) {
        for (s, v) in sums.iter_mut().zip(line) {
            *s += *v as u16;
        }
    }
}

/// The rows of the glass for processors with AVX2: the steps of `Blower::row` one by one, each for eight pixels.
#[cfg(target_arch = "x86_64")]
mod wide {
    use super::*;
    use std::arch::x86_64::*;

    #[target_feature(enable = "avx2")]
    #[inline]
    fn mix(a: __m256, b: __m256, k: __m256) -> __m256 {
        _mm256_add_ps(a, _mm256_mul_ps(_mm256_sub_ps(b, a), k))
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    fn all(v: f32) -> __m256 {
        _mm256_set1_ps(v)
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    fn cl(v: __m256) -> __m256 {
        _mm256_min_ps(_mm256_max_ps(v, _mm256_setzero_ps()), all(1.0))
    }

    /// `list[at]`, which has to be inside.
    #[target_feature(enable = "avx2")]
    #[inline]
    fn pick(list: &[f32], at: __m256i) -> __m256 {
        debug_assert!(eight(at).iter().all(|&i| (i as usize) < list.len()));
        // SAFETY: the callers keep `at` inside `list`.
        unsafe { _mm256_i32gather_ps::<4>(list.as_ptr(), at) }
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    fn eight(v: __m256i) -> [i32; 8] {
        // SAFETY: both have 32 bytes.
        unsafe { std::mem::transmute(v) }
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    fn load(list: &[f32], at: usize) -> __m256 {
        // SAFETY: the slice has them.
        unsafe { _mm256_loadu_ps(list[at..at + 8].as_ptr()) }
    }

    #[target_feature(enable = "avx2")]
    #[inline]
    fn sine(table: &Sine, x: __m256) -> __m256 {
        let at = _mm256_add_ps(
            _mm256_mul_ps(x, all(ROUND as f32 / TAU)),
            all(65536.0 * 16.0),
        );
        pick(
            &table.0,
            _mm256_and_si256(_mm256_cvttps_epi32(at), _mm256_set1_epi32(ROUND as i32 - 1)),
        )
    }

    /// The lowest byte of each, the next and the one after it.
    #[target_feature(enable = "avx2")]
    #[inline]
    fn split(px: __m256i) -> [__m256; 3] {
        let low = _mm256_set1_epi32(255);
        [
            _mm256_cvtepi32_ps(_mm256_and_si256(px, low)),
            _mm256_cvtepi32_ps(_mm256_and_si256(_mm256_srli_epi32::<8>(px), low)),
            _mm256_cvtepi32_ps(_mm256_and_si256(_mm256_srli_epi32::<16>(px), low)),
        ]
    }

    /// Draws as many pixels of a row as go by eights and returns where it stopped.
    #[target_feature(enable = "avx2")]
    #[allow(clippy::too_many_arguments)]
    pub fn row(
        b: &Blower,
        n: &Now,
        art: &Image,
        out: &mut Image,
        j: usize,
        row_y: f32,
        columns: Range<usize>,
    ) -> usize {
        let line = (n.top + j as i32) as usize * out.w;
        // Reading a pixel takes a byte more than it has, and eight take four more.
        let last = (line + (n.left + columns.end as i32) as usize) * 3 + 4 > out.px.len();
        if last || n.top + b.h as i32 >= art.h as i32 {
            return columns.start;
        }
        let g = b.kind;
        let (ints, s) = (_mm256_setr_epi32(0, 1, 2, 3, 4, 5, 6, 7), all(n.s));
        let lens = if g.lens { 0.055 } else { 0.0 };
        let clear_y = _mm256_set1_epi32(
            (n.top + (row_y + 0.5) as i32).clamp(0, art.h as i32 - 1) * art.w as i32,
        );
        let flat = b.spots.flat[j];
        let v = (j as f32 + 0.5 - n.m as f32) / n.s - n.hy;
        let t = n.t;
        let sines = &b.sine;
        let mist = all(t * 0.35);
        let mist_row = all(sines.at(v * 0.05 + t * 0.2) * 1.2);
        let most = |v: usize| _mm256_set1_epi32(v as i32 - 1);
        let zero = _mm256_setzero_si256();
        let colours = |x: __m256i, y: __m256i| {
            // In 32 bits, as the lines above made sure of.
            let at = _mm256_add_epi32(y, x);
            let at = _mm256_add_epi32(_mm256_slli_epi32::<1>(at), at);
            debug_assert!(eight(at).iter().all(|&i| i as usize + 4 <= art.px.len()));
            // SAFETY: x and y are inside the image, and this is not its last line.
            split(unsafe { _mm256_i32gather_epi32::<1>(art.px.as_ptr().cast(), at) })
        };
        let mut i = columns.start;
        while i + 8 <= columns.end {
            let at = _mm256_add_epi32(_mm256_set1_epi32(i as i32), ints);
            let column = _mm256_cvtepi32_ps(at);
            let u = _mm256_sub_ps(
                _mm256_div_ps(
                    _mm256_sub_ps(_mm256_add_ps(column, all(0.5)), all(n.m as f32)),
                    s,
                ),
                all(n.hx),
            );
            let mut tint = n.base.map(|v| all(v));
            if g.blush {
                let k = _mm256_div_ps(
                    _mm256_add_ps(_mm256_div_ps(u, all(n.hx)), all(1.0)),
                    all(2.0),
                );
                let red = sine(
                    sines,
                    _mm256_add_ps(_mm256_mul_ps(k, all(3.0)), all(t * 0.3)),
                );
                tint[0] = _mm256_add_ps(tint[0], _mm256_mul_ps(all(8.0), red));
                tint[2] = _mm256_sub_ps(tint[2], _mm256_mul_ps(all(6.0), k));
            }
            let misty = |k: __m256| {
                if !g.mist {
                    return k;
                }
                let at = _mm256_add_ps(_mm256_add_ps(_mm256_mul_ps(u, all(0.012)), mist), mist_row);
                let wave = _mm256_add_ps(all(0.5), _mm256_mul_ps(all(0.5), sine(sines, at)));
                _mm256_mul_ps(k, _mm256_add_ps(all(0.9), _mm256_mul_ps(all(0.18), wave)))
            };
            let o = (line + (n.left + i as i32) as usize) * 3;
            let mut rgb;
            let mut alpha = None;
            if flat.0 <= i && i + 8 <= flat.1 {
                let sx = _mm256_sub_ps(column, _mm256_mul_ps(_mm256_mul_ps(u, all(lens)), s));
                let x = _mm256_add_epi32(
                    _mm256_set1_epi32(n.left),
                    _mm256_cvttps_epi32(_mm256_add_ps(sx, all(0.5))),
                );
                let clear = colours(
                    _mm256_min_epi32(_mm256_max_epi32(x, zero), most(art.w)),
                    clear_y,
                );
                let f = _mm256_sub_ps(
                    _mm256_div_ps(_mm256_add_ps(sx, all(0.5)), all(n.grain)),
                    all(0.5),
                );
                let f = _mm256_max_ps(f, all(0.0));
                let at =
                    _mm256_min_epi32(_mm256_cvttps_epi32(f), _mm256_set1_epi32(n.bw as i32 - 2));
                let f = _mm256_sub_ps(f, _mm256_cvtepi32_ps(at));
                let at = _mm256_add_epi32(_mm256_slli_epi32::<1>(at), at);
                let row = b.row.as_flattened();
                let k = misty(all(n.thick.min(0.93)));
                rgb = [all(0.0); 3];
                for q in 0..3 {
                    let soft = mix(pick(&row[q..], at), pick(&row[q + 3..], at), f);
                    rgb[q] = mix(mix(clear[q], soft, all(0.94)), tint[q], k);
                }
            } else if i + 8 > flat.0 && i < flat.1 {
                // Half and half: rare enough.
                b.row(n, art, out, j, row_y, i..i + 8);
                i += 8;
                continue;
            } else {
                let q = j * b.w + i;
                let mut sd = load(&b.spots.sd, q);
                if b.waves.len() > 1 {
                    // SAFETY: the slice has them.
                    let wave =
                        unsafe { _mm256_loadu_si256(b.spots.wave[q..q + 8].as_ptr().cast()) };
                    sd = _mm256_add_ps(
                        sd,
                        _mm256_mul_ps(load(&b.spots.much, q), pick(&b.waves, wave)),
                    );
                }
                let cover = cl(_mm256_sub_ps(all(0.5), _mm256_mul_ps(sd, s)));
                if _mm256_movemask_ps(_mm256_cmp_ps::<_CMP_GT_OQ>(cover, all(0.0))) == 0 {
                    i += 8;
                    continue;
                }
                alpha = Some(cover);
                let minus = all(-0.0);
                let (nx, ny) = (load(&b.spots.nx, q), load(&b.spots.ny, q));
                let d = cl(_mm256_div_ps(_mm256_xor_ps(sd, minus), all(g.edge)));
                let step = _mm256_cvttps_epi32(_mm256_mul_ps(d, all(FINE as f32)));
                let c = pick(&b.bend, step);
                let off = |n: __m256| {
                    _mm256_mul_ps(_mm256_mul_ps(_mm256_xor_ps(n, minus), c), all(g.bend))
                };
                let (mut ox, mut oy) = (off(nx), off(ny));
                if g.swirl > 0.0 {
                    let turn =
                        |at: __m256| _mm256_mul_ps(_mm256_mul_ps(sine(sines, at), all(g.swirl)), d);
                    let a = _mm256_add_ps(
                        _mm256_add_ps(all(v * 0.05), _mm256_mul_ps(u, all(0.013))),
                        all(t * 0.5),
                    );
                    let b = _mm256_sub_ps(
                        _mm256_sub_ps(_mm256_mul_ps(u, all(0.034)), all(v * 0.03)),
                        all(t * 0.4),
                    );
                    (ox, oy) = (_mm256_add_ps(ox, turn(a)), _mm256_add_ps(oy, turn(b)));
                }
                if g.lens {
                    ox = _mm256_sub_ps(ox, _mm256_mul_ps(_mm256_mul_ps(u, all(0.055)), d));
                    oy = _mm256_sub_ps(oy, _mm256_mul_ps(all(v * 0.16), d));
                }
                let inside = |v: __m256, most: usize| {
                    _mm256_min_ps(_mm256_max_ps(v, all(0.0)), all(most as f32 - 1.0))
                };
                let sx = inside(_mm256_add_ps(column, _mm256_mul_ps(ox, s)), b.w);
                let sy = inside(_mm256_add_ps(all(j as f32), _mm256_mul_ps(oy, s)), b.h);
                let place = |v: __m256, from: i32, size: usize| {
                    let v = _mm256_add_epi32(
                        _mm256_set1_epi32(from),
                        _mm256_cvttps_epi32(_mm256_add_ps(v, all(0.5))),
                    );
                    _mm256_min_epi32(_mm256_max_epi32(v, zero), most(size))
                };
                let ay =
                    _mm256_mullo_epi32(place(sy, n.top, art.h), _mm256_set1_epi32(art.w as i32));
                let clear = colours(place(sx, n.left, art.w), ay);
                let part = |v: __m256, size: usize| {
                    let f = _mm256_sub_ps(
                        _mm256_div_ps(_mm256_add_ps(v, all(0.5)), all(n.grain)),
                        all(0.5),
                    );
                    let f = _mm256_max_ps(f, all(0.0));
                    let i = _mm256_min_epi32(
                        _mm256_cvttps_epi32(f),
                        _mm256_set1_epi32(size as i32 - 2),
                    );
                    (i, _mm256_sub_ps(f, _mm256_cvtepi32_ps(i)))
                };
                let ((ix, fx), (iy, fy)) = (part(sx, n.bw), part(sy, n.bh));
                let at =
                    _mm256_add_epi32(_mm256_mullo_epi32(iy, _mm256_set1_epi32(n.bw as i32)), ix);
                let at = _mm256_add_epi32(_mm256_slli_epi32::<1>(at), at);
                let blur = b.blur.as_flattened();
                let frost = _mm256_mul_ps(cl(_mm256_mul_ps(d, all(2.2))), all(0.94));
                let k = _mm256_add_ps(
                    all(0.35),
                    _mm256_mul_ps(all(0.65), cl(_mm256_mul_ps(d, all(1.6)))),
                );
                let mut k = misty(_mm256_min_ps(_mm256_mul_ps(all(n.thick), k), all(0.93)));
                if g.fibre {
                    k = _mm256_mul_ps(k, load(&b.spots.fibre, q));
                }
                rgb = [all(0.0); 3];
                for q in 0..3 {
                    let (up, low) = (&blur[q..], &blur[n.bw * 3 + q..]);
                    let up = mix(pick(up, at), pick(&up[3..], at), fx);
                    let low = mix(pick(low, at), pick(&low[3..], at), fx);
                    rgb[q] = mix(mix(clear[q], mix(up, low, fy), frost), tint[q], k);
                }
                let mut light = n.shine.map(|v| all(v));
                if g.film {
                    let p = _mm256_add_ps(_mm256_mul_ps(u, all(0.012)), all(v * 0.05));
                    let p =
                        _mm256_add_ps(_mm256_add_ps(p, _mm256_mul_ps(c, all(5.0))), all(t * 0.45));
                    let of = |a: f32, b: f32, p: __m256| {
                        _mm256_add_ps(all(a), _mm256_mul_ps(all(b), sine(sines, p)))
                    };
                    light = [
                        of(200.0, 55.0, p),
                        of(200.0, 55.0, _mm256_add_ps(p, all(2.1))),
                        of(215.0, 40.0, _mm256_add_ps(p, all(4.2))),
                    ];
                    let k = _mm256_mul_ps(all(0.2), c);
                    for q in 0..3 {
                        rgb[q] = mix(rgb[q], light[q], k);
                    }
                }
                let lit = _mm256_cmpgt_epi32(_mm256_set1_epi32(FINE as i32), step);
                if _mm256_movemask_epi8(lit) != 0 {
                    let mut band = pick(&b.rim, step);
                    let outside = _mm256_movemask_ps(_mm256_cmp_ps::<_CMP_GT_OQ>(sd, all(0.0)));
                    if outside != 0 {
                        // SAFETY: both have 32 bytes.
                        let sd: [f32; 8] = unsafe { std::mem::transmute(sd) };
                        let steps = eight(step);
                        let bands: [f32; 8] =
                            std::array::from_fn(|i| b.band(sd[i], steps[i] as usize));
                        band = load(&bands, 0);
                    }
                    let lr =
                        _mm256_add_ps(_mm256_mul_ps(nx, all(n.lx)), _mm256_mul_ps(ny, all(n.ly)));
                    let at = _mm256_mul_ps(_mm256_add_ps(lr, all(1.0)), all(FINE as f32 / 2.0));
                    let at = _mm256_min_ps(_mm256_max_ps(at, all(0.0)), all(FINE as f32));
                    let near = _mm256_mul_ps(band, pick(&b.lit, _mm256_cvttps_epi32(at)));
                    let glow = _mm256_mul_ps(_mm256_mul_ps(pick(&b.glow, step), all(0.17)), cl(lr));
                    let k = cl(_mm256_mul_ps(all(g.rim), _mm256_add_ps(near, glow)));
                    let k = _mm256_and_ps(k, _mm256_castsi256_ps(lit));
                    for q in 0..3 {
                        rgb[q] = mix(rgb[q], light[q], k);
                    }
                }
            }
            for q in 0..3 {
                rgb[q] = mix(rgb[q], all(n.plain.0[q]), all(n.plain.1));
            }
            let to = out.px[o..o + 28].as_mut_ptr();
            if let Some(alpha) = alpha {
                let spread = _mm256_setr_epi8(
                    0, 1, 2, -1, 3, 4, 5, -1, 6, 7, 8, -1, 9, 10, 11, -1, 0, 1, 2, -1, 3, 4, 5, -1,
                    6, 7, 8, -1, 9, 10, 11, -1,
                );
                // SAFETY: the slice has 28 bytes.
                let was = unsafe { _mm256_loadu2_m128i(to.add(12).cast(), to.cast()) };
                let was = split(_mm256_shuffle_epi8(was, spread));
                for q in 0..3 {
                    rgb[q] = mix(was[q], rgb[q], alpha);
                }
            }
            let byte = |v: __m256| _mm256_cvttps_epi32(_mm256_add_ps(v, all(0.5)));
            let px = _mm256_or_si256(
                byte(rgb[0]),
                _mm256_or_si256(
                    _mm256_slli_epi32::<8>(byte(rgb[1])),
                    _mm256_slli_epi32::<16>(byte(rgb[2])),
                ),
            );
            let close = _mm256_setr_epi8(
                0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14, -1, -1, -1, -1, 0, 1, 2, 4, 5, 6, 8, 9, 10,
                12, 13, 14, -1, -1, -1, -1,
            );
            let px = _mm256_shuffle_epi8(px, close);
            // SAFETY: 12 bytes from the start and 12 after them, all of them in the slice.
            unsafe {
                _mm_storeu_si128(to.cast(), _mm256_castsi256_si128(px));
                let high = _mm256_extracti128_si256::<1>(px);
                _mm_storel_epi64(to.add(12).cast(), high);
                to.add(20)
                    .cast::<i32>()
                    .write_unaligned(_mm_extract_epi32::<2>(high));
            }
            i += 8;
        }
        i
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Eight pixels at once come out as one by one.
    #[test]
    fn both_ways_blow_the_same_glass() {
        let (w, h) = (700, 260);
        let art = Image {
            w,
            h,
            px: (0..w * h * 3)
                .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8 / 2 + (i / 900 % 120) as u8)
                .collect(),
        };
        for id in rw_themes::THEMES.iter().map(|t| t.0) {
            for (at, plain, light) in [((60, 70), 0.0, 0.0), ((90, 60), 0.4, 0.7)] {
                let now = Moment {
                    t: 7.3,
                    dark: at.0 == 60,
                    field: [20, 30, 40],
                    light: (300.0, 50.0, light),
                    plain: ([9, 200, 90], plain),
                };
                let mut ways = [art.clone(), art.clone()];
                let mut b = Blower::default();
                b.draw(id, &art, &mut ways[0], at, (523, 100), 1.0417, &now);
                b.one_by_one = true;
                b.draw(id, &art, &mut ways[1], at, (523, 100), 1.0417, &now);
                assert!(ways[0].px == ways[1].px, "{id}");
                assert!(ways[0].px != art.px);
            }
        }
    }
}
