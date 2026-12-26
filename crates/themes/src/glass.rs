//! Glass. The original is docs/design/themes/glass.html: one fighting fish in clear water, every veil a sheet of cloth
//! with a fixed amount of dye. The picture is computed in 600 by 300 fine points, as in the page and in its precision
//! (`f64`, stored as `f32`), because the choice of dot sizes and inks hangs on small differences.

use crate::kit::{Pair, cut, hex, unpack};
use crate::{H, Logo, LogoDot, Look, Plate, Rgb, Shape, Theme, W};
use std::{f64::consts::PI, mem::replace};

/// Fine points along a cell, a row and a column.
const SS: usize = 3;
const SW: usize = W * SS;
const SH: usize = H * SS;
/// As the page has it.
#[allow(clippy::approx_constant)]
const TAU: f64 = 6.2831853;
const DEG: f64 = PI / 180.0;

type V3 = [f64; 3];
/// Red, green, blue and one more: where single precision is enough, four at a time are quicker.
type V4 = [f32; 4];

fn cl(v: f64) -> f64 {
    v.clamp(0.0, 1.0)
}

fn sm(a: f64, b: f64, v: f64) -> f64 {
    let k = cl((v - a) / (b - a));
    k * k * (3.0 - 2.0 * k)
}

fn mix(a: f64, b: f64, k: f64) -> f64 {
    a + (b - a) * k
}

/// Without a call into the C library, which `f64::floor` is on plain x86-64. For values that fit an `i32`.
fn floor(v: f64) -> f64 {
    let i = cut(v) as f64;
    if i > v { i - 1.0 } else { i }
}

/// Added to a number, it leaves the nearest whole one in the lowest bits.
const WHOLE: f64 = 6755399441055744.0;

/// The whole number nearest to `v`, halves to the even one; much quicker than a cast. For values that fit an `i32`.
fn near(v: f64) -> usize {
    (v + WHOLE).to_bits() as i32 as usize
}

fn low(a: f64, b: f64) -> f64 {
    if a < b { a } else { b }
}

fn high(a: f64, b: f64) -> f64 {
    if a > b { a } else { b }
}

/// `Math.round`
fn round(v: f64) -> f64 {
    floor(v + 0.5)
}

fn hash(x: i32, y: i32) -> f64 {
    let h = x
        .wrapping_mul(374761393)
        .wrapping_add(y.wrapping_mul(668265263)) as u32;
    let h = (h ^ (h >> 13)).wrapping_mul(1274126177);
    (h ^ (h >> 16)) as f64 / 4294967296.0
}

/// Between the four corners a, b, c, d of a lattice square.
fn blend([a, b, c, d]: [f64; 4], f: f64, g: f64) -> f64 {
    let (u, v) = (f * f * (3.0 - 2.0 * f), g * g * (3.0 - 2.0 * g));
    a + (b - a) * u + (c - a) * v + (a - b - c + d) * u * v
}

fn noise(x: f64, y: f64) -> f64 {
    let (i, j) = (floor(x), floor(y));
    let (f, g, i, j) = (x - i, y - j, i as i32, j as i32);
    blend(
        [
            hash(i, j),
            hash(i + 1, j),
            hash(i, j + 1),
            hash(i + 1, j + 1),
        ],
        f,
        g,
    )
}

/// A smooth line through evenly spaced points, `u` from 0 to 1.
fn curve(p: &[f64], u: f64) -> f64 {
    let n = p.len();
    let u = cl(u) * (n - 1) as f64;
    let i = (n - 2).min(u as i32 as usize);
    let (t, a, b) = (u - i as f64, p[i], p[i + 1]);
    let before = if i > 0 { p[i - 1] } else { 2.0 * a - b };
    let after = if i < n - 2 { p[i + 2] } else { 2.0 * b - a };
    0.5 * (2.0 * a
        + (b - before) * t
        + (2.0 * before - 5.0 * a + 4.0 * b - after) * t * t
        + (3.0 * a - before - 3.0 * b + after) * t * t * t)
}

/// Runs from 0 to 1, rests, and runs back along the same path; everything that moves follows from it.
fn clock(t: f64) -> f64 {
    let ease = |u: f64| {
        let u = cl(u);
        u * u * u * (u * (6.0 * u - 15.0) + 10.0) * 0.3 + 0.7 * (0.5 - 0.5 * (PI * u).cos())
    };
    let t = (t + 4.6).rem_euclid(LOOP); // opens with the veils already unfurling
    let (there, rest, back) = (12.0, 1.2, 11.6);
    if t < there {
        ease(t / there)
    } else if t < there + rest {
        1.0
    } else if t < there + rest + back {
        1.0 - ease((t - there - rest) / back)
    } else {
        0.0
    }
}

const LOOP: f64 = 26.0;

// ---- the body

/// Half heights above and below the spine, from the snout to the root of the tail, in cells.
const TOP: [f64; 15] = [
    2.9, 4.7, 6.2, 7.5, 8.4, 8.7, 9.2, 9.4, 9.3, 8.9, 8.3, 7.6, 6.9, 6.3, 5.9,
];
const BOTTOM: [f64; 15] = [
    4.0, 6.0, 7.9, 9.3, 10.1, 10.3, 10.5, 10.3, 9.8, 9.0, 8.2, 7.4, 6.7, 6.1, 5.8,
];
const LENGTH: f64 = 54.0;

struct Pose {
    tau: f64,
    bloom: f64,
    b1: f64,
    /// Place and direction at 41 points of the spine.
    spine: [[f32; 4]; 41],
    /// Which way the water holds the veils.
    hx: f64,
    hy: f64,
}

impl Pose {
    fn new(s: f64) -> Self {
        let tau = s * 9.6;
        let bloom = mix(0.43, 1.0, s);
        let head = (mix(-2.0, -13.0, sm(0.0, 1.0, s)) + 2.2 * (tau * 0.8).sin()) * DEG;
        let cx = mix(134.0, 148.0, s);
        let cy = mix(47.0, 42.0, sm(0.0, 1.0, s)) + 1.1 * (tau * 0.7 + 1.0).sin();
        let ang = |u: f64| {
            head + (mix(-6.0, -22.0, s) * (u - 0.35)
                + (5.0 + 4.0 * u) * u * (tau * 1.15 - u * 3.4).sin())
                * DEG
        };
        let mut spine = [[0f32; 4]; 41];
        let step = LENGTH / 40.0;
        let (mut x, mut y) = (cx, cy);
        for (i, p) in spine.iter_mut().enumerate().skip(14) {
            let (sin, cos) = ang(i as f64 / 40.0).sin_cos();
            *p = [x as f32, y as f32, cos as f32, sin as f32];
            x -= cos * step;
            y -= sin * step;
        }
        (x, y) = (cx, cy);
        for i in (0..14).rev() {
            let (sin, cos) = ang(i as f64 / 40.0).sin_cos();
            x += cos * step;
            y += sin * step;
            spine[i] = [x as f32, y as f32, cos as f32, sin as f32];
        }
        let back = (spine[40][3] as f64).atan2(spine[40][2] as f64) * 0.45;
        Pose {
            tau,
            bloom,
            b1: sm(0.0, 1.0, bloom),
            spine,
            hx: back.cos(),
            hy: back.sin(),
        }
    }

    fn at(&self, u: f64) -> [f64; 4] {
        let q = u * 40.0;
        let i = 39.min(q as i32 as usize);
        let (k, a, b) = (q - i as f64, self.spine[i], self.spine[i + 1]);
        std::array::from_fn(|c| mix(a[c] as f64, b[c] as f64, k))
    }

    fn on_body(&self, u: f64, v: f64) -> (f64, f64) {
        let [x, y, hx, hy] = self.at(u);
        let w = curve(if v > 0.0 { &TOP } else { &BOTTOM }, u) * v;
        (x + hy * w, y - hx * w)
    }
}

// ---- the veils

/// Size of a veil's texture: around the fan and outwards.
const TA: usize = 1024;
const TR: usize = 64;

struct Cut {
    /// Mesh cells around the fan and outwards.
    na: usize,
    nr: usize,
    /// Rays, seed, depth of the hem, strength of the rays, thickness of the cloth between them.
    rays: [f64; 5],
    /// Where the veil grows from the body, by `a` from 0 to 1.
    root: fn(f64) -> (f64, f64),
    /// Angle from straight behind when open and when shut, in degrees at `a` 0 and 1.
    open: [f64; 2],
    shut: [f64; 2],
    hue: [f64; 2],
    len: &'static [f64],
    hem: f64,
    folds: f64,
    twist: f64,
    fw: f64,
    ph: f64,
    a0: f64,
    a1: f64,
    wave: f64,
    fan: f64,
    drag: f64,
    droop: f64,
    rho: f64,
    reference: f64,
}

/// In the order of painting; the first four lie behind the body.
const BEHIND: usize = 4;
const CUTS: [Cut; 6] = [
    // a pelvic fin, then the dorsal, the anal, the tail
    Cut {
        na: 16,
        nr: 26,
        rays: [3.0, 37.0, 0.05, 0.9, 0.7],
        root: |a| (mix(0.32, 0.36, a), -0.9),
        open: [-88.0, -75.0],
        shut: [-46.0, -32.0],
        hue: [0.1, 0.7],
        len: &[30.0, 30.0, 24.0, 15.0],
        hem: 0.0,
        folds: 0.8,
        twist: -0.5,
        fw: 0.8,
        ph: 1.9,
        a0: 0.03,
        a1: 0.07,
        wave: 0.42,
        fan: 0.22,
        drag: 0.38,
        droop: 0.0,
        rho: 0.9,
        reference: 9.0,
    },
    Cut {
        na: 90,
        nr: 24,
        rays: [12.0, 11.0, 0.08, 1.5, 0.62],
        root: |a| (mix(0.52, 0.93, a), 0.90),
        open: [98.0, 34.0],
        shut: [26.0, 12.0],
        hue: [0.04, 0.92],
        len: &[24.0, 35.0, 44.0, 50.0, 50.0, 45.0],
        hem: 0.05,
        folds: 2.4,
        twist: -0.45,
        fw: 0.7,
        ph: 2.1,
        a0: 0.06,
        a1: 0.11,
        wave: 0.36,
        fan: 0.22,
        drag: 0.66,
        droop: 0.0,
        rho: 0.75,
        reference: 42.0,
    },
    Cut {
        na: 130,
        nr: 26,
        rays: [15.0, 23.0, 0.08, 1.5, 0.62],
        root: |a| (mix(0.345, 0.93, a), -0.90),
        open: [-96.0, -52.0],
        shut: [-30.0, -12.0],
        hue: [0.0, 0.9],
        len: &[24.0, 31.0, 38.0, 43.0, 47.0, 47.0, 45.0],
        hem: 0.05,
        folds: 3.3,
        twist: -0.5,
        fw: 0.66,
        ph: 4.2,
        a0: 0.06,
        a1: 0.105,
        wave: 0.36,
        fan: 0.22,
        drag: 0.50,
        droop: -0.02,
        rho: 0.75,
        reference: 60.0,
    },
    Cut {
        na: 170,
        nr: 30,
        rays: [19.0, 3.0, 0.075, 1.5, 0.62],
        root: |a| (0.80 + 0.05 * (a * PI).sin(), mix(0.90, -0.90, a)),
        open: [104.0, -84.0],
        shut: [19.0, -15.0],
        hue: [0.0, 1.0],
        len: &[54.0, 64.0, 75.0, 91.0, 113.0, 103.0, 76.0, 55.0, 42.0],
        hem: 0.045,
        folds: 4.2,
        twist: -0.55,
        fw: 0.62,
        ph: 0.4,
        a0: 0.06,
        a1: 0.115,
        wave: 0.27,
        fan: 0.5,
        drag: 0.62,
        droop: -0.02,
        rho: 0.98,
        reference: 95.0,
    },
    // before the body: the other pelvic fin and the pectoral
    Cut {
        na: 16,
        nr: 26,
        rays: [3.0, 31.0, 0.05, 0.9, 0.7],
        root: |a| (mix(0.30, 0.34, a), -0.93),
        open: [-103.0, -90.0],
        shut: [-60.0, -44.0],
        hue: [0.1, 0.8],
        len: &[37.0, 36.0, 27.0, 17.0],
        hem: 0.0,
        folds: 0.8,
        twist: -0.5,
        fw: 0.8,
        ph: 1.0,
        a0: 0.03,
        a1: 0.07,
        wave: 0.42,
        fan: 0.22,
        drag: 0.38,
        droop: 0.0,
        rho: 1.1,
        reference: 9.0,
    },
    Cut {
        na: 26,
        nr: 14,
        rays: [8.0, 51.0, 0.10, 0.9, 0.55],
        root: |a| (0.32 + 0.015 * a, mix(-0.02, -0.42, a)),
        open: [2.0, -46.0],
        shut: [-6.0, -34.0],
        hue: [0.42, 0.45],
        len: &[14.0, 18.0, 18.0, 14.0, 9.0],
        hem: 0.0,
        folds: 1.2,
        twist: -0.3,
        fw: 2.1,
        ph: 0.0,
        a0: 0.05,
        a1: 0.08,
        wave: 0.75,
        fan: 0.22,
        drag: 0.1,
        droop: 0.0,
        rho: 0.30,
        reference: 14.0,
    },
];

/// The cloth: rays that split twice on their way out, a thin skin between them, a scalloped hem.
fn cloth([n, seed, edge, line, memb]: [f64; 5]) -> Vec<f32> {
    let outwards: Vec<[f64; 5]> = (0..TR)
        .map(|r| {
            let r = (r as f64 + 0.5) / TR as f64;
            let (s1, s2) = (sm(0.26, 0.55, r) * 0.25, sm(0.60, 0.90, r) * 0.125);
            let w = mix(0.14, 0.065, sm(0.0, 0.8, r));
            [r, s1, s2, w, memb * (1.0 - 0.62 * sm(0.3, 1.0, r))]
        })
        .collect();
    let mut out = Vec::with_capacity(TA * TR);
    for a in 0..TA {
        let around = (a as f64 + 0.5) / TA as f64;
        let q = around * n;
        let f = q - floor(q);
        let e = 1.0
            - edge * (0.6 * (1.0 - (q * PI).sin().abs()) + 0.55 * (1.0 - (q * TAU).sin().abs()))
            - 0.07 * noise(around * n * 0.45, seed);
        for &[r, s1, s2, w, skin] in &outwards {
            let mut d = 1f64;
            for m in [-1.0, 1.0] {
                for n in [-1.0, 1.0] {
                    d = d.min((f - 0.5 - m * s1 - n * s2).abs());
                }
            }
            let ray = (-d * d / (w * w)).exp();
            let v = sm(e, e - 0.045, r)
                * (skin + line * ray * (1.0 - 0.62 * r) + 0.16 * sm(e - 0.06, e - 0.03, r));
            out.push(v as f32);
        }
    }
    out
}

#[derive(Clone, Copy, Default)]
struct Knot {
    x: f32,
    y: f32,
    /// Thickness, and how the cloth stands to the light.
    d: f32,
    s: f32,
}

/// Thickness, colour and folds of the cloth in every fine point.
type Layer = Vec<[f32; 3]>;

/// First and last fine point in use in every fine row, end excluded.
type Extent = [(u32, u32); SH];

struct Veil {
    cut: &'static Cut,
    cloth: Vec<f32>,
    mesh: Vec<Knot>,
    outwards: Vec<Outwards>,
}

/// Sine and cosine.
type Turn = (f64, f64);

fn sum(a: Turn, b: Turn) -> Turn {
    (a.0 * b.1 + a.1 * b.0, a.1 * b.1 - a.0 * b.0)
}

/// What all points of the mesh at one distance from the body share: first what stays, then what follows the pose.
#[derive(Clone, Default)]
struct Outwards {
    grow: f64,
    psi: Turn,
    light: Turn,
    roll: Turn,
    b: f64,
    amp: f64,
    swell: f64,
    shine: f64,
}

struct Corner {
    k: Knot,
    a: f64,
    r: f64,
}

impl Veil {
    fn new(cut: &'static Cut) -> Self {
        Veil {
            cut,
            cloth: cloth(cut.rays),
            mesh: vec![Knot::default(); (cut.na + 1) * (cut.nr + 1)],
            outwards: (0..=cut.nr)
                .map(|j| {
                    let r = j as f64 / cut.nr as f64;
                    let psi = TAU * cut.twist * r;
                    Outwards {
                        grow: r.powf(1.1),
                        psi: psi.sin_cos(),
                        light: (psi + 0.5 + 0.9 * r).sin_cos(),
                        roll: (TAU * 0.62 * r).sin_cos(),
                        ..Outwards::default()
                    }
                })
                .collect(),
        }
    }

    fn hang(&mut self, pose: &Pose) {
        let f = self.cut;
        let (na, nr, n, ss) = (f.na, f.nr, f.nr + 1, SS as f64);
        let (b1, tau) = (pose.b1, pose.tau);
        let (fold, swell) = (mix(0.4, 1.0, b1), mix(1.7, 1.0, b1) * f.wave);
        for (j, o) in self.outwards.iter_mut().enumerate() {
            let r = j as f64 / nr as f64;
            o.b = sm(0.0, 1.0, pose.bloom * 1.35 - 0.35 * r);
            o.amp = mix(f.a0, f.a1, o.b) * o.grow;
            o.swell = swell * (0.25 + 0.75 * r) * r;
            o.shine = (r * 2.2).min(1.0) * mix(0.6, 1.0, o.b);
        }
        for i in 0..=na {
            let a = i as f64 / na as f64;
            let (u, v) = (f.root)(a);
            let (mut x, mut y) = pose.on_body(u, v);
            // the angles are sums of one part around and one part outwards, so few sines are needed
            let around = TAU * f.folds * a - tau * f.fw + f.ph;
            let psi = around.sin_cos();
            let roll = (TAU * f.fan * a - tau * 0.92 + f.ph * 0.7).sin_cos();
            let len = curve(f.len, a)
                * (1.0 - 0.22 * (-a.min(1.0 - a) * 22.0).exp())
                * mix(0.92, 1.0, b1)
                * (1.0 + f.hem * fold * (around + TAU * f.twist).cos());
            let p0 = mix(f.open[0], f.open[1], a) * DEG;
            let pg = mix(f.shut[0], f.shut[1], a) * DEG;
            for (j, o) in self.outwards.iter().enumerate() {
                let r = j as f64 / nr as f64;
                let phi = mix(pg, p0, o.b) * (1.0 - f.drag * r)
                    + f.droop * r * r
                    + o.amp * sum(psi, o.psi).0
                    + o.swell * sum(roll, o.roll).0;
                let reached = if y > 79.0 {
                    79.0 + 15.0 * ((y - 79.0) / 15.0).tanh()
                } else if y < 17.0 {
                    17.0 - 13.0 * ((17.0 - y) / 13.0).tanh()
                } else {
                    y
                };
                self.mesh[i * n + j] = Knot {
                    x: (x * ss) as f32,
                    y: (reached * ss) as f32,
                    d: 0.0,
                    s: (sum(psi, o.light).1 * o.shine) as f32,
                };
                let (sin, cos) = phi.sin_cos();
                x += (-pose.hx * cos + pose.hy * sin) * len / nr as f64;
                y += (-pose.hy * cos - pose.hx * sin) * len / nr as f64;
            }
        }
        // the dye of each strip, spread over the width it now has
        for i in 0..=na {
            for j in 0..=nr {
                let at = |i: usize, j: usize| {
                    let k = &self.mesh[i * n + j];
                    (k.x as f64, k.y as f64)
                };
                let (p, q) = (at(i.saturating_sub(1), j), at(na.min(i + 1), j));
                let (k, l) = (at(i, j.saturating_sub(1)), at(i, nr.min(j + 1)));
                let (ax, ay, bx, by) = (q.0 - p.0, q.1 - p.1, l.0 - k.0, l.1 - k.1);
                let m = (bx * bx + by * by).sqrt();
                let m = if m == 0.0 { 1.0 } else { m };
                let strips = if i > 0 && i < na { 2.0 } else { 1.0 };
                let width = (ax * by - ay * bx).abs() / m / ss / (strips / na as f64);
                let thick = f.reference / (width + f.reference * 0.12);
                // below this the root is under 0.8
                let thick = if thick < 0.69 { 0.8 } else { thick.powf(0.62) };
                self.mesh[i * n + j].d = (f.rho * thick.max(0.8)) as f32;
            }
        }
    }

    fn lay(&self, layer: &mut Layer, extent: &mut Extent) {
        let (na, nr, n) = (self.cut.na, self.cut.nr, self.cut.nr + 1);
        for i in 0..na {
            for j in 0..nr {
                let corner = |i: usize, j: usize| Corner {
                    k: self.mesh[i * n + j],
                    a: i as f64 / na as f64,
                    r: j as f64 / nr as f64,
                };
                let (q, p1) = (corner(i + 1, j), corner(i, j + 1));
                self.triangle(&corner(i, j), &q, &p1, layer, extent);
                self.triangle(&q, &corner(i + 1, j + 1), &p1, layer, extent);
            }
        }
    }

    fn triangle(&self, a: &Corner, b: &Corner, c: &Corner, layer: &mut Layer, extent: &mut Extent) {
        let xy = |k: &Knot| (k.x as f64, k.y as f64);
        let ((x0, y0), (x1, y1), (x2, y2)) = (xy(&a.k), xy(&b.k), xy(&c.k));
        let det = (x1 - x0) * (y2 - y0) - (x2 - x0) * (y1 - y0);
        if det < 1e-5 && det > -1e-5 {
            return;
        }
        // the first fine point behind a place, whose middle is half a point further
        let first = |v: f64, end: usize| near(low(high(v, 0.0), end as f64));
        let top = first(low(low(y0, y1), y2), SH);
        let bottom = first(high(high(y0, y1), y2), SH);
        if top >= bottom {
            return;
        }
        let part = 1.0 / det;
        let (vx, vy) = ((y2 - y0) * part, -(x2 - x0) * part);
        let (wx, wy) = (-(y1 - y0) * part, (x1 - x0) * part);
        // the sides, as the column where each crosses a row: at most two bound the triangle on the left, two on the right
        let mut sides = [[(-1e9, 0.0); 2], [(1e9, 0.0); 2]];
        for (inwards, x, y, dx, dy) in [
            (vx, x0, y0, x2 - x0, y2 - y0),
            (wx, x0, y0, x1 - x0, y1 - y0),
            (-(vx + wx), x1, y1, x2 - x1, y2 - y1),
        ] {
            if dy == 0.0 {
                continue;
            }
            let slope = dx / dy;
            let line = (x - y * slope, slope);
            let side = &mut sides[(inwards <= 0.0) as usize];
            side[1] = side[0];
            side[0] = line;
        }
        let [left, right] = sides;
        // everything is linear in v and w
        let slopes = |a: f64, b: f64, c: f64| (a, b - a, c - a);
        let (d0, d1, d2) = slopes(a.k.d as f64, b.k.d as f64, c.k.d as f64);
        let (h0, h1, h2) = slopes(a.k.s as f64, b.k.s as f64, c.k.s as f64);
        let (_, r1, r2) = slopes(a.r, b.r, c.r);
        let (_, a1, a2) = slopes(a.a, b.a, c.a);
        let [ha, hb] = self.cut.hue;
        let places = [Pair::new(a.a, a.r), Pair::new(a1, r1), Pair::new(a2, r2)];
        let dyes = [Pair::new(d0, h0), Pair::new(d1, h1), Pair::new(d2, h2)];
        let (many, half, none) = (
            Pair::new(TA as f64, TR as f64),
            Pair::new(0.5, 0.5),
            Pair::new(0.0, 0.0),
        );
        let (whole, step) = (Pair::new(WHOLE, WHOLE), Pair::new(vx, wx));
        for y in top..bottom {
            let mid = y as f64 + 0.5;
            let at = |(x, slope): (f64, f64)| x + slope * mid;
            let begin = first(high(at(left[0]), at(left[1])), SW);
            let end = first(low(at(right[0]), at(right[1])), SW);
            if begin >= end {
                continue;
            }
            widen(&mut extent[y], begin, end);
            let (px, py) = (begin as f64 + 0.5 - x0, mid - y0);
            let mut at = Pair::new(px * vx + py * vy, px * wx + py * wy);
            for p in &mut layer[y * SW + begin..y * SW + end] {
                let (v, w) = at.apart();
                let on = |s: &[Pair; 3]| s[0].add(s[1].mul(v)).add(s[2].mul(w));
                let place = on(&places);
                // the same as `near(high(v, 0.0))` for both
                let [k, j] = place
                    .mul(many)
                    .sub(half)
                    .max(none)
                    .add(whole)
                    .get()
                    .map(|v| v.to_bits() as i32 as usize);
                let k = self.cloth[(TA - 1).min(k) * TR + (TR - 1).min(j)];
                // a hole adds nothing
                let [d, h] = on(&dyes).get();
                let d = k as f64 * d;
                p[0] += d as f32;
                p[1] += (d * (ha + hb * place.get()[1])) as f32;
                p[2] += (d * h) as f32;
                at = at.add(step);
            }
        }
    }
}

fn widen(e: &mut (u32, u32), begin: usize, end: usize) {
    e.0 = e.0.min(begin as u32);
    e.1 = e.1.max(end as u32);
}

/// Lays the body coordinates `u` along and `v` across the spine over the fine points; `u` stays below 0 outside.
fn body(pose: &Pose, skin: &mut [[f32; 2]], extent: &mut Extent) {
    let blunt = |u: f64| {
        let k = 1.0 - (u / 0.085).min(1.0);
        (1.0 - k * k).sqrt()
    };
    let mut last: Option<[[f64; 4]; 2]> = None;
    for i in 0..=80 {
        let q = i as f64 / 80.0;
        let u = q * (0.45 + 0.55 * q);
        let ([x, y, hx, hy], e, ss) = (pose.at(u), blunt(u), SS as f64);
        let (t, b) = (curve(&TOP, u) * e, curve(&BOTTOM, u) * e);
        let now = [
            [(x + hy * t) * ss, (y - hx * t) * ss, u, 1.0],
            [(x - hy * b) * ss, (y + hx * b) * ss, u, -1.0],
        ];
        if let Some(old) = last {
            scale(old[0], old[1], now[0], skin, extent);
            scale(old[1], now[1], now[0], skin, extent);
        }
        last = Some(now);
    }
}

fn scale(a: [f64; 4], b: [f64; 4], c: [f64; 4], skin: &mut [[f32; 2]], extent: &mut Extent) {
    let ([x0, y0, u0, v0], [x1, y1, u1, v1], [x2, y2, u2, v2]) = (a, b, c);
    let det = (x1 - x0) * (y2 - y0) - (x2 - x0) * (y1 - y0);
    if det.abs() < 1e-6 {
        return;
    }
    let from = |a: f64, b: f64, c: f64| (a.min(b).min(c) - 0.5).ceil().max(0.0) as usize;
    let to = |a: f64, b: f64, c: f64, n: usize| (a.max(b).max(c) - 0.5).min((n - 1) as f64);
    let (right, below) = (to(x0, x1, x2, SW), to(y0, y1, y2, SH));
    for iy in (from(y0, y1, y2)..).take_while(|&y| y as f64 <= below) {
        for ix in (from(x0, x1, x2)..).take_while(|&x| x as f64 <= right) {
            let (x, y) = (ix as f64 + 0.5 - x0, iy as f64 + 0.5 - y0);
            let v = (x * (y2 - y0) - (x2 - x0) * y) / det;
            let w = ((x1 - x0) * y - x * (y1 - y0)) / det;
            if v < -1e-4 || w < -1e-4 || v + w > 1.0001 {
                continue;
            }
            skin[iy * SW + ix] = [
                (u0 + (u1 - u0) * v + (u2 - u0) * w) as f32,
                (v0 + (v1 - v0) * v + (v2 - v0) * w) as f32,
            ];
            widen(&mut extent[iy], ix, ix + 1);
        }
    }
}

// ---- light

const NH: usize = 24;
const ND: usize = 96;
const DEEPEST: f64 = 6.0;

struct Inks {
    dark: bool,
    plate: Rgb,
    water: [V4; 8],
    skin: [V3; 5],
    /// Colour and cover of the cloth by hue and thickness.
    dye: Vec<V4>,
    fade: Fade,
    /// The first eight are the water.
    palette: [V4; 32],
    /// The water's inks again, by channel.
    clear: [[f32; 8]; 3],
    print: [Rgb; 32],
    /// The nearest ink of a colour in 32 steps a channel.
    nearest: Vec<u8>,
}

/// `exp(-v)` for `v` from 0, from a table and the first terms of the series: right to nine places.
struct Fade([f64; 1280]);

impl Fade {
    fn at(&self, v: f64) -> f64 {
        let i = (v * 32.0) as i32 as usize;
        if i >= 1280 {
            return 0.0;
        }
        let x = i as f64 / 32.0 - v;
        self.0[i] * (1.0 + x * (1.0 + x * (0.5 + x * (1.0 / 6.0 + x * (1.0 / 24.0)))))
    }
}

fn unit(c: u32) -> V3 {
    hex(c).map(|v| v as f64 / 255.0)
}

fn four([r, g, b]: V3) -> V4 {
    [r as f32, g as f32, b as f32, 0.0]
}

fn blend4(a: V4, b: V4, k: f32) -> V4 {
    std::array::from_fn(|c| a[c] + (b[c] - a[c]) * k)
}

/// Along a list of colours, `v` from 0 to 1.
fn ramp<const N: usize>(list: &[V3; N], v: f64) -> V3 {
    let q = cl(v) * (N - 1) as f64;
    let i = (N - 2).min(q as i32 as usize);
    let k = q - i as f64;
    std::array::from_fn(|c| mix(list[i][c], list[i + 1][c], k))
}

fn closest(inks: &[V3], [r, g, b]: V3) -> u8 {
    let (mut best, mut at) = (1e9, 0);
    for (i, p) in inks.iter().enumerate() {
        let (r, g, b) = (p[0] - r, p[1] - g, p[2] - b);
        let d = 2.0 * (r * r) + 3.0 * (g * g) + 2.0 * (b * b);
        at = if d < best { i } else { at };
        best = if d < best { d } else { best };
    }
    at as u8
}

const DARK: [u32; 32] = [
    0x062a33, 0x0a3d47, 0x10555d, 0x1a7276, 0x2f9492, 0x5bb8b1, 0x97d9cf, 0xd6f6ea, // water
    0x4a22a8, 0x8d1c9c, 0xd3176a, 0xf8344f, 0xff7350, 0xffc67c, // veils
    0xff4a94, 0xb01a4e, 0xff6f7e, 0xffb3a4, 0xffe9cf, 0x8a35c4, 0x2a1c66, 0x4531b4, 0x7257e0,
    0x7cc4e4, 0xf4fdff, 0x0a0f20, 0x3a0d4a, 0xb524a4, 0xffb070, 0xff6a50, 0xd4356a, 0x5c1030,
];
const LIGHT: [u32; 32] = [
    0x0c4a55, 0x12636b, 0x1b7f84, 0x35a09f, 0x62bcb6, 0x94d3ca, 0xbfe6dc, 0xe0f3ec, // water
    0x3c1a8a, 0x7d168c, 0xbf125c, 0xe82c48, 0xf8704a, 0xfdbb68, // veils
    0xf2438a, 0xa3123f, 0xff7d80, 0xffb9a8, 0xffe2c4, 0x7d3ab8, 0x231a5c, 0x43309a, 0x7a5cd0,
    0x7dbfe0, 0xffffff, 0x0a0f20, 0x360e48, 0x9c1f98, 0xfa9a58, 0xe85a40, 0xb8285c, 0x4c0e2c,
];

impl Inks {
    fn new(dark: bool) -> Self {
        let print = if dark { DARK } else { LIGHT };
        let palette = print.map(unit);
        let veil: [V3; 6] = std::array::from_fn(|i| palette[8 + i]);
        let mut dye = Vec::with_capacity(NH * ND);
        for h in 0..NH {
            for d in 0..ND {
                let den = d as f64 / (ND - 1) as f64 * DEEPEST;
                let r = h as f64 / (NH - 1) as f64;
                // near the root and in thick folds violet and ruby, out at the thin hem amber
                let p = 0.03 + 1.02 * r.powf(1.28) - 0.13 * (den - 1.3).max(0.0);
                let deep = (-(if dark { 0.11 } else { 0.09 }) * (den - 1.2).max(0.0)).exp();
                let [r, g, b] = ramp(&veil, p).map(|v| (v * deep) as f32);
                let cover = 1.0 - (-den * if dark { 1.35 } else { 1.45 }).exp();
                dye.push([r, g, b, cover as f32]);
            }
        }
        let step = |v: usize| (v & 31) as f64 / 31.0;
        Inks {
            dark,
            plate: hex(if dark { 0x04161c } else { 0xe6f4ef }),
            water: std::array::from_fn(|i| four(palette[i])),
            skin: if dark {
                [0x1c1250, 0x35209a, 0x5a35d0, 0x5c8cf0, 0xc9f4ff]
            } else {
                [0x231668, 0x2f1f90, 0x4c2fbe, 0x4f86e0, 0xc4f1fb]
            }
            .map(unit),
            dye,
            fade: Fade(std::array::from_fn(|i| (-(i as f64) / 32.0).exp())),
            palette: palette.map(four),
            clear: std::array::from_fn(|c| std::array::from_fn(|i| palette[i][c] as f32)),
            print: print.map(hex),
            nearest: (0..1 << 15)
                .map(|k| closest(&palette, [step(k >> 10), step(k >> 5), step(k)]))
                .collect(),
        }
    }

    fn pick(&self, ink: V4) -> usize {
        let q = ink.map(|v| (v * 31.0 + 0.5).clamp(0.0, 31.0) as i32 as usize);
        self.nearest[q[0] << 10 | q[1] << 5 | q[2]] as usize
    }

    /// The nearest of the water's inks, not rounded first.
    fn pick_water(&self, ink: V4) -> usize {
        let [r, g, b] = &self.clear;
        let far: [f32; 8] = std::array::from_fn(|i| {
            let (r, g, b) = (r[i] - ink[0], g[i] - ink[1], b[i] - ink[2]);
            2.0 * (r * r) + 3.0 * (g * g) + 2.0 * (b * b)
        });
        let nearer = |a: usize, b: usize| if far[b] < far[a] { b } else { a };
        let half = |i: usize| nearer(nearer(i, i + 1), nearer(i + 2, i + 3));
        nearer(half(0), half(4))
    }

    /// Along the colours of the water.
    fn depth(&self, light: f32) -> V4 {
        let q = light.clamp(0.0, 1.0) * 7.0;
        let i = 6.min(q as i32 as usize);
        blend4(self.water[i], self.water[i + 1], q - i as f32)
    }

    /// Lays cloth over a colour and says how much it covers.
    fn over(&self, under: V4, [d, u, s]: [f32; 3], lit: f32) -> (V4, f32) {
        if d <= 0.01 {
            return (under, 0.0);
        }
        const HUES: f32 = (NH - 1) as f32;
        const DEPTHS: f32 = ((ND - 1) as f64 / DEEPEST) as f32;
        const SHINE: V4 = [0.26, 0.26 * 0.8, 0.26 * 0.75, 0.0];
        let part = 1.0 / d;
        let h = (u * part * HUES + 0.5) as i32 as usize;
        let i = (d * DEPTHS + 0.5) as i32 as usize;
        let dye = self.dye[h.min(NH - 1) * ND + i.min(ND - 1)];
        let (a, e) = (dye[3], s * part);
        let fold = match (self.dark, e < 0.0) {
            (true, _) => 0.34,
            (_, true) => 0.20,
            _ => 0.30,
        };
        let l = lit * (1.0 + fold * e);
        let z = (e - 0.3).max(0.0);
        // thin cloth glows: light scattered in it is added to the light that passes
        let q = a * (1.0 + (if self.dark { 1.25 } else { 0.95 }) * (1.0 - a));
        let b = (1.0 - a) * (1.0 - 0.7 * a);
        let over = |c: usize| under[c] * b + (dye[c] * l + z * SHINE[c]) * q;
        (std::array::from_fn(over), a)
    }

    /// The skin of the body.
    fn shade(&self, u: f64, v: f64) -> V3 {
        let two = |v: f64| v * v;
        let lz = (1.0 - v * v * 0.92).sqrt();
        let mut l = 0.06 + 0.56 * (v * 0.72 + lz * 0.36).max(0.0);
        let gill = 0.285 - 0.075 * v * v;
        if u > gill {
            // scales behind the gill: offset rows, each with a bright crescent
            let row = floor(v * 3.0 + 20.0);
            let f = u * 17.0 + (row as i32 & 1) as f64 * 0.5;
            let (p, q) = (f - floor(f) - 0.5, v * 3.0 + 20.0 - row - 0.5);
            l += 0.55
                * self.fade.at(two((p * p + q * q).sqrt() - 0.42) * 42.0)
                * (if p > 0.0 { 1.0 } else { 0.2 })
                * (1.0 - v * v)
                * sm(1.0, 0.8, u);
        } else {
            l = l * (if self.dark { 0.92 } else { 1.05 })
                + (if self.dark { 0.0 } else { 0.10 })
                + 0.10 * self.fade.at(two(u - 0.15) * 260.0 + two(v - 0.15) * 4.0);
        }
        let gd = (u - gill) * LENGTH;
        if v > -0.8 && v < 0.62 && gd.abs() < 10.0 {
            // the gill cover and its lit rim
            l += -0.34 * self.fade.at(gd * gd * 0.9)
                + 0.22 * self.fade.at(two(gd + 1.9) * 0.7) * (1.0 - v * v);
        }
        if u < 0.075 {
            // a small mouth, turned up
            let md = (v - 0.02 + u * 3.2) * 3.4;
            l -= 0.6 * self.fade.at(md * md * 1.6);
        }
        l += 0.42 * sm(0.70, 0.97, v) * sm(0.03, 0.2, u) * sm(1.0, 0.8, u);
        let [r, g, b] = ramp(&self.skin, l);
        let m = sm(-0.15, -1.0, v);
        [
            r + m * (0.42 - r * 0.4),
            g + m * 0.03,
            b + m * (0.30 - b * 0.35),
        ]
    }
}

// ---- water

/// Left, start, radius and speed of each bubble.
const BUBBLES: [[f64; 4]; 11] = [
    [173.0, 97.0, 3.7, 5.0],
    [176.0, 109.0, 2.7, 4.4],
    [165.0, 113.0, 1.9, 3.9],
    [187.0, 84.0, 2.9, 4.6],
    [181.0, 74.0, 1.8, 3.8],
    [191.0, 124.0, 3.4, 4.9],
    [173.0, 132.0, 2.2, 4.1],
    [185.0, 59.0, 2.5, 4.7],
    [190.0, 43.0, 1.6, 3.6],
    [11.0, 115.0, 2.9, 3.9],
    [18.0, 103.0, 1.8, 3.3],
];

/// `noise` along one line, halfway between two rows of its lattice.
struct Line([[f64; 2]; 64]);

impl Line {
    fn new(row: i32) -> Self {
        Line(std::array::from_fn(|i| {
            let i = i as i32 - 32;
            [hash(i, row), hash(i, row + 1)]
        }))
    }

    fn at(&self, x: f64) -> f64 {
        let i = floor(x);
        let k = (i as i32 + 32) as usize;
        let ([a, c], [b, d]) = (self.0[k], self.0[k + 1]);
        blend([a, b, c, d], x - i, 0.5)
    }
}

struct Water {
    /// What does not move: the light from above by cell, the strength of the rays by column.
    base: Vec<f64>,
    beam: Vec<f64>,
    broad: Line,
    fine: Line,
    light: Vec<f32>,
    bubble: Vec<bool>,
}

impl Water {
    fn new() -> Self {
        let across = |x: usize| x as f64 / W as f64 - 0.48;
        Water {
            base: (0..W * H)
                .map(|c| {
                    let y = (c / W) as f64 / H as f64;
                    let g = (across(c % W) * 0.95).hypot((y + 0.10) * 0.95);
                    1.04 - g.powf(0.85)
                })
                .collect(),
            beam: (0..W)
                .map(|x| mix(1.25, 0.85, sm(0.12, 0.45, across(x).abs())))
                .collect(),
            broad: Line::new(2),
            fine: Line::new(7),
            light: vec![0.0; W * H],
            bubble: vec![false; W * H],
        }
    }

    fn flow(&mut self, tau: f64, dark: bool) {
        // the deep never goes quite dark
        let soft = |v: f64| {
            if v > 0.34 {
                v
            } else {
                0.07 + 0.27 * ((v - 0.34) / 0.27).exp()
            }
        };
        for y in 0..H {
            let fade = 1.0 - 0.35 * (y as f64 / H as f64);
            for x in 0..W {
                let an = (x as f64 - 96.0) / (y as f64 + 70.0);
                let sh = self.broad.at(an * 6.0 + 3.0 + tau * 0.05) * 0.65
                    + self.fine.at(an * 13.0 - tau * 0.09) * 0.35;
                let ray = (sh - 0.47) * fade * self.beam[x];
                let v = soft(self.base[y * W + x] + ray + 0.02);
                // the page raises to 1.25
                self.light[y * W + x] = if dark {
                    cl(0.03 + 0.66 * (v * v.sqrt().sqrt()))
                } else {
                    cl(0.27 + 0.75 * v)
                } as f32;
            }
        }
    }

    /// They climb while time runs forward and sink again when it turns.
    fn bubbles(&mut self, tau: f64, dark: bool) {
        self.bubble.fill(false);
        for [x0, y0, r, speed] in BUBBLES {
            let y = y0 - speed * tau;
            let x = x0 + 1.5 * (y * 0.11 + x0).sin();
            let span = |v: f64, n: usize| {
                let end = (v + r + 1.0).ceil().min((n - 1) as f64);
                (v - r - 1.0).floor().max(0.0) as i32..=end as i32
            };
            if y + r + 1.0 <= -1.0 {
                continue;
            }
            for j in span(y, H) {
                for i in span(x, W) {
                    let (dx, dy) = ((i as f64 + 0.5 - x) / r, (j as f64 + 0.5 - y) / r);
                    let d = dx.hypot(dy);
                    let inside = cl((1.0 - d) * r + 0.6);
                    if inside == 0.0 {
                        continue;
                    }
                    // a thin bright skin, brightest above, a clear middle, a window of light at the shoulder
                    let rim = cl(1.15 - ((d - 0.86) * r).abs() * 1.05);
                    let up = 0.5 - 0.5 * (dx * 0.5 + dy * 0.86) / d.max(0.3);
                    let window = cl(1.25 - (dx + 0.36).hypot(dy + 0.40) * r * 0.8);
                    let o = j as usize * W + i as usize;
                    let shine = if dark {
                        0.22 + 0.36 * up
                    } else {
                        0.30 + 0.45 * up
                    };
                    let v = cl(self.light[o] as f64 - 0.10 * inside * (1.0 - rim)
                        + rim * shine
                        + window * 0.8);
                    self.light[o] = v as f32;
                    self.bubble[o] = true;
                }
            }
        }
    }
}

// ---- print

/// Each cell gets a dot of one of five sizes.
const SIZES: [f32; 5] = [0.0, 0.22, 0.32, 0.42, 0.53];

/// The same as they come out: the page counts sixteen points to a pixel, which makes a disc slightly smaller than its
/// radius says. These have the area that it really prints at the size of the original.
const PRINTED: [f32; 5] = [0.0, 0.2185, 0.3141, 0.4146, 0.5262];

/// How far each cell's threshold lies from the middle.
fn bayer(x: usize, y: usize) -> f32 {
    const OFF: [f32; 16] = {
        let order = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];
        let (mut out, mut i) = ([0.0; 16], 0);
        while i < 16 {
            out[i] = (order[i] as f32 + 0.5) / 16.0 - 0.5;
            i += 1;
        }
        out
    };
    OFF[(y & 3) * 4 + (x & 3)]
}

/// How much of its ground a dot of this tone hides, a little too much on purpose.
fn hides(tone: f32) -> f32 {
    const AREA: [f32; 5] = {
        let (mut out, mut i) = ([0.0; 5], 0);
        while i < 5 {
            out[i] = PI as f32 * SIZES[i] * SIZES[i];
            i += 1;
        }
        out
    };
    let i = 3.min(tone as i32 as usize);
    ((AREA[i] + (AREA[i + 1] - AREA[i]) * (tone - i as f32)) * 1.15).max(0.10)
}

/// Where there is no body.
const BARE: [f32; 2] = [-1.0, 0.0];

pub struct Port {
    inks: [Inks; 2],
    veils: Vec<Veil>,
    back: Layer,
    front: Layer,
    skin: Vec<[f32; 2]>,
    extent: Extent,
    water: Water,
    /// Colour of each cell, and how much of it is fish.
    out: Vec<V4>,
    /// Column, row and size of the dots of the name.
    letters: Vec<(f64, f64, f64)>,
}

impl Port {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        let raw = unpack(include_bytes!("../assets/glass-logo.z"));
        let n = raw.len() / 4;
        Port {
            inks: [Inks::new(false), Inks::new(true)],
            veils: CUTS.iter().map(Veil::new).collect(),
            back: vec![[0.0; 3]; SW * SH],
            front: vec![[0.0; 3]; SW * SH],
            skin: vec![BARE; SW * SH],
            extent: [(SW as u32, 0); SH],
            water: Water::new(),
            out: vec![[0.0; 4]; W * H],
            letters: (0..n)
                .map(|i| {
                    let share = u16::from_le_bytes([raw[2 * n + i], raw[3 * n + i]]);
                    (
                        raw[i] as f64,
                        raw[n + i] as f64 - 24.0,
                        share as f64 / 6375.0,
                    )
                })
                .collect(),
        }
    }

    fn render(&mut self, dark: bool, pose: &Pose) {
        self.extent = [(SW as u32, 0); SH];
        for (i, veil) in self.veils.iter_mut().enumerate() {
            veil.hang(pose);
            let layer = if i < BEHIND {
                &mut self.back
            } else {
                &mut self.front
            };
            veil.lay(layer, &mut self.extent);
        }
        body(pose, &mut self.skin, &mut self.extent);
        self.water.flow(pose.tau, dark);
        self.water.bubbles(pose.tau, dark);

        let inks = &self.inks[dark as usize];
        for y in 0..H {
            let rows = &self.extent[y * SS..(y + 1) * SS];
            let begin = rows.iter().map(|e| e.0 as usize).min().unwrap_or(0) / SS;
            let end = rows.iter().map(|e| e.1 as usize).max().unwrap_or(0);
            for x in 0..W {
                let c = y * W + x;
                let light = self.water.light[c];
                let water = inks.depth(light);
                if x < begin || x * SS >= end {
                    self.out[c] = water;
                    continue;
                }
                let lit = if dark {
                    0.66 + 0.80 * light
                } else {
                    0.84 + 0.26 * light
                };
                // the fourth place gathers how much is fish
                let mut sum = [0.0; 4];
                for j in 0..SS {
                    let from = (y * SS + j) * SW + x * SS;
                    for k in from..from + SS {
                        let (mut ink, [u, v]) = (water, replace(&mut self.skin[k], BARE));
                        let back = replace(&mut self.back[k], [0.0; 3]);
                        let front = replace(&mut self.front[k], [0.0; 3]);
                        if u >= 0.0 || back[0] > 0.01 || front[0] > 0.01 {
                            if !dark {
                                let thick = (back[0] + front[0]) as f64;
                                let z = 0.95 * (1.0 - inks.fade.at(5.0 * thick));
                                ink = blend4(ink, [1.0, 0.93, 0.86, 0.0], z as f32);
                            }
                            let (mut cover, more);
                            (ink, cover) = inks.over(ink, back, lit);
                            if u >= 0.0 {
                                let (u, v) = (u as f64, v as f64);
                                let edge = u + 0.05 * v * v + 0.05 * (v * 17.0).sin();
                                let m = sm(1.03, 0.84, edge) as f32;
                                ink = blend4(ink, four(inks.shade(u, v)), m);
                                cover = cover.max(m);
                            }
                            (ink, more) = inks.over(ink, front, lit);
                            ink[3] = cover.max(more);
                        }
                        for c in 0..4 {
                            sum[c] += ink[c];
                        }
                    }
                }
                self.out[c] = sum.map(|v| v * (1.0 / (SS * SS) as f32));
            }
        }
    }

    fn print(&self, dark: bool, pose: &Pose, plate: &mut Plate) {
        let inks = &self.inks[dark as usize];
        let ground = four(inks.plate.map(|v| v as f64 / 255.0));
        // the eye is always the same: a dark round pupil of twelve cells with one light in it, set on the grid
        let (x, y) = pose.on_body(0.135, 0.27);
        let eye = (round(x) as usize - 2, round(y) as usize - 2);
        let white = inks.pick([1.0; 4]);
        let base = if dark { 0.42 } else { 0.60 };
        plate.clear(inks.plate);
        for y in 0..H {
            for x in 0..W {
                let c = y * W + x;
                let (i, j) = (x.wrapping_sub(eye.0), y.wrapping_sub(eye.1));
                if i < 4 && j < 4 && !(i % 3 == 0 && j % 3 == 0) {
                    plate.ground[c] = hex(0x0a0f20);
                    if (i, j) == (2, 1) {
                        plate.mark(x, y, PRINTED[4], inks.print[white], Shape::Round);
                    }
                    continue;
                }
                let (ink, solid) = (self.out[c], self.out[c][3]);
                let (fish, bubble) = (solid > 0.12, self.water.bubble[c]);
                let mut under = ground;
                if fish {
                    let u = inks.pick(ink.map(|v| v * base));
                    under = inks.palette[u];
                    plate.ground[c] = inks.print[u];
                }
                let d: V4 = std::array::from_fn(|c| ink[c] - under[c]);
                let m = ((d[0] * d[0] * 2.0 + d[1] * d[1] * 3.0 + d[2] * d[2] * 2.0) / 7.0).sqrt();
                let tone = match (fish, dark) {
                    (true, true) => (m * 2.6).powf(0.62),
                    (true, false) => (m * 2.2).powf(0.62),
                    (false, true) => (m * 1.9).powf(0.55),
                    (false, false) => (m * 1.5).powf(0.62),
                };
                let tone = (tone * 4.0).min(4.0);
                let spread = match (fish, bubble) {
                    (true, _) => 0.8,
                    (_, true) => 0.25,
                    _ => 0.95,
                };
                let size = (tone + bayer(x, y) * spread + 0.5).clamp(0.0, 4.0) as i32 as usize;
                if size == 0 {
                    continue;
                }
                let (k, open) = (1.0 / hides(tone).min(1.0), solid < 0.12);
                let stir = match (open, bubble) {
                    (true, true) => 0.03,
                    (true, false) => 0.13,
                    _ => 0.12,
                };
                let diagonal = ((x as i32 - y as i32) >> 1) & 3;
                let e = bayer(diagonal as usize, (x + y) >> 1) * stir;
                let ink = std::array::from_fn(|c| under[c] + d[c] * k + e);
                let ink = if open {
                    inks.pick_water(ink)
                } else {
                    inks.pick(ink)
                };
                plate.mark(x, y, PRINTED[size], inks.print[ink], Shape::Round);
            }
        }
    }
}

impl Theme for Port {
    fn id(&self) -> &'static str {
        "glass"
    }

    fn name(&self) -> &'static str {
        "Glass"
    }

    fn credit(&self) -> &'static str {
        "Our own drawing. Lettering after Montserrat Alternates by Julieta Ulanovsky (OFL)."
    }

    fn length(&self) -> f64 {
        LOOP
    }

    fn prefers_dark(&self) -> bool {
        true
    }

    fn look(&self, dark: bool) -> Look {
        if dark {
            Look {
                page: hex(0x071418),
                field: hex(0x0d2026),
                text: hex(0xe6f3f1),
                dim: hex(0x7f9a9d),
                accent: hex(0xff7a8c),
                cursor: hex(0xff7a8c),
            }
        } else {
            Look {
                page: hex(0xf3f8f5),
                field: hex(0xe2eeea),
                text: hex(0x0d3238),
                dim: hex(0x50696b),
                accent: hex(0xb3123f),
                cursor: hex(0xb3123f),
            }
        }
    }

    /// The letters are glass, filled with water to a little above the middle of the small ones.
    fn logo(&self, dark: bool, t: f64) -> Logo {
        const PITCH: f64 = 2.6;
        const WIDTH: f64 = 109.0;
        const BASE: f64 = 112.0;
        let tints = if dark {
            [0xeffffb, 0xbff3ea, 0x5fd6d2, 0x1f9fa6]
        } else {
            [0x46a9ad, 0x2b9097, 0x0f6975, 0x0a4653]
        }
        .map(unit);
        let mut out = Vec::with_capacity(self.letters.len());
        for water in [false, true] {
            for &(i, j, share) in &self.letters {
                let (y, u) = (BASE + (j + 0.5) * PITCH, i / WIDTH);
                if (y > 94.5 + 1.4 * (u * TAU * 1.5 + 0.6).sin()) != water {
                    continue;
                }
                let a = sm(0.0, 0.35, t - u * 0.6);
                if a <= 0.0 {
                    continue;
                }
                let (k, from, to) = if water {
                    (cl((y - 93.0) / 19.0), tints[2], tints[3])
                } else {
                    (cl((y - 48.0) / 46.0), tints[0], tints[1])
                };
                out.push(LogoDot {
                    x: ((i + 0.5 - WIDTH / 2.0) * PITCH) as f32,
                    y: (y - BASE) as f32,
                    r: (PITCH * 0.52 * (share * a).sqrt()) as f32,
                    ink: std::array::from_fn(|c| round(mix(from[c], to[c], k) * 255.0) as u8),
                    alpha: 1.0,
                });
            }
        }
        Logo(out)
    }

    crate::kit::draw_quickly!();
}

impl Port {
    #[inline(always)]
    fn picture(&mut self, dark: bool, t: f64, plate: &mut Plate) {
        let pose = Pose::new(clock(t));
        self.render(dark, &pose);
        self.print(dark, &pose, plate);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plate(port: &mut Port, dark: bool, t: f64) -> Plate {
        let mut plate = Plate::default();
        port.draw(dark, t, &mut plate);
        plate
    }

    /// FNV-1a over everything a plate says.
    fn sum(plate: &Plate) -> u64 {
        let marks = plate.marks.iter().flat_map(|m| {
            let [a, b] = m.cell.to_le_bytes();
            let [r, g, blue] = m.ink;
            [a, b, r, g, blue, (m.r * 100.0) as u8]
        });
        plate
            .ground
            .iter()
            .flatten()
            .copied()
            .chain(marks)
            .fold(0xcbf29ce484222325, |h, b| {
                (h ^ b as u64).wrapping_mul(0x100000001b3)
            })
    }

    #[test]
    fn plates_stay_as_they_were_approved() {
        let mut port = Port::new();
        let sums = [
            (true, 0.0),
            (true, 6.5),
            (true, 17.5),
            (false, 6.5),
            (false, 13.0),
        ]
        .map(|(dark, t)| sum(&plate(&mut port, dark, t)));
        assert_eq!(
            sums,
            [
                0x3bb693468b2bb58,
                0xc67de7dc8a2ecbf9,
                0xcaa85db3aa8a7263,
                0x27ff6f0d7c9fc91a,
                0x905d0e5578b29fcd
            ],
            "{sums:#x?}"
        );
        // nothing is left over from the pictures before
        assert_eq!(sum(&plate(&mut port, true, 6.5)), sums[1]);
    }

    #[test]
    fn the_loop_closes() {
        let mut port = Port::new();
        for dark in [true, false] {
            let start = plate(&mut port, dark, 0.0);
            let end = plate(&mut port, dark, LOOP);
            assert!(start.ground == end.ground && start.marks == end.marks);
            // the step over the seam is no larger than the one before it, nor is the one where the page's clock restarts
            let mut step = |t: f64| {
                let before = plate(&mut port, dark, t - 0.001).cells();
                let after = plate(&mut port, dark, t + 0.001).cells();
                before.iter().zip(&after).filter(|(a, b)| a != b).count()
            };
            assert!(step(LOOP) < step(LOOP - 0.002) * 3 / 2);
            assert_eq!(step(LOOP - 4.6), 0);
        }
    }

    #[test]
    fn the_name_writes_itself_in() {
        let port = Port::new();
        let dots = [0.0, 0.1, 0.5, 1.0, 9.0].map(|t| port.logo(true, t).0.len());
        assert_eq!((dots[0], dots[3], dots[4]), (0, 785, 785));
        assert!(dots.is_sorted());
    }
}
