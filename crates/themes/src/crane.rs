//! The Crane: one white crane, and every earlier wingbeat still on the plate, after the chronophotographs of E.-J. Marey.
//! The original is docs/design/themes/crane.html; names and order of the drawing follow it.
//!
//! The bird is a small model of a lathe and some two hundred feathers. Every exposure is rastered at 4 by 4 samples a
//! cell, boiled down to coverage, light and red, and laid over the older ones.

// the page writes pi with few digits, and so do we
#![allow(clippy::approx_constant)]

use crate::kit::{hex, unpack};
use crate::{H, Logo, LogoDot, Look, Plate, Rgb, Shape, Theme, W};

/// Samples a cell, each way.
const SS: usize = 4;
const SW: usize = W * SS;
const SH: usize = H * SS;

type V3 = [f64; 3];
/// Screen x and y in samples, depth, light.
type V4 = [f64; 4];

fn cl(v: f64) -> f64 {
    v.clamp(0.0, 1.0)
}

fn mix(a: f64, b: f64, k: f64) -> f64 {
    a + (b - a) * k
}

fn sm(a: f64, b: f64, v: f64) -> f64 {
    let k = cl((v - a) / (b - a));
    k * k * (3.0 - 2.0 * k)
}

fn norm(v: V3) -> V3 {
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if n == 0.0 { v } else { v.map(|c| c / n) }
}

fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn add(a: V3, b: V3, k: f64) -> V3 {
    [a[0] + b[0] * k, a[1] + b[1] * k, a[2] + b[2] * k]
}

/// `Math.round`
fn round(v: f64) -> f64 {
    (v + 0.5).floor()
}

/// The next whole number, for `v` from 0 on. Without SSE4 `ceil` is a call.
fn up(v: f64) -> usize {
    let i = v as usize;
    i + ((i as f64) < v) as usize
}

/// Shapes and light are made of these.
#[derive(Clone, Copy, PartialEq)]
enum Stuff {
    Plumage = 1,
    /// Dark flight feathers.
    Flight,
    Crown,
    /// Bill and legs.
    Horn,
}
use Stuff::*;

/// One exposure at a time, supersampled.
struct Layer {
    depth: Vec<f32>,
    light: Vec<f32>,
    /// 0 for none, or a `Stuff`.
    stuff: Vec<u8>,
    /// Touched samples: left, top, right, bottom, all inclusive. Empty when left is past right.
    used: [usize; 4],
}

const NOTHING: [usize; 4] = [usize::MAX, usize::MAX, 0, 0];

impl Layer {
    fn new() -> Self {
        Layer {
            depth: vec![-1e9; SW * SH],
            light: vec![0.0; SW * SH],
            stuff: vec![0; SW * SH],
            used: NOTHING,
        }
    }

    fn clear(&mut self) {
        let [left, top, right, bottom] = self.used;
        if left <= right {
            for y in top..=bottom {
                self.stuff[y * SW + left..=y * SW + right].fill(0);
                self.depth[y * SW + left..=y * SW + right].fill(-1e9);
            }
        }
        self.used = NOTHING;
    }

    fn tri(&mut self, a: &V4, b: &V4, c: &V4, stuff: Stuff) {
        let from = |i: usize| up((a[i].min(b[i]).min(c[i]) - 0.5).max(0.0));
        let to = |i: usize, n: usize| (a[i].max(b[i]).max(c[i]) - 0.5).min(n as f64 - 1.0);
        let (x0, x1, y0, y1) = (from(0), to(0, SW), from(1), to(1, SH));
        if x0 as f64 > x1 || y0 as f64 > y1 {
            return;
        }
        let (x1, y1) = (x1 as usize, y1 as usize);
        let (bx, by, cx, cy) = (b[0] - a[0], b[1] - a[1], c[0] - a[0], c[1] - a[1]);
        let d = bx * cy - by * cx;
        if d.abs() < 1e-6 {
            return;
        }
        let u = &mut self.used;
        *u = [u[0].min(x0), u[1].min(y0), u[2].max(x1), u[3].max(y1)];
        // where the three edges cross a row, as x = k0 + k1 * py, each a left or a right end
        let (mut left, mut right) = ([(f64::MIN, 0.0); 3], [(f64::MAX, 0.0); 3]);
        let slack = 1e-4 * d;
        for (i, (rise, k0, k1)) in [
            (cy, -slack, cx),
            (-by, -slack, -bx),
            (by - cy, -d - slack, bx - cx),
        ]
        .into_iter()
        .enumerate()
        {
            if rise != 0.0 {
                let per = 1.0 / rise;
                let line = (k0 * per + a[0] - 0.5, k1 * per);
                if (rise > 0.0) == (d > 0.0) {
                    left[i] = (line.0 - 1e-6, line.1);
                } else {
                    right[i] = (line.0 + 1e-6, line.1);
                }
            }
        }
        for y in y0..=y1 {
            let py = y as f64 + 0.5 - a[1];
            let (mut from, mut to) = (x0 as f64, x1 as f64);
            for (l, r) in left.iter().zip(&right) {
                let (l, r) = (l.0 + l.1 * py, r.0 + r.1 * py);
                from = if l > from { l } else { from };
                to = if r < to { r } else { to };
            }
            if from > to {
                continue;
            }
            let (from, to) = (up(from), to as usize);
            if from > to {
                continue;
            }
            let row = y * SW + from..=y * SW + to;
            let depth = self.depth[row.clone()].iter_mut();
            let light = self.light[row.clone()].iter_mut();
            let kind = self.stuff[row].iter_mut();
            for (i, ((depth, light), kind)) in depth.zip(light).zip(kind).enumerate() {
                let px = (from + i) as f64 + 0.5 - a[0];
                let (v, w) = ((px * cy - py * cx) / d, (bx * py - by * px) / d);
                if v < -1e-4 || w < -1e-4 || v + w > 1.0001 {
                    continue;
                }
                let u = 1.0 - v - w;
                let z = u * a[2] + v * b[2] + w * c[2];
                if z > *depth as f64 {
                    *depth = z as f32;
                    *light = (u * a[3] + v * b[3] + w * c[3]) as f32;
                    *kind = stuff as u8;
                }
            }
        }
    }

    fn quad(&mut self, a: &V4, b: &V4, c: &V4, d: &V4, stuff: Stuff) {
        self.tri(a, b, c, stuff);
        self.tri(a, c, d, stuff);
    }
}

/// Where the bird is and how it is held.
#[derive(Clone, Copy)]
struct Pose {
    /// In cells.
    x: f64,
    y: f64,
    /// Cells per unit of the model.
    s: f64,
    yaw: f64,
    pitch: f64,
    roll: f64,
    tilt: f64,
    /// Phase of the wingbeat.
    ph: f64,
}

/// Light comes from here, before `norm`.
const LIGHT: V3 = [-0.35, 0.80, 0.50];

/// Along the body from the bill to the tail: x, y, thickness. x is forward, y up, z to the bird's left.
#[rustfmt::skip]
const SPINE: [V3; 17] = [
    [1.66, 0.016, 0.012], [1.53, 0.030, 0.022], [1.40, 0.044, 0.034], [1.355, 0.052, 0.054], [1.28, 0.056, 0.070],
    [1.20, 0.050, 0.058], [1.11, 0.032, 0.036], [1.00, 0.012, 0.030], [0.82, -0.022, 0.034], [0.64, -0.038, 0.048],
    [0.48, -0.034, 0.080], [0.32, -0.015, 0.125], [0.12, 0.000, 0.155], [-0.10, 0.012, 0.145], [-0.30, 0.026, 0.100],
    [-0.46, 0.036, 0.058], [-0.60, 0.040, 0.02],
];

/// Length of the arm and the hand, number of secondaries and primaries, their length.
const ARM: f64 = 0.64;
const HAND: f64 = 0.50;
const NS: usize = 10;
const NP: usize = 9;
const SL: f64 = 0.52;
const PL: f64 = 0.62;

/// Root, direction, length, half width, normal, material, light, curl, lift, narrowing of the tip.
struct Feather(V3, V3, f64, f64, V3, Stuff, f64, f64, f64, f64);

/// The model in one pose, on its way to the layer.
struct Bird<'a> {
    layer: &'a mut Layer,
    o: Pose,
    /// Samples per unit.
    s: f64,
    bob: f64,
    light: V3,
    /// Sine and cosine of tilt, roll, yaw and pitch.
    turn: [(f64, f64); 4],
}

impl Bird<'_> {
    fn rot(&self, [x, y, z]: V3) -> V3 {
        let [(st, ct), (sr, cr), (sy, cy), (sp, cp)] = self.turn;
        let (x, y) = (x * ct - y * st, x * st + y * ct);
        let (y, z) = (y * cr - z * sr, y * sr + z * cr);
        let (x, z) = (x * cy + z * sy, -x * sy + z * cy);
        [x, y * cp - z * sp, y * sp + z * cp]
    }

    fn at(&self, v: V3, l: f64) -> V4 {
        let r = self.rot([v[0], v[1] + self.bob, v[2]]);
        let f = 1.0 / (1.0 - r[2] * 0.16);
        [
            self.o.x * SS as f64 + r[0] * self.s * f,
            self.o.y * SS as f64 - r[1] * self.s * f,
            r[2],
            l,
        ]
    }

    fn lit(&self, n: V3) -> f64 {
        let (r, l) = (self.rot(n), self.light);
        r[0] * l[0] + r[1] * l[1] + r[2] * l[2]
    }

    fn shade(&self, n: V3) -> f64 {
        let d = self.lit(n);
        cl(if d > 0.0 {
            0.42 + 0.58 * d
        } else {
            0.38 + 0.40 * -d
        })
    }

    /// `l2` is the light at the start, `l` at the end.
    fn tube(&mut self, a: V3, b: V3, ra: f64, stuff: Stuff, l: f64, l2: f64) {
        let d = self.rot([b[0] - a[0], b[1] - a[1], b[2] - a[2]]);
        let n = match d[0].hypot(d[1]) {
            0.0 => 1.0,
            n => n,
        };
        let (p, q) = (self.at(a, l), self.at(b, l));
        let w = (ra * self.s).max(0.3 * SS as f64);
        let (nx, ny) = (d[1] / n * w, d[0] / n * w);
        self.layer.quad(
            &[p[0] - nx, p[1] - ny, p[2], l2],
            &[p[0] + nx, p[1] + ny, p[2], l2],
            &[q[0] + nx, q[1] + ny, q[2], l],
            &[q[0] - nx, q[1] - ny, q[2], l],
            stuff,
        );
    }

    fn feather(&mut self, f: Feather) {
        let Feather(r, d, len, w, n, stuff, l0, curl, lift, tip) = f;
        let side = norm(cross(d, n));
        let mut last: Option<[V4; 3]> = None;
        for i in 0..=6 {
            let u = i as f64 / 6.0;
            let ww = w * if u < 0.75 {
                (0.72 + 0.38 * u) * (1.0 - tip * sm(0.35, 0.6, u))
            } else {
                let k = (u - 0.75) / 0.27;
                1.005 * (1.0 - tip) * (1.0 - k * k).max(0.0).sqrt()
            };
            let c = add(add(r, d, len * u), n, curl * u * u + lift);
            let l = l0
                * if stuff == Flight {
                    1.05 - 0.25 * u
                } else {
                    1.12 - 0.50 * u + 0.20 * sm(0.8, 1.0, u)
                };
            let a = self.at(add(c, side, -ww), l * 0.62);
            let e = self.at(add(c, side, ww), l * 1.12);
            let q = self.at(c, l);
            if let Some([pl, pr, pm]) = &last {
                self.layer.quad(pl, pm, &q, &a, stuff);
                self.layer.quad(pm, pr, &e, &q, stuff);
            }
            last = Some([a, e, q]);
        }
    }

    fn ring(&self, q: V3) -> [V4; 15] {
        let p = [q[0], q[1], q[2].max(0.46 / self.o.s)];
        std::array::from_fn(|i| {
            let (sin, cos) = (i as f64 / 14.0 * 6.2832).sin_cos();
            let d = self.lit([0.0, cos, sin]);
            let base = if p[0] > 1.1 { 0.52 } else { 0.34 };
            self.at(
                [p[0], p[1] + cos * p[2], sin * p[2] * 0.92],
                cl(base + 0.62 * d.max(0.0) + 0.10 * d),
            )
        })
    }

    fn draw(&mut self) {
        let ph = self.o.ph;
        // body, neck, head and bill
        let mut last = self.ring(SPINE[0]);
        for (i, &p) in SPINE.iter().enumerate().skip(1) {
            let r = self.ring(p);
            let stuff = if i <= 2 { Horn } else { Plumage };
            for k in 0..14 {
                self.layer
                    .quad(&last[k], &last[k + 1], &r[k + 1], &r[k], stuff);
            }
            last = r;
        }
        // legs
        let lg = 0.02 * (ph - 1.0).sin();
        for z in [-0.045, 0.045] {
            let knee = [-0.80, -0.05, z * 0.8];
            let ankle = [-1.20, -0.08 - lg, z * 0.7];
            let toe = [-1.36, -0.10 - lg, z * 0.9];
            self.tube([-0.25, -0.07, z], knee, 0.016, Horn, 0.80, 0.80);
            self.tube(knee, ankle, 0.011, Horn, 0.80, 0.80);
            self.tube(ankle, toe, 0.017, Horn, 0.72, 0.72);
        }
        // tail
        let up = [0.0, 1.0, 0.0];
        let l = cl(0.25 + 0.7 * self.lit(up).max(0.15));
        for i in -3..=3 {
            let (i, n) = (i as f64, (i as f64).abs());
            let a = i * 0.11;
            self.feather(Feather(
                [-0.44, 0.05 - n * 0.006, i * 0.012],
                norm([-a.cos(), -0.05, a.sin()]),
                0.36 - n * 0.015,
                0.045,
                up,
                Plumage,
                l,
                0.0,
                0.0,
                0.0,
            ));
        }
        for z in [-1.0, 1.0] {
            self.wing(z);
        }
        self.crown();
    }

    /// Shoulder, wrist, tip; the hand lags behind the arm.
    fn wing(&mut self, z: f64) {
        let ph = self.o.ph;
        let vel = ph.cos();
        let up = vel.max(0.0);
        let a1 = 0.49 + 0.43 * ph.sin();
        let a2 = a1 - 0.48 * vel - 0.05;
        let back = norm([-0.985, -0.10 + 0.10 * vel, 0.0]);
        let dir = |a: f64, sw: f64| norm([sw, a.sin(), a.cos() * z]);
        let (d1, d2) = (dir(a1, 0.22 - 0.05 * up), dir(a2, -0.02 - 0.38 * up));
        let shoulder = [0.22, 0.085, z * 0.09];
        let wrist = add(shoulder, d1, ARM);
        let tip = add(wrist, d2, HAND);
        let n1 = norm(cross(back, d1).map(|v| v * z));
        let n2 = norm(cross(back, d2).map(|v| v * z));
        let (s1, s2) = (self.shade(n1), self.shade(n2));
        let fan = |th: f64, d: V3| norm(add(back.map(|v| v * th.cos()), d, th.sin()));
        let between = |u: f64| norm(add(n1, n2, 0.3 + u * 3.0));

        let arm = |j: usize| {
            let u = j as f64 / (NS - 1) as f64;
            let r = add(shoulder, d1, ARM * u - 0.02);
            (
                u,
                r,
                fan(0.02 + 0.30 * u * u, d1),
                SL + 0.05 * (u * 3.1).sin(),
            )
        };
        for j in 0..NS {
            let (u, r, d, len) = arm(j);
            self.feather(Feather(
                r,
                d,
                len,
                0.62 * ARM / (NS - 1) as f64,
                n1,
                if u < 0.45 { Plumage } else { Flight },
                mix(s1, s2, u * 0.35),
                -0.03 * vel,
                0.0,
                0.0,
            ));
        }
        // the primaries, spread like fingers
        for j in 0..NP {
            let u = j as f64 / (NP - 1) as f64;
            let n = between(u);
            self.feather(Feather(
                add(wrist, d2, HAND * (0.06 + 0.94 * u)),
                fan(0.34 + 1.02 * u.powf(1.1) * (1.0 - 0.22 * up), d2),
                PL * (0.88 + 0.32 * (0.4 + u * 2.1).sin()),
                0.046 - 0.006 * u,
                n,
                Flight,
                self.shade(n),
                (0.12 * -vel + 0.03) * u,
                0.0,
                0.42 * sm(0.2, 0.5, u),
            ));
        }
        // two rows of coverts, above and below
        for (part, w, lift) in [(0.60, 0.050, 0.006), (0.32, 0.052, 0.013)] {
            for lift in [lift, -lift] {
                for j in 0..NS {
                    let (u, r, d, len) = arm(j);
                    let light = mix(s1, s2, u * 0.35);
                    let curl = -0.03 * vel * part;
                    self.feather(Feather(
                        r,
                        d,
                        len * part,
                        w,
                        n1,
                        Plumage,
                        light,
                        curl,
                        lift,
                        0.0,
                    ));
                }
                for j in 0..NP {
                    let u = j as f64 / (NP - 1) as f64;
                    let n = between(u);
                    self.feather(Feather(
                        add(wrist, d2, HAND * u),
                        fan(0.30 + 0.95 * u, d2),
                        PL * part * (0.80 - 0.25 * u),
                        w * 0.95,
                        n,
                        Plumage,
                        self.shade(n),
                        0.0,
                        lift,
                        0.0,
                    ));
                }
            }
        }
        self.tube(
            shoulder,
            wrist,
            0.030,
            Plumage,
            cl(s1 + 0.22),
            cl(s1 + 0.06),
        );
        self.tube(wrist, tip, 0.022, Plumage, cl(s2 + 0.22), cl(s2 + 0.06));
    }

    /// A small dome on the head, never smaller than one dot.
    fn crown(&mut self) {
        let (h, f) = (
            self.at([1.30, 0.092, 0.0], 1.0),
            self.at([1.45, 0.062, 0.0], 1.0),
        );
        let (ax, ay) = (f[0] - h[0], f[1] - h[1]);
        let n = match ax.hypot(ay) {
            0.0 => 1.0,
            n => n,
        };
        let (ax, ay) = (ax / n, ay / n);
        let rx = (0.060 * self.s).max(0.75 * SS as f64);
        let ry = (0.038 * self.s).max(0.60 * SS as f64);
        let rim = |i: usize| {
            let (sin, cos) = (i as f64 / 16.0 * 6.2832).sin_cos();
            let (u, v) = (cos * rx, sin * ry * if sin > 0.0 { 0.45 } else { 1.0 });
            [h[0] + ax * u - ay * v, h[1] + ay * u + ax * v, 9.0, 1.0]
        };
        let c = [h[0], h[1], 9.0, 1.0];
        for i in 1..=16 {
            self.layer.tri(&c, &rim(i - 1), &rim(i), Crown);
        }
    }
}

/// The camera flies with the crane, so an exposure starts in the bird and is left behind along one long arc.
/// One row per step of age: x, y, cells per unit, yaw, tilt, roll.
const PATH: [[f64; 6]; 8] = [
    [136.0, 63.0, 34.5, -0.55, 0.20, -0.05],
    [102.0, 76.0, 23.5, -0.58, 0.14, -0.04],
    [74.0, 82.0, 16.8, -0.62, 0.08, -0.03],
    [51.0, 79.0, 12.8, -0.64, 0.03, -0.02],
    [34.0, 69.0, 10.3, -0.64, -0.02, -0.02],
    [22.0, 55.0, 8.7, -0.64, -0.05, -0.02],
    [15.0, 40.0, 7.4, -0.64, -0.06, -0.02],
    [10.0, 26.0, 6.3, -0.64, -0.06, -0.02],
];
/// The oldest age on the plate.
const OLD: f64 = PATH.len() as f64 - 1.0;

/// One wingbeat an exposure; the shutter wanders a little around the raised wing, so no two traces are alike.
fn phase(p: f64) -> f64 {
    2.1 + 6.2832 * p + (p * 1.0472 + 0.6).sin()
}

fn pose(age: f64, ph: f64) -> Pose {
    let i = age.floor().clamp(0.0, OLD - 1.0);
    let (u, i) = (age - i, i as usize);
    let v = |j: usize| {
        let p0 = match i {
            0 => 2.0 * PATH[0][j] - PATH[1][j],
            i => PATH[i - 1][j],
        };
        let (p1, p2, p3) = (
            PATH[i][j],
            PATH[i + 1][j],
            PATH[(i + 2).min(PATH.len() - 1)][j],
        );
        p1 + 0.5
            * u
            * (p2 - p0
                + u * (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3 + u * (3.0 * (p1 - p2) + p3 - p0)))
    };
    Pose {
        x: v(0),
        y: v(1),
        s: v(2),
        yaw: v(3),
        tilt: v(4),
        roll: v(5),
        pitch: mix(0.60, 0.30, sm(0.0, OLD - 2.0, age)),
        ph,
    }
}

/// How strongly an exposure is laid down.
struct Print {
    k: f64,
    gam: f64,
    occ: f64,
    halo: f64,
    red: f64,
}

/// Share of a neighbour's coverage in the dark rim, by the square of its distance.
const RIM: [f64; 9] = [1.0, 1.0, 0.9, 0.0, 0.45, 0.3, 0.0, 0.0, 0.0];

/// Everything between a point in time and the dots.
struct Dark {
    layer: Layer,
    /// Coverage, light and share of red in each cell of the current exposure.
    stamp: Vec<[f32; 3]>,
    /// Light and red on the plate.
    l: Vec<f32>,
    q: Vec<f32>,
    /// The exposure count that `l` and `q` show.
    shown: Option<f64>,
}

impl Dark {
    fn expose(&mut self, o: Pose, print: Print) {
        self.layer.clear();
        Bird {
            s: o.s * SS as f64,
            bob: -0.085 * o.ph.sin(),
            light: norm(LIGHT),
            turn: [o.tilt, o.roll, o.yaw, o.pitch].map(f64::sin_cos),
            layer: &mut self.layer,
            o,
        }
        .draw();
        let [left, top, right, bottom] = self.layer.used;
        if left > right || print.k <= 0.004 {
            return;
        }
        let x0 = (left / SS).saturating_sub(2);
        let y0 = (top / SS).saturating_sub(2);
        let x1 = (right.div_ceil(SS) + 2).min(W - 1);
        let y1 = (bottom.div_ceil(SS) + 2).min(H - 1);
        let (w, h) = (x1 - x0 + 1, y1 - y0 + 1);

        self.stamp.clear();
        for y in y0..=y1 {
            for x in x0..=x1 {
                let (mut n, mut sum, mut red) = (0, 0.0, 0);
                for j in 0..SS {
                    let k = (y * SS + j) * SW + x * SS;
                    for (&m, &l) in self.layer.stuff[k..k + SS]
                        .iter()
                        .zip(&self.layer.light[k..k + SS])
                    {
                        if m != 0 {
                            n += 1;
                            sum += l as f64
                                * match m {
                                    2 => 0.50,
                                    4 => 0.72,
                                    _ => 1.0,
                                };
                            red += (m == Crown as u8) as u32;
                        }
                    }
                }
                self.stamp.push(if n == 0 {
                    [0.0; 3]
                } else {
                    let all = (SS * SS) as f32;
                    [n as f32 / all, (sum / n as f64) as f32, red as f32 / all]
                });
            }
        }

        let rim = |x: usize, y: usize| {
            let mut m = 0.0f64;
            for j in y.saturating_sub(2)..(y + 3).min(h) {
                for i in x.saturating_sub(2)..(x + 3).min(w) {
                    let c = self.stamp[j * w + i][0];
                    if c > 0.0 {
                        let d = i.abs_diff(x).pow(2) + j.abs_diff(y).pow(2);
                        m = m.max(cl(c as f64 * 2.0) * RIM[d]);
                    }
                }
            }
            m as f32 as f64
        };
        for y in 0..h {
            for x in 0..w {
                let [c, light, red] = self.stamp[y * w + x].map(f64::from);
                let o = (y + y0) * W + x + x0;
                let (l, q) = (&mut self.l[o], &mut self.q[o]);
                if c <= 0.10 {
                    let e = rim(x, y);
                    if e > 0.2 {
                        let d = 1.0 - print.halo * e;
                        *l = (*l as f64 * d) as f32;
                        *q = (*q as f64 * d) as f32;
                    }
                    continue;
                }
                let a = cl((c - 0.10) * 1.5);
                let keep = 1.0 - a * print.occ;
                *l = (*l as f64 * keep + light.powf(print.gam) * print.k * a) as f32;
                let fresh = if red > 0.28 {
                    cl(red * 1.5) * print.red
                } else {
                    0.0
                };
                *q = (*q as f64 * keep).max(fresh) as f32;
                if red <= 0.28 {
                    *q = (*q as f64).min(1.0 - a) as f32;
                }
            }
        }
    }

    /// Exposures up to `p`, the oldest first, then the bird itself.
    fn render(&mut self, p: f64) {
        if self.shown == Some(p) {
            return;
        }
        self.l.fill(0.0);
        self.q.fill(0.0);
        let w = 0.5 - 0.5 * (p / STEPS * 3.14159).cos();
        let mut put = |age: f64, ph: f64, k: f64, gam: f64, red: f64| {
            let mut o = pose(age, ph);
            let e = (1.0 - w) * (-age * 0.7).exp();
            o.x += -7.0 * e;
            o.y += 2.0 * e;
            o.s *= mix(1.0, 0.96, e);
            let f = cl(k * 4.0);
            let print = Print {
                k,
                gam,
                occ: f,
                halo: 0.97 * f,
                red: red * f,
            };
            self.expose(o, print);
        };
        let mut j = (p - OLD).ceil();
        while j < p {
            let age = p - j;
            let k = sm(0.10, 0.85, age) * sm(OLD, OLD - 1.1, age);
            if k > 0.01 {
                put(age, phase(j), mix(0.92, 0.66, age / OLD) * k, 1.12, 0.85);
            }
            j += 1.0;
        }
        put(0.0, phase(p), 1.08, 1.0, 1.0);
        self.shown = Some(p);
    }
}

/// One loop: fly on `STEPS` exposures, rest, take every one of them back along the same path, rest.
const LOOP: f64 = 28.0;
const FWD: f64 = 15.0;
const REST: f64 = 0.7;
const STEPS: f64 = 5.0;

fn run(u: f64) -> f64 {
    const RMP: f64 = 0.14;
    let (u, v) = (cl(u), 1.0 / (1.0 - RMP));
    if u < RMP {
        v * u * u / (2.0 * RMP)
    } else if u > 1.0 - RMP {
        1.0 - v * (1.0 - u) * (1.0 - u) / (2.0 * RMP)
    } else {
        v * (u - RMP / 2.0)
    }
}

/// How many exposures have been made at `t`.
fn now(t: f64) -> f64 {
    let t = t.rem_euclid(LOOP);
    STEPS
        * if t < FWD {
            run(t / FWD)
        } else {
            1.0 - run((t - FWD - REST) / (LOOP - FWD - 2.0 * REST))
        }
}

/// The threshold of the dither for each cell of a 4 by 4 square, -0.5 to 0.5.
#[rustfmt::skip]
const BAYER: [u8; 16] = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];
/// Dot sizes in cells and in logo dots; 0 is no dot.
const RAD: [f32; 6] = [0.0, 0.17, 0.26, 0.34, 0.41, 0.475];
const LRAD: [f64; 6] = [0.0, 0.20, 0.28, 0.36, 0.43, 0.485];
/// Tones and reds.
const NT: usize = 14;
const NR: usize = 5;

struct Inks {
    plate: Rgb,
    tones: [Rgb; NT],
    reds: [Rgb; NR],
}

fn inks(plate: u32, tones: &[(f64, [f64; 3])], reds: &[(f64, [f64; 3])]) -> Inks {
    let pick = |r: &[(f64, [f64; 3])], v: f64| {
        let i = (1..r.len()).find(|&i| v <= r[i].0).unwrap_or(r.len() - 1);
        let (a, b) = (r[i - 1], r[i]);
        let k = (v - a.0) / (b.0 - a.0);
        std::array::from_fn(|c| round(mix(a.1[c], b.1[c], k)) as u8)
    };
    Inks {
        plate: hex(plate),
        tones: std::array::from_fn(|i| pick(tones, i as f64 / (NT - 1) as f64)),
        reds: std::array::from_fn(|i| pick(reds, i as f64 / (NR - 1) as f64)),
    }
}

/// Dots of the lettering, taken from the page: all columns, then twice the row plus 2 of all, then all sizes, plus 8 for the
/// red dot of the i.
const LOGO: &[u8] = include_bytes!("../assets/crane-logo.z");
/// Columns of the whole name, and page pixels to a column.
const COLUMNS: f64 = 109.0;
const GR: f64 = 2.6;

pub struct Port {
    dark: Dark,
    /// Light version, dark version.
    inks: [Inks; 2],
    logo: Vec<[u8; 3]>,
}

impl Port {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        let logo = unpack(LOGO);
        let n = logo.len() / 3;
        Port {
            dark: Dark {
                layer: Layer::new(),
                stamp: Vec::with_capacity(W * H),
                l: vec![0.0; W * H],
                q: vec![0.0; W * H],
                shown: None,
            },
            inks: [
                inks(
                    0xf4efe5,
                    &[
                        (0.0, [196.0, 190.0, 180.0]),
                        (0.3, [132.0, 130.0, 130.0]),
                        (0.6, [72.0, 72.0, 78.0]),
                        (1.0, [18.0, 18.0, 24.0]),
                    ],
                    &[(0.0, [236.0, 160.0, 140.0]), (1.0, [212.0, 44.0, 22.0])],
                ),
                inks(
                    0x050506,
                    &[
                        (0.0, [40.0, 43.0, 54.0]),
                        (0.3, [92.0, 96.0, 112.0]),
                        (0.6, [176.0, 174.0, 176.0]),
                        (1.0, [252.0, 247.0, 236.0]),
                    ],
                    &[(0.0, [96.0, 22.0, 18.0]), (1.0, [255.0, 72.0, 44.0])],
                ),
            ],
            logo: (0..n)
                .map(|i| [logo[i], logo[n + i], logo[2 * n + i]])
                .collect(),
        }
    }
}

impl Theme for Port {
    fn id(&self) -> &'static str {
        "crane"
    }

    fn name(&self) -> &'static str {
        "The Crane"
    }

    fn credit(&self) -> &'static str {
        "Our own drawing, after the chronophotographs of E.-J. Marey. Lettering after Noto Serif Display (OFL)."
    }

    fn length(&self) -> f64 {
        28.0
    }

    fn prefers_dark(&self) -> bool {
        true
    }

    fn look(&self, dark: bool) -> Look {
        if dark {
            Look {
                page: hex(0x0a0a0c),
                field: hex(0x141417),
                text: hex(0xefeae0),
                dim: hex(0x8d8a90),
                accent: hex(0xff482c),
                cursor: hex(0xff482c),
            }
        } else {
            Look {
                page: hex(0xece6da),
                field: hex(0xe2dbcd),
                text: hex(0x1b1a1c),
                dim: hex(0x5f5a51),
                accent: hex(0xd0301a),
                cursor: hex(0xd0301a),
            }
        }
    }

    fn logo(&self, dark: bool, t: f64) -> Logo {
        let (look, k) = (self.look(dark), cl(t / 0.9));
        let dots = self.logo.iter().filter_map(|&[x, y, n]| {
            let (x, y) = (x as f64, y as f64 / 2.0 - 1.0);
            let e = sm(0.0, 1.0, k * 1.7 - 0.7 * x / COLUMNS);
            let r = LRAD[(n & 7) as usize] * GR * e;
            (r > 0.05).then_some( LogoDot {
                x: ((x + 0.5 - COLUMNS / 2.0) * GR) as f32,
                y: (-(y + 0.5) * GR) as f32,
                r: r as f32,
                ink: if n < 8 { look.text } else { look.accent },
                alpha: 1.0,
            })
        });
        Logo(dots.collect())
    }

    fn draw(&mut self, dark: bool, t: f64, plate: &mut Plate) {
        self.dark.render(now(t));
        let (ink, l, q) = (&self.inks[dark as usize], &self.dark.l, &self.dark.q);
        plate.clear(ink.plate);
        for y in 0..H {
            for x in 0..W {
                let o = y * W + x;
                let (red, mut v) = (q[o] as f64, cl(l[o] as f64));
                if red > 0.2 {
                    let size = round(red * 5.0).clamp(2.0, 5.0) as usize;
                    let tone = round(cl(red) * (NR - 1) as f64) as usize;
                    plate.mark(x, y, RAD[size], ink.reds[tone], Shape::Round);
                    continue;
                }
                if v < 0.03 {
                    continue;
                }
                // no lone sparks between two exposures
                if v > 0.4 && x > 0 && y > 0 && x < W - 1 && y < H - 1 {
                    let near = [
                        o - 1,
                        o + 1,
                        o - W,
                        o + W,
                        o - W - 1,
                        o - W + 1,
                        o + W - 1,
                        o + W + 1,
                    ];
                    let most = near.iter().fold(0.0f32, |m, &i| m.max(l[i]));
                    v = v.min(0.06 + 1.12 * most as f64);
                }
                let d = (BAYER[(y & 3) * 4 + (x & 3)] as f64 + 0.5) / 16.0 - 0.5;
                let size = round(v.powf(0.7) * 5.0 + d * 0.8).clamp(1.0, 5.0) as usize;
                let tone = round(v * (NT - 1) as f64 + d).clamp(0.0, (NT - 1) as f64) as usize;
                plate.mark(x, y, RAD[size], ink.tones[tone], Shape::Round);
            }
        }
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

    /// FNV-1a over everything that shows.
    fn hash(bytes: impl IntoIterator<Item = u8>) -> u64 {
        bytes.into_iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
            (h ^ b as u64).wrapping_mul(0x100_0000_01b3)
        })
    }

    fn of_plate(p: &Plate) -> u64 {
        let marks = p.marks.iter().flat_map(|m| {
            let (c, r) = (m.cell.to_le_bytes(), m.r.to_le_bytes());
            [
                c[0], c[1], r[0], r[1], r[2], r[3], m.ink[0], m.ink[1], m.ink[2],
            ]
        });
        hash(p.ground.iter().flatten().copied().chain(marks))
    }

    /// These plates were compared with the original dot by dot: every cell, size and colour was the same.
    #[test]
    fn plates_stay_as_approved() {
        let mut port = Port::new();
        for (dark, t, want) in [
            (true, 0.3, 0xf7bb_ea34_3e02_976b),
            (true, 10.0, 0x53d0_a127_2d6c_6516),
            (true, 21.0, 0x822e_8fab_2488_dbed),
            (false, 6.5, 0x2ae7_5ac3_782a_4f41),
            (false, 17.5, 0x3fe0_2d34_6033_0a14),
        ] {
            let got = of_plate(&plate(&mut port, dark, t));
            assert_eq!(got, want, "dark {dark}, t {t}: {got:#x}");
        }
    }

    #[test]
    fn loop_closes() {
        let mut port = Port::new();
        let first = plate(&mut port, true, 0.0).marks;
        // it rests before the seam
        for t in [27.5, 27.999, 28.0, 56.0] {
            assert!(plate(&mut port, true, t).marks == first, "{t}");
        }
        for t in [3.25, 14.5, 20.0] {
            let there = plate(&mut port, true, t).marks;
            assert!(
                there != first && plate(&mut port, true, t + LOOP).marks == there,
                "{t}"
            );
        }
    }

    #[test]
    fn plate_does_not_depend_on_what_came_before() {
        let (mut port, mut plates) = (Port::new(), vec![]);
        for t in [12.0, 2.0, 24.0, 12.0] {
            plates.push(plate(&mut port, false, t).marks);
        }
        assert!(plates[0] == plates[3] && plates[0] == plate(&mut Port::new(), false, 12.0).marks);
    }

    #[test]
    fn name_writes_itself_and_rests() {
        let port = Port::new();
        assert!(port.logo(true, 0.0).0.is_empty());
        let half = port.logo(true, 0.4).0.len();
        let done = port.logo(true, 0.9).0;
        assert!(half > 0 && half < done.len());
        assert_eq!(done.len(), 573);
        assert_eq!(done, port.logo(true, 9.0).0);
    }
}
