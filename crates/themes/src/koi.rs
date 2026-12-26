//! Koi. The original is docs/design/themes/koi.html, a scene computed from nothing but time: three koi over a floor of pale
//! stones, seen through moving water, under lotus pads and one flower. The formulas and their order are the page's.
//!
//! The only asset is `koi-logo.z`: the page's own list of dots for the name, 821 of them, four planes of bytes: column,
//! row + 25, and the radius times 32768, low bytes then high bytes.

use std::f64::consts::{FRAC_1_PI, FRAC_PI_2, PI};

use crate::kit::{cut, hex, unpack};
use crate::{H, Logo, LogoDot, Look, Plate, Rgb, Shape, Theme, W};

/// The solid things are painted three times finer than the picture.
const SS: usize = 3;
const SW: usize = W * SS;
const SH: usize = H * SS;
const N: usize = W * H;
/// The floor reaches eight cells past the picture on every side.
const FW: usize = W + 16;
const FH: usize = H + 16;
const LOOP: f64 = 24.0;
/// Light, from the upper left.
const LIGHT: [f64; 3] = [-0.55, -0.62, 0.56];

const WHITE: u8 = 1;
const RED: u8 = 2;
const GOLD: u8 = 3;
const BLACK: u8 = 4;
const LEAF: u8 = 5;
const PETAL: u8 = 6;
const WHITE_VEIL: u8 = 7;
const GOLD_VEIL: u8 = 8;

/// Side of a grid cell of the name, and its width, in page pixels.
const LOGO_PITCH: f64 = 2.6;
const LOGO_WIDTH: f64 = 265.904_166_666_666_64;

fn cl(v: f64) -> f64 {
    v.clamp(0.0, 1.0)
}

/// Also takes `a > b`, for a step down.
fn sm(a: f64, b: f64, v: f64) -> f64 {
    let k = cl((v - a) / (b - a));
    k * k * (3.0 - 2.0 * k)
}

fn mix(a: f64, b: f64, k: f64) -> f64 {
    a + (b - a) * k
}

fn len(x: f64, y: f64) -> f64 {
    (x * x + y * y).sqrt()
}

/// Rounds down. `f64::floor` is a call into the C library on plain x86-64, and this runs half a million times a frame.
fn floor(v: f64) -> i32 {
    let i = cut(v);
    i - (v < i as f64) as i32
}

/// `v % 1.0`, which would be a slow call as well.
fn rest(v: f64) -> f64 {
    v - cut(v) as f64
}

/// Sine to thirteen places. Shorter than the C library's, and the same on every system.
fn sin(x: f64) -> f64 {
    let k = floor(x * FRAC_1_PI + 0.5);
    let x = x - k as f64 * PI;
    let z = x * x;
    // the series of the sine, 1/3! to 1/17!
    let tail = [
        1.0 / 355_687_428_096_000.0,
        -1.0 / 1_307_674_368_000.0,
        1.0 / 6_227_020_800.0,
        -1.0 / 39_916_800.0,
        1.0 / 362_880.0,
        -1.0 / 5040.0,
        1.0 / 120.0,
        -1.0 / 6.0,
    ]
    .into_iter()
    .fold(0.0, |s, c| s * z + c);
    let s = x + x * z * tail;
    if k & 1 == 0 { s } else { -s }
}

fn cos(x: f64) -> f64 {
    sin(x + FRAC_PI_2)
}

fn hash(x: i32, y: i32) -> f64 {
    let h = x
        .wrapping_mul(374_761_393)
        .wrapping_add(y.wrapping_mul(668_265_263)) as u32;
    let h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    (h ^ (h >> 16)) as f64 / 4_294_967_296.0
}

fn noise(x: f64, y: f64) -> f64 {
    noise_on(hash, x, y)
}

/// Smooth noise over random values at whole places.
#[inline(always)]
fn noise_on(hash: impl Fn(i32, i32) -> f64, x: f64, y: f64) -> f64 {
    let (i, j) = (floor(x), floor(y));
    let (f, g) = (x - i as f64, y - j as f64);
    let (u, v) = (f * f * (3.0 - 2.0 * f), g * g * (3.0 - 2.0 * g));
    let (a, b, c, d) = (
        hash(i, j),
        hash(i + 1, j),
        hash(i, j + 1),
        hash(i + 1, j + 1),
    );
    a + (b - a) * u + (c - a) * v + (a - b - c + d) * u * v
}

/// Half the breadth of a koi along its length.
const HALF: [(f64, f64); 12] = [
    (0.0, 0.046),
    (0.025, 0.060),
    (0.06, 0.073),
    (0.12, 0.089),
    (0.20, 0.106),
    (0.30, 0.120),
    (0.40, 0.119),
    (0.52, 0.104),
    (0.65, 0.080),
    (0.78, 0.054),
    (0.90, 0.036),
    (1.0, 0.030),
];

fn half(s: f64) -> f64 {
    let t = &HALF;
    let last = t.len() - 1;
    if s <= t[0].0 {
        return t[0].1;
    }
    let Some(i) = (1..=last).find(|&i| s <= t[i].0) else {
        return t[last].1;
    };
    let ((a, p), (b, q)) = (t[i - 1], t[i]);
    let k = (s - a) / (b - a);
    let (o, n) = (t[i.saturating_sub(2)], t[(i + 1).min(last)]);
    let m0 = (q - o.1) / (b - o.0) * (b - a);
    let m1 = (n.1 - p) / (n.0 - a) * (b - a);
    let k2 = k * k;
    let k3 = k2 * k;
    p * (2.0 * k3 - 3.0 * k2 + 1.0)
        + m0 * (k3 - 2.0 * k2 + k)
        + q * (3.0 * k2 - 2.0 * k3)
        + m1 * (k3 - k2)
}

// ---- time

/// From 0 to 1 at an even speed, with a soft start and a soft stop.
fn glide(u: f64) -> f64 {
    let r = 0.32;
    let u = cl(u);
    let v = 1.0 / (1.0 - r);
    let f = |x: f64| v * (x / 2.0 - r / (2.0 * PI) * (PI * x / r).sin());
    if u < r {
        f(u)
    } else if u > 1.0 - r {
        1.0 - f(1.0 - u)
    } else {
        v * (u - r / 2.0)
    }
}

/// How far the koi have swum: out, a rest, and all the way back, rewound.
fn clock(t: f64) -> f64 {
    let t = ((t % LOOP) + LOOP) % LOOP;
    if t < 0.6 {
        0.0
    } else if t < 12.0 {
        glide((t - 0.6) / 11.4)
    } else if t < 13.4 {
        1.0
    } else if t < 23.4 {
        1.0 - glide((t - 13.4) / 10.0)
    } else {
        0.0
    }
}

// ---- koi

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Gold,
    Black,
    Kohaku,
}

struct Koi {
    kind: Kind,
    long: f64,
    /// Where along its path the head is, at the start and at the end.
    from: f64,
    to: f64,
    /// Where its shadow falls.
    shadow: (f64, f64),
    phase: f64,
    path: Path,
}

struct Path {
    x: Vec<f64>,
    y: Vec<f64>,
    d: Vec<f64>,
}

impl Path {
    fn new(p: &[(f64, f64)]) -> Self {
        let n = p.len() as i32 - 1;
        let g = |j: i32| {
            let beyond = |a: (f64, f64), b: (f64, f64)| (2.0 * a.0 - b.0, 2.0 * a.1 - b.1);
            if j < 0 {
                beyond(p[0], p[1])
            } else if j > n {
                beyond(p[n as usize], p[n as usize - 1])
            } else {
                p[j as usize]
            }
        };
        let cr = |a: f64, b: f64, c: f64, d: f64, t: f64| {
            0.5 * (2.0 * b
                + (c - a) * t
                + (2.0 * a - 5.0 * b + 4.0 * c - d) * t * t
                + (3.0 * b - a - 3.0 * c + d) * t * t * t)
        };
        let (mut x, mut y, mut d) = (vec![], vec![], vec![0.0]);
        for i in 0..n {
            let q = [g(i - 1), g(i), g(i + 1), g(i + 2)];
            for k in 0..40 {
                let t = k as f64 / 40.0;
                x.push(cr(q[0].0, q[1].0, q[2].0, q[3].0, t));
                y.push(cr(q[0].1, q[1].1, q[2].1, q[3].1, t));
            }
        }
        for i in 1..x.len() {
            d.push(d[i - 1] + (x[i] - x[i - 1]).hypot(y[i] - y[i - 1]));
        }
        Path { x, y, d }
    }

    fn at(&self, d: f64) -> (f64, f64) {
        let (mut a, mut b) = (0, self.d.len() - 1);
        while b - a > 1 {
            let m = (a + b) >> 1;
            if self.d[m] <= d {
                a = m;
            } else {
                b = m;
            }
        }
        let k = (d - self.d[a]) / (self.d[b] - self.d[a]);
        (mix(self.x[a], self.x[b], k), mix(self.y[a], self.y[b], k))
    }
}

fn school() -> Vec<Koi> {
    vec![
        Koi {
            kind: Kind::Gold,
            long: 42.0,
            path: Path::new(&[
                (198.0, -3.0),
                (156.0, 7.0),
                (120.0, 15.0),
                (86.0, 18.8),
                (58.0, 20.8),
                (35.0, 29.0),
                (19.0, 46.0),
                (12.0, 71.0),
                (8.0, 95.0),
            ]),
            from: 126.0,
            to: 171.0,
            shadow: (7.0, 10.0),
            phase: 1.9,
        },
        Koi {
            kind: Kind::Black,
            long: 47.0,
            path: Path::new(&[
                (233.0, 11.0),
                (208.0, 35.0),
                (183.0, 55.0),
                (159.0, 70.0),
                (133.0, 78.5),
                (107.0, 80.0),
                (81.0, 83.0),
                (53.0, 93.0),
                (21.0, 109.0),
            ]),
            from: 124.0,
            to: 162.0,
            shadow: (7.0, 11.0),
            phase: 0.4,
        },
        Koi {
            kind: Kind::Kohaku,
            long: 58.0,
            path: Path::new(&[
                (-70.0, 41.5),
                (-28.0, 61.5),
                (10.0, 71.5),
                (42.0, 71.5),
                (70.0, 62.5),
                (96.0, 47.9),
                (124.0, 39.7),
                (152.0, 45.0),
                (176.0, 59.5),
                (200.0, 81.5),
            ]),
            from: 170.0,
            to: 225.0,
            shadow: (8.0, 13.0),
            phase: 0.0,
        },
    ]
}

/// The markings: `s` runs from nose to tail, `n` from -1 to 1 across.
fn skin(kind: Kind, s: f64, n: f64) -> u8 {
    // how far inside the nearest of some ovals: middle, then the two radii
    let blobs = |list: &[[f64; 4]]| {
        let square = |[cs, cn, rs, rn]: &[f64; 4]| {
            let (a, b) = ((s - cs) / rs, (n - cn) / rn);
            a * a + b * b
        };
        1.0 - list.iter().map(square).fold(f64::MAX, f64::min).sqrt()
    };
    // the waviness of an outline; it reaches 0.28 at most, so far from the outline there is no need to work it out
    let wob = |m: f64, a: f64, b: f64| {
        if m.abs() > 0.3 {
            return 0.0;
        }
        0.42 * (noise(s * 11.0 + a, n * 1.7 + b) - 0.5)
            + 0.14 * (noise(s * 30.0 + b, n * 4.0 + a) - 0.5)
    };
    match kind {
        Kind::Gold => GOLD,
        Kind::Kohaku => {
            let m = blobs(&[
                [0.108, 0.05, 0.064, 0.74],
                [0.345, -0.35, 0.13, 0.95],
                [0.435, 0.20, 0.075, 0.72],
                [0.655, 0.30, 0.085, 0.85],
                [0.72, -0.10, 0.05, 0.7],
                [0.90, 0.0, 0.030, 0.8],
            ]);
            if m + wob(m, 3.0, 9.0) > 0.0 {
                RED
            } else {
                WHITE
            }
        }
        Kind::Black => {
            let m = blobs(&[
                [0.335, 0.42, 0.115, 0.80],
                [0.625, -0.30, 0.095, 0.85],
                [0.70, 0.25, 0.045, 0.6],
                [0.90, 0.0, 0.040, 1.5],
            ]);
            if m + 0.8 * wob(m, 30.0, 4.0) > 0.0 {
                WHITE
            } else {
                BLACK
            }
        }
    }
}

/// One koi at one moment.
struct Pose {
    long: f64,
    ph: f64,
    /// The path under the fish, 207 points from a little before the nose to well past the tail.
    under: Vec<(f64, f64)>,
    fans: [Net; 4],
    tail: Net,
    body: Net,
    back: Net,
}

impl Pose {
    fn new(f: &Koi, p: f64, sway: f64) -> Self {
        let (d, long) = (mix(f.from, f.to, p), f.long);
        let none = || Net {
            nu: 0,
            nv: 0,
            at: vec![],
        };
        let mut g = Pose {
            long,
            ph: 2.0 * PI * d / (long * 0.62) + f.phase,
            under: (-3..=203)
                .map(|i| f.path.at(d - i as f64 / 100.0 * long))
                .collect(),
            fans: [none(), none(), none(), none()],
            tail: none(),
            body: none(),
            back: none(),
        };
        let sc = 0.10 * (g.ph * 0.5 + 0.6).sin() + 0.05 * sway;
        g.fans = [
            g.fan(0.55, 1.0, 0.185, 0.60, 1.32, sc * 0.6),
            g.fan(0.55, -1.0, 0.185, 0.60, 1.32, -sc * 0.6),
            g.fan(0.245, 1.0, 0.31, 0.16, 1.18, sc),
            g.fan(0.245, -1.0, 0.31, 0.16, 1.18, -sc),
        ];
        g.tail = g.tail();
        g.body = g.body();
        g.back = g.back();
        g
    }

    /// A paired fin: root on the flank, a rounded fan of rays held out sideways and swept back by the water.
    fn fan(&self, s0: f64, side: f64, reach: f64, a0: f64, a1: f64, scull: f64) -> Net {
        let long = self.long;
        let [x, y, hx, hy] = self.fr(s0, 0.0);
        let w = half(s0) * long * 0.78;
        let (rx, ry) = (-hy * side, hx * side);
        Net::new(
            12,
            16,
            |u| 0.09 * sin(u * 3.0 - self.ph * 0.5 + side),
            |v| reach * long * (1.06 - 0.56 * v.powf(1.15) - 0.16 * sm(0.16, 0.0, v)),
            |u, v, bend, l| {
                let root = (v - 0.3) * 0.060 * long;
                let a = mix(a0, a1, v) + scull + u * u * (0.42 + 0.10 * v) + bend;
                let (out, back) = (w + cos(a) * l * u, root + sin(a) * l * u);
                (x + rx * out - hx * back, y + ry * out - hy * back)
            },
        )
    }

    /// One wide forked veil. Every ray follows the body's own path, the outer rays longest and latest, so it trails and
    /// folds.
    fn tail(&self) -> Net {
        Net::new(
            24,
            28,
            |u| u.powf(0.8),
            |v| {
                let e = (v * 2.0 - 1.0).abs();
                0.33 + 0.27 * e.powf(1.5) - 0.10 * sm(0.80, 1.0, e)
            },
            |u, v, open, l| {
                let q = v * 2.0 - 1.0;
                let lag = u * (0.30 + 0.40 * q.abs()) + 0.20 * u * q;
                let [x, y, hx, hy] = self.fr(0.975 + l * u, lag);
                let fold = sin(q * 5.2 - self.ph + 3.5 * u);
                let o = self.long * (0.026 * q * (1.0 - u) + open * (0.170 * q + 0.030 * fold));
                (x - hy * o, y + hx * o)
            },
        )
    }

    fn body(&self) -> Net {
        Net::new(
            56,
            10,
            |s| {
                let ends = cl(s / 0.045 + 0.10) * cl((1.0 - s) / 0.05 + 0.08);
                (self.fr(s, 0.0), half(s) * self.long * ends.sqrt())
            },
            |v| v * 2.0 - 1.0,
            |_, _, ([x, y, hx, hy], w), n| (x - hy * n * w, y + hx * n * w),
        )
    }

    /// The back fin, folded to one side by the swing of the body.
    fn back(&self) -> Net {
        let lean = self.long * (0.022 + 0.030 * (self.ph - 2.0 * PI * 0.92 * 0.6 - 0.6).sin());
        Net::new(
            20,
            4,
            |u| (PI * (u * 0.86 + 0.10).min(1.0)).sin().powf(0.7),
            |_| (),
            |u, v, height, _| {
                let [x, y, hx, hy] = self.fr(0.36 + 0.36 * u + 0.05 * v, 0.0);
                let o = lean * v * height;
                (x - hy * o, y + hx * o)
            },
        )
    }

    /// Born at the head, it travels to the tail; past the body it goes on into the veil.
    fn wave(&self, s: f64, lag: f64) -> f64 {
        let q = s.min(1.30);
        self.long * (0.010 + 0.020 * s + 0.064 * q * q) * sin(self.ph - 2.0 * PI * 0.92 * s - lag)
    }

    /// Place and heading `[x, y, hx, hy]`; the right side is `(-hy, hx)`.
    fn fr(&self, s: f64, lag: f64) -> [f64; 4] {
        let q = (s * 100.0).clamp(0.0, 200.0 - 1e-6);
        let (i, k) = (q as usize, q - (q as usize) as f64);
        let t = &self.under[i..i + 7];
        let (x, y) = (mix(t[3].0, t[4].0, k), mix(t[3].1, t[4].1, k));
        let (tx, ty) = (t[1].0 - t[6].0, t[1].1 - t[6].1);
        let l = len(tx, ty);
        let o = self.wave(s, lag);
        let g = (self.wave(s - 0.01, lag) - self.wave(s + 0.01, lag)) / (0.02 * self.long);
        let (hx, hy) = (tx / l, ty / l);
        let m = len(1.0, g);
        [x - hy * o, y + hx * o, (hx - hy * g) / m, (hy + hx * g) / m]
    }
}

/// One strip of skin or fin: a grid of points with two coordinates, `nu` steps along and `nv` across.
struct Net {
    nu: usize,
    nv: usize,
    at: Vec<(f64, f64)>,
}

impl Net {
    /// `along` and `across` work out what only depends on one of the two coordinates.
    fn new<A, B>(
        nu: usize,
        nv: usize,
        along: impl Fn(f64) -> A,
        across: impl Fn(f64) -> B,
        pt: impl Fn(f64, f64, &A, &B) -> (f64, f64),
    ) -> Self {
        let across: Vec<(f64, B)> = (0..=nv)
            .map(|j| j as f64 / nv as f64)
            .map(|v| (v, across(v)))
            .collect();
        let mut at = Vec::with_capacity((nu + 1) * (nv + 1));
        for i in 0..=nu {
            let u = i as f64 / nu as f64;
            let a = along(u);
            at.extend(across.iter().map(|(v, b)| pt(u, *v, &a, b)));
        }
        Net { nu, nv, at }
    }
}

/// Paints a net by a function of its coordinates. `scale` is 1 on the picture's own grid and `SS` on the fine one.
fn sheet(net: &Net, shift: (f64, f64), scale: usize, mut paint: impl FnMut(usize, f64, f64)) {
    let (nu, nv) = (net.nu, net.nv);
    let (w, h, m) = (W * scale, H * scale, nv + 1);
    // the page keeps these in a Float32Array
    let fit = |v: f64| (v * scale as f64) as f32 as f64;
    let grid: Vec<[f64; 2]> = net
        .at
        .iter()
        .map(|p| [fit(p.0 + shift.0), fit(p.1 + shift.1)])
        .collect();
    let mut tri = |a: (usize, f64, f64), b: (usize, f64, f64), c: (usize, f64, f64)| {
        let ([ax, ay], [bx, by], [cx, cy]) = (grid[a.0], grid[b.0], grid[c.0]);
        let d = (bx - ax) * (cy - ay) - (cx - ax) * (by - ay);
        if d.abs() < 1e-7 {
            return;
        }
        let first = |v: f64| -floor(0.5 - v).min(0) as usize;
        let end = |v: f64, n: usize| (floor(v - 0.5) + 1).clamp(0, n as i32) as usize;
        let (x0, x1) = (first(ax.min(bx).min(cx)), end(ax.max(bx).max(cx), w));
        let (y0, y1) = (first(ay.min(by).min(cy)), end(ay.max(by).max(cy), h));
        let d = 1.0 / d;
        for y in y0..y1 {
            let py = y as f64 + 0.5 - ay;
            let (qy, ry) = ((cx - ax) * py, (bx - ax) * py);
            // a column is small, and only an `i32` is turned into a float in one step
            let at = |x: i32| {
                let px = x as f64 + 0.5 - ax;
                ((px * (cy - ay) - qy) * d, (ry - px * (by - ay)) * d)
            };
            // the triangles are a few pixels wide: which ones are inside is found without a branch, 64 at a time
            for x0 in (x0..x1).step_by(64) {
                let mut inside = 0u64;
                for k in 0..(x1 - x0).min(64) as i32 {
                    let (q, r) = at(x0 as i32 + k);
                    let on = (q >= -1e-4) & (r >= -1e-4) & (q + r <= 1.0001);
                    inside |= (on as u64) << k;
                }
                while inside != 0 {
                    let x = x0 + inside.trailing_zeros() as usize;
                    inside &= inside - 1;
                    let (q, r) = at(x as i32);
                    paint(
                        y * w + x,
                        a.1 + (b.1 - a.1) * q + (c.1 - a.1) * r,
                        a.2 + (b.2 - a.2) * q + (c.2 - a.2) * r,
                    );
                }
            }
        }
    };
    for i in 0..nu {
        for j in 0..nv {
            let a = i * m + j;
            let (u0, u1) = (i as f64 / nu as f64, (i + 1) as f64 / nu as f64);
            let (v0, v1) = (j as f64 / nv as f64, (j + 1) as f64 / nv as f64);
            let (b, c, d) = ((a + 1, u0, v1), (a + m, u1, v0), (a + m + 1, u1, v1));
            tri((a, u0, v0), c, b);
            tri(c, d, b);
        }
    }
}

/// What the solid things are painted on, and the shadows below them.
struct Paint {
    /// Fine: the material, how light it is, how dense a veil lies there (stale where there is no kind) and of which kind.
    mat: Vec<u8>,
    lev: Vec<f32>,
    fa: Vec<f32>,
    fm: Vec<u8>,
    shade: Vec<f32>,
    petal: Petal,
}

impl Paint {
    /// Fins and tail: thin, they let what is below show through.
    fn veil(&mut self, net: &Net, kind: u8, alpha: impl Fn(f64, f64) -> f64) {
        let (mat, fa, fm) = (&mut self.mat, &mut self.fa, &mut self.fm);
        sheet(net, (0.0, 0.0), SS, |i, u, v| {
            let a = alpha(u, v);
            if a <= 0.0 || mat[i] != 0 && a < 0.5 {
                return;
            }
            mat[i] = 0;
            fa[i] = a as f32;
            fm[i] = kind;
        });
    }

    fn shadow(&mut self, f: &Koi, g: &Pose) {
        let shade = &mut self.shade;
        for net in g.fans.iter().chain([&g.tail]) {
            sheet(net, f.shadow, 1, |i, _, _| shade[i] = shade[i].max(0.6));
        }
        sheet(&g.body, f.shadow, 1, |i, _, _| shade[i] = 1.0);
    }

    fn koi(&mut self, f: &Koi, g: &Pose) {
        let kind = if f.kind == Kind::Gold {
            GOLD_VEIL
        } else {
            WHITE_VEIL
        };
        for (net, n) in g.fans.iter().zip([3.0, 3.0, 4.0, 4.0]) {
            self.veil(net, kind, |u, v| {
                (0.44
                    + 0.34 * (1.0 - u)
                    + 0.22 * rays(v, n) * (0.35 + 0.65 * u)
                    + 0.26 * sm(0.12, 0.0, v))
                    * sm(1.0, 0.93, u)
            });
        }
        self.veil(&g.tail, kind, |u, v| {
            let q = v * 2.0 - 1.0;
            let fold = cos(q * 5.2 - g.ph + 3.5 * u);
            (0.40 + 0.34 * (1.0 - u) + 0.24 * rays(v + 0.02 * u, 5.0) * (0.3 + 0.7 * u)
                - 0.16 * fold * u
                + 0.20 * sm(0.90, 1.0, q.abs()))
                * sm(1.0, 0.95, u)
        });

        let along: Vec<_> = (0..64)
            .map(|i| g.fr((i as f64 + 0.5) / 64.0, 0.0))
            .collect();
        let (mat, lev, fa) = (&mut self.mat, &mut self.lev, &mut self.fa);
        sheet(&g.body, (0.0, 0.0), SS, |i, s, v| {
            let [_, _, hx, hy] = along[((s * 64.0) as usize).min(63)];
            let n = v * 2.0 - 1.0;
            let m = skin(f.kind, s, n);
            mat[i] = m;
            lev[i] = flank(f.kind, m, g.long, s, n, hx, hy) as f32;
            fa[i] = 0.0;
        });
        sheet(&g.back, (0.0, 0.0), SS, |i, _, v| {
            if mat[i] != 0 {
                lev[i] = (lev[i] as f64 + if v < 0.30 { -0.16 } else { 0.12 }) as f32;
            }
        });
    }

    fn leaves(&mut self, p: f64, sway: f64) {
        for [cx0, cy0, r, an] in PADS {
            let cx = cx0 + 0.5 * (p * 5.0 + an).sin() + 0.25 * sway;
            let cy = cy0 + 0.4 * (p * 4.0 + an * 2.0).cos();
            let turn = an + 0.03 * (p * 6.0 + an).sin();
            for (i, x, y) in around(cx, cy, [-r - 1.0, r + 1.0, -r - 1.0, r + 1.0]) {
                let d = len(x, y) / r;
                if d > 1.02 {
                    continue;
                }
                // the page wraps the angle with one more arc tangent
                let a = y.atan2(x) - turn;
                let a = a - 2.0 * PI * floor(a / (2.0 * PI) + 0.5) as f64;
                // the rim waves by a fiftieth, which matters only close to it
                let ed = if d * r > 0.98 * r - 1.05 {
                    1.0 - 0.02 * sin(a * 7.0 + an)
                } else {
                    1.02
                };
                if d > ed || a.abs() < 0.19 * (1.0 - 0.35 * d) && d > 0.10 {
                    continue;
                }
                let k = rest(a / (2.0 * PI) * 11.0 + 11.5);
                let vein = (k - 0.5).abs() / 11.0 * 2.0 * PI * d * r;
                let li = (x * 0.6 + y * 0.7) / r;
                let mut l = 0.34 - 0.26 * sm(0.05, 0.95, li);
                if vein < 0.58 && d < 0.90 && d > 0.07 {
                    l += 0.34 * (1.0 - 0.35 * sm(-0.2, 0.9, li));
                }
                if d < 0.075 {
                    l = 0.95;
                }
                if d * r > ed * r - 1.05 {
                    l = if li < 0.25 {
                        0.68 + 0.32 * sm(0.1, -0.7, li)
                    } else {
                        0.40
                    };
                }
                self.solid(i, LEAF, l);
            }
        }
    }

    /// Three rings of cupped petals, cream at the heart and rose at the tips, seen a little from one side.
    fn flower(&mut self, p: f64, sway: f64) {
        let fx = 169.0 + 0.4 * (p * 5.0 + 2.0).sin() + 0.2 * sway;
        let fy = 23.0 + 0.35 * (p * 4.0 + 1.0).cos();
        for (n, rr, ww, o, b, ox) in [
            (9.0, 16.2, 0.27, 0.22, 0.62, 0.0),
            (8.0, 12.2, 0.30, 0.57, 0.84, -0.4),
            (7.0, 8.0, 0.36, 0.12, 1.02, -0.8),
        ] {
            for q in 0..n as usize {
                let q = q as f64;
                let a: f64 = o + q / n * 2.0 * PI + 0.10 * (q * 2.4 + n).sin();
                let (ca, sa) = (a.cos(), a.sin());
                let r = rr * (1.0 + 0.06 * (q * 3.7 + n).sin()) * (1.0 - 0.12 * sa);
                // no petal is broader than this on either side of its middle
                let broad = ww * r * 1.95 * 0.4;
                let (ex, ey) = (broad * sa.abs(), broad * ca.abs());
                let area = [
                    (r * ca).min(0.0) - ex,
                    (r * ca).max(0.0) + ex,
                    (r * sa).min(0.0) - ey,
                    (r * sa).max(0.0) + ey,
                ];
                for (i, x, y) in around(fx + ox, fy + ox * 1.2, area) {
                    let u = (x * ca + y * sa) / r;
                    let v = -x * sa + y * ca;
                    if u <= 0.0 || u >= 1.0 || v.abs() > broad {
                        continue;
                    }
                    let low = v * (-sa * 0.6 + ca * 0.75) > 0.0;
                    let rim = if low { 0.80 } else { 0.25 };
                    // the breadth from the table will do, except where the pixel lies on one of the two lines
                    let mut w = ww * r * 1.95 * self.petal.at(u);
                    let inside = w - v.abs();
                    if inside.abs() < 0.03 || (inside - rim).abs() < 0.03 {
                        w = ww * r * 1.95 * Petal::exact(u);
                    }
                    if v.abs() > w {
                        continue;
                    }
                    let l = if w - v.abs() < rim {
                        0.02
                    } else {
                        let rib = if v.abs() < 0.4 && u < 0.8 { 0.10 } else { 0.0 };
                        b - 0.50 * u * u + 0.16 - 0.14 * (ca * 0.6 + sa * 0.7) + rib
                    };
                    self.solid(i, PETAL, l);
                }
            }
        }
        for (i, x, y) in around(fx - 1.0, fy - 1.2, [-4.0, 4.0, -4.0, 4.0]) {
            let d = len(x, y);
            if d < 2.2 {
                let l = if d < 1.1 {
                    0.98
                } else {
                    0.52 - 0.10 * (x + y) / 2.0
                };
                self.solid(i, GOLD, l);
            }
        }
    }

    fn solid(&mut self, i: usize, mat: u8, lev: f64) {
        self.mat[i] = mat;
        self.lev[i] = lev as f32;
        self.fa[i] = 0.0;
    }
}

/// Half the breadth of a petal along its length, in 1024 steps. Between them it is off by at most 0.0024, and that only at
/// the very ends; the largest petal multiplies this by 10.5, so the error stays below 0.03 of a cell.
struct Petal(Vec<f64>);

impl Petal {
    fn new() -> Self {
        Petal((0..=1025).map(|i| Self::exact(i as f64 / 1024.0)).collect())
    }

    fn exact(u: f64) -> f64 {
        u.powf(0.62) * (1.0 - u).max(0.0).powf(0.72)
    }

    fn at(&self, u: f64) -> f64 {
        let i = (u * 1024.0) as usize;
        mix(self.0[i], self.0[i + 1], rest(u * 1024.0))
    }
}

fn rays(v: f64, n: f64) -> f64 {
    0.5 + 0.5 * cos(v * n * 2.0 * PI)
}

/// How light the body is at one place.
fn flank(kind: Kind, m: u8, long: f64, s: f64, n: f64, hx: f64, hy: f64) -> f64 {
    let [lx, ly, lz] = LIGHT;
    let z = (1.0 - n * n).max(0.0).sqrt();
    let (nx, ny) = (-hy * n, hx * n);
    let side = nx * lx + ny * ly;
    let mut l = 0.30 + 0.62 * (side + z * lz).max(0.0) + 0.10 * z;
    let hl = (nx * lx * 0.7 + ny * ly * 0.7 + z * 0.83).max(0.0).powi(18);
    l += 0.26 * hl;
    if s > 0.20 && s < 0.95 {
        // scales
        let (a, b) = (s * long * 0.62, n * 3.1 * (1.0 - 0.35 * s));
        let e = if a as i32 & 1 != 0 { 0.5 } else { 0.0 };
        let sc = len(rest(a) - 0.15, rest(rest(b + e) + 1.0) - 0.5);
        l += if kind == Kind::Gold { 0.17 } else { 0.07 } * (0.42 - sc);
    }
    // gill cover
    l -= 0.20 * sm(0.018, 0.0, (s - 0.205 - 0.030 * (1.0 - n * n)).abs()) * sm(0.15, 0.5, n.abs());
    if s < 0.19 {
        l += 0.05;
    }
    // soft hollow of the cheek; the eyes are not seen from above
    l -= 0.10 * sm(0.45, 0.85, n.abs()) * sm(0.055, 0.0, (s - 0.10).abs());
    if m == BLACK {
        l = 0.10
            + 0.80 * cl(l - 0.34).powf(1.1)
            + 0.30 * hl
            + 0.42 * sm(0.72, 0.98, n.abs()) * sm(-0.2, 0.5, side)
            + 0.46
                * sm(0.26, 0.16, s)
                * sm(0.74, 0.95, n.abs()).max(sm(0.035, 0.0, s))
                * sm(0.5, -0.2, side);
    }
    l
}

/// The fine pixels near a place, from left to right and top to bottom, with their distance from it in cells.
fn around(
    cx: f64,
    cy: f64,
    [left, right, top, bottom]: [f64; 4],
) -> impl Iterator<Item = (usize, f64, f64)> {
    let ss = SS as f64;
    let span = move |from: f64, to: f64, n: usize| {
        (from * ss).max(0.0) as usize..((to * ss).ceil().max(0.0) as usize).min(n)
    };
    span(cy + top, cy + bottom, SH).flat_map(move |y| {
        span(cx + left, cx + right, SW).map(move |x| {
            (
                y * SW + x,
                (x as f64 + 0.5) / ss - cx,
                (y as f64 + 0.5) / ss - cy,
            )
        })
    })
}

/// Lotus pads: middle, radius, and where the cut points.
const PADS: [[f64; 4]; 5] = [
    [186.0, 13.0, 18.0, 2.5],
    [160.0, 4.0, 10.5, 0.9],
    [197.0, 37.0, 9.0, 3.6],
    [7.0, 95.0, 14.0, 5.4],
    [30.0, 101.0, 9.0, 4.3],
];

// ---- pond

/// Pale round stones.
fn stones() -> Vec<f32> {
    let mut floor = Vec::with_capacity(FW * FH);
    for y in 0..FH {
        for x in 0..FW {
            let (x, y) = (x as f64, y as f64);
            let wx = x + 4.0 * noise(x * 0.05, y * 0.05);
            let wy = y + 4.0 * noise(x * 0.05 + 9.0, y * 0.05 + 4.0);
            let (mut b, mut b2, mut id, mut ox, mut oy) = (9.0, 9.0, 0.0, 0.0, 0.0);
            let (u, v) = (wx / 15.0, wy / 10.5);
            let (i, j) = (u.floor() as i32, v.floor() as i32);
            for q in -1..2 {
                for p in -1..2 {
                    let cx = (i + p) as f64 + 0.18 + 0.64 * hash(i + p, j + q);
                    let cy = (j + q) as f64 + 0.18 + 0.64 * hash(i + p + 77, j + q);
                    let d = (u - cx).hypot(v - cy);
                    if d < b {
                        b2 = b;
                        b = d;
                        id = hash(i + p + 5, j + q + 9);
                        ox = u - cx;
                        oy = v - cy;
                    } else if d < b2 {
                        b2 = d;
                    }
                }
            }
            let e = sm(0.02, 0.34, b2 - b);
            floor.push(
                (e * (0.56 + 0.42 * (id - 0.4) + 0.34 * (-ox * 0.7 - oy * 0.9)) - 0.05 * (1.0 - e))
                    as f32,
            );
        }
    }
    floor
}

/// The random values under the light net, kept: there the noise is asked for 80,000 times a frame.
struct Lattice(Vec<f64>);

impl Lattice {
    const W: i32 = 72;
    const H: i32 = 40;

    fn new() -> Self {
        let row = |y| (0..Self::W).map(move |x| hash(x, y));
        Lattice((0..Self::H).flat_map(row).collect())
    }

    fn noise(&self, x: f64, y: f64) -> f64 {
        let at = |x: i32, y: i32| {
            if (0..Self::W).contains(&x) && (0..Self::H).contains(&y) {
                self.0[(y * Self::W + x) as usize]
            } else {
                hash(x, y)
            }
        };
        noise_on(at, x, y)
    }

    /// Light net: bright threads where two slow noises meet.
    fn caustic(&self, x: f64, y: f64, t: f64) -> f64 {
        let a = self.noise(x + t * 0.5, y - t * 0.22);
        let b = self.noise(
            x * 1.03 + 9.3 - t * 0.35,
            y * 1.03 - 4.1 + a * 0.55 + t * 0.3,
        );
        cl(1.0 - (a - b).abs() * 7.5)
    }
}

/// Rings that open as time runs and close when it is rewound.
fn ring(x: f64, y: f64, p: f64) -> (f64, f64) {
    let (mut gx, mut gy) = (0.0, 0.0);
    for (cx, cy, b) in [(150.0, 26.0, 0.10), (52.0, 48.0, 0.52)] {
        let q = p - b;
        if q <= 0.0 {
            continue;
        }
        let (dx, dy) = (x - cx, y - cy);
        let (r, big) = (len(dx, dy) + 1e-3, q * 78.0);
        let e = big - r;
        if !(-3.0..=17.0).contains(&e) {
            continue;
        }
        let a = sm(-3.0, 1.0, e)
            * sm(17.0, 4.0, e)
            * sm(80.0, 25.0, big)
            * sm(0.0, 4.0, big)
            * (e * 1.05).cos();
        gx += a * dx / r;
        gy += a * dy / r;
    }
    (gx, gy)
}

/// Two passes of a box `2 r + 1` wide, both ways.
fn blur(a: &mut [f32], tmp: &mut [f32], r: usize) {
    let n = (2 * r + 1) as f64;
    for _ in 0..2 {
        for (from, to) in a.as_chunks::<W>().0.iter().zip(tmp.as_chunks_mut::<W>().0) {
            for (x, v) in to.iter_mut().enumerate() {
                let sum: f64 = (0..=2 * r)
                    .map(|d| from[(x + d).saturating_sub(r).min(W - 1)] as f64)
                    .sum();
                *v = (sum / n) as f32;
            }
        }
        for (y, to) in a.as_chunks_mut::<W>().0.iter_mut().enumerate() {
            let mut sum = [0f64; W];
            for d in 0..=2 * r {
                let from = (y + d).saturating_sub(r).min(H - 1) * W;
                for (s, &v) in sum.iter_mut().zip(&tmp[from..from + W]) {
                    *s += v as f64;
                }
            }
            for (v, s) in to.iter_mut().zip(sum) {
                *v = (s / n) as f32;
            }
        }
    }
}

// ---- inks

/// Printed tones from dark to light: colour and dot size.
type Ramp = Vec<(Rgb, f32)>;

/// Radii in cells of the dot sizes 0 to 4.
const R5: [f32; 5] = [0.0, 0.17, 0.27, 0.37, 0.485];

/// Every material is a ramp; the plate under a solid thing is one darker tone of itself. Index 0 is the water.
struct Inks {
    ground: Rgb,
    plate: [Rgb; 7],
    ramp: [Ramp; 9],
}

impl Inks {
    fn new(dark: bool) -> Self {
        let or = |d: u32, l: u32| if dark { d } else { l };
        let white = [
            or(0xa3b8b4, 0x6b98a4),
            or(0xcdd9d1, 0xc2d6da),
            0xf1f3e6,
            0xfffef6,
        ];
        let red = [0xa92c17, 0xdc4722, 0xfb6433, 0xff9560];
        let gold = [0xa86a17, 0xdc9a2a, 0xfdc452, 0xffeaa4];
        let black = [0x060d13, 0x1b2f3a, 0x4f7582];
        let leaf = [
            or(0x143a2a, 0x2a6547),
            or(0x225c3d, 0x40865c),
            or(0x3f8450, 0x66ab70),
            or(0x8cc177, 0xacd495),
        ];
        let petal = [0xd17d90, 0xf0a9b0, 0xfcd9d4, 0xfffef6];
        let sizes = |tones: &[(u32, usize)]| -> Ramp {
            tones.iter().map(|&(c, s)| (hex(c), R5[s])).collect()
        };
        let full = |tones: [u32; 4]| sizes(&tones.map(|c| (c, 4)));
        let water = if dark {
            [
                (0x0f3a40, 1),
                (0x0f3a40, 2),
                (0x14484d, 2),
                (0x14484d, 3),
                (0x1a5c5c, 3),
                (0x24756f, 3),
                (0x3a978a, 3),
                (0x66b7a2, 3),
                (0xa3d8bb, 3),
                (0xe2f4d8, 4),
            ]
        } else {
            [
                (0x2f6d72, 4),
                (0x4a898a, 4),
                (0x4a898a, 3),
                (0x6ba59f, 3),
                (0x6ba59f, 2),
                (0xa9d3c5, 1),
                (0xa9d3c5, 2),
                (0xc9e5d6, 3),
                (0xe4f3e2, 3),
                (0xfbfdf0, 4),
            ]
        };
        let [w0, w1, w2, w3] = white;
        let white_veil = if dark {
            [(0x66b7a2, 2), (w0, 3), (w1, 3), (w2, 4), (w3, 4)]
        } else {
            [(w0, 3), (w1, 3), (w1, 4), (w2, 4), (w3, 4)]
        };
        let [g0, g1, g2, g3] = gold;
        Inks {
            ground: hex(or(0x0a2126, 0x8fc0b6)),
            plate: [
                0,
                or(white[0], 0xa4c3c8),
                red[0],
                gold[0],
                black[0],
                leaf[0],
                petal[0],
            ]
            .map(hex),
            ramp: [
                sizes(&water),
                full(white),
                full(red),
                full(gold),
                sizes(&[
                    (black[0], 4),
                    (black[0], 4),
                    (black[1], 4),
                    (black[2], 4),
                    (white[0], 4),
                ]),
                full(leaf),
                full(petal),
                sizes(&white_veil),
                sizes(&[(g0, 3), (g1, 3), (g2, 3), (g2, 4), (g3, 4)]),
            ],
        }
    }
}

/// The dither, 0 to 15.
const BAY: [u8; 16] = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];

pub struct Port {
    koi: Vec<Koi>,
    floor: Vec<f32>,
    lattice: Lattice,
    /// How near a cell is to the light middle of the pond.
    pool: Vec<f64>,
    /// Cells under the shadows of the pads.
    under_pads: Vec<bool>,
    inks: [Inks; 2],
    logo: Vec<LogoDot>,
    paint: Paint,
    // a cell each: the material, its level and share of the cell, the kind of veil and its density
    m: Vec<u8>,
    l: Vec<f32>,
    c: Vec<f32>,
    fm: Vec<u8>,
    fl: Vec<f32>,
    halo: Vec<f32>,
    edge: Vec<bool>,
    tmp: Vec<f32>,
}

impl Port {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        let cells = || (0..N).map(|j| ((j % W) as f64, (j / W) as f64));
        let raw = unpack(include_bytes!("../assets/koi-logo.z"));
        let n = raw.len() / 4;
        Port {
            koi: school(),
            floor: stones(),
            lattice: Lattice::new(),
            pool: cells()
                .map(|(x, y)| {
                    let (a, b) = ((x - 92.0) / 104.0, (y - 44.0) / 62.0);
                    (-(a * a) - b * b).exp()
                })
                .collect(),
            under_pads: cells()
                .map(|(x, y)| {
                    PADS.iter()
                        .any(|[cx, cy, r, _]| (x - cx - 5.0).hypot(y - cy - 7.0) < *r)
                })
                .collect(),
            inks: [Inks::new(false), Inks::new(true)],
            logo: (0..n)
                .map(|i| {
                    let x = (raw[i] as f64 + 0.5) * LOGO_PITCH - LOGO_WIDTH / 2.0;
                    let y = (raw[n + i] as f64 - 24.5) * LOGO_PITCH;
                    let r = u16::from_le_bytes([raw[2 * n + i], raw[3 * n + i]]);
                    LogoDot {
                        x: x as f32,
                        y: y as f32,
                        r: r as f32 / 32768.0,
                        ..LogoDot::default()
                    }
                })
                .collect(),
            paint: Paint {
                mat: vec![0; SW * SH],
                lev: vec![0.0; SW * SH],
                fa: vec![0.0; SW * SH],
                fm: vec![0; SW * SH],
                shade: vec![0.0; N],
                petal: Petal::new(),
            },
            m: vec![0; N],
            l: vec![0.0; N],
            c: vec![0.0; N],
            fm: vec![0; N],
            fl: vec![0.0; N],
            halo: vec![0.0; N],
            edge: vec![false; N],
            tmp: vec![0.0; N],
        }
    }

    /// Shadows, koi, pads and flower at three times the size, then brought down to cells.
    fn solids(&mut self, p: f64, sway: f64) {
        let o = &mut self.paint;
        o.mat.fill(0);
        o.fm.fill(0);
        o.shade.fill(0.0);
        let poses: Vec<Pose> = self.koi.iter().map(|f| Pose::new(f, p, sway)).collect();
        for (f, g) in self.koi.iter().zip(&poses) {
            o.shadow(f, g);
        }
        for (s, &u) in o.shade.iter_mut().zip(&self.under_pads) {
            if u {
                *s = 1.0;
            }
        }
        blur(&mut o.shade, &mut self.tmp, 1);
        for (f, g) in self.koi.iter().zip(&poses) {
            o.koi(f, g);
        }
        o.leaves(p, sway);
        o.flower(p, sway);

        for j in 0..N {
            let rows = [0, SW, 2 * SW].map(|v| j / W * SS * SW + j % W * SS + v);
            if rows
                .iter()
                .all(|&i| o.mat[i..i + SS] == [0; SS] && o.fm[i..i + SS] == [0; SS])
            {
                (self.m[j], self.l[j], self.c[j]) = (0, 0.0, 0.0);
                (self.fm[j], self.fl[j]) = (0, 0.0);
                continue;
            }
            let (mut count, mut sum) = ([0u8; 9], [0f32; 9]);
            let (mut veil, mut kind, mut total) = (0.0, 0, 0);
            for i in rows {
                for i in i..i + SS {
                    let m = o.mat[i] as usize;
                    if m != 0 {
                        count[m] += 1;
                        sum[m] += o.lev[i];
                        total += 1;
                    } else if o.fm[i] != 0 && o.fa[i] > 0.0 {
                        veil += o.fa[i] as f64;
                        kind = o.fm[i];
                    }
                }
            }
            let mut b = 0;
            for m in 1..7 {
                if count[m] > count[b] {
                    b = m;
                }
            }
            self.m[j] = if total >= 3 { b as u8 } else { 0 };
            self.l[j] = if b != 0 {
                sum[b] / count[b] as f32
            } else {
                0.0
            };
            self.c[j] = total as f32 / 9.0;
            self.fm[j] = kind;
            self.fl[j] = (veil / 9.0) as f32;
        }

        // a lone cell that juts out of a colour patch joins the patch around it, so markings keep a clean outline
        for y in 1..H - 1 {
            for j in y * W + 1..y * W + W - 1 {
                let m = self.m[j];
                if ![WHITE, RED, BLACK].contains(&m) {
                    continue;
                }
                let near = [j - 1, j + 1, j - W, j + W].map(|j| self.m[j]);
                let like = |k: u8| near.iter().filter(|&&n| n == k).count();
                if like(m) > 1 {
                    continue;
                }
                if let Some(k) = [WHITE, RED, BLACK]
                    .into_iter()
                    .find(|&k| k != m && like(k) > 1)
                {
                    self.m[j] = k;
                    if m == BLACK {
                        self.l[j] = 0.75;
                    } else if k == BLACK {
                        self.l[j] = 0.15;
                    }
                }
            }
        }
    }

    /// On pale water the fish need company: the water deepens by a tone around them, and every pale edge gets a thin cool
    /// contour.
    fn company(&mut self) {
        for j in 0..N {
            let on = (WHITE..LEAF).contains(&self.m[j]) || self.fl[j] as f64 > 0.14;
            self.halo[j] = if on { 1.0 } else { 0.0 };
        }
        let h = &self.halo;
        for (j, edge) in self.edge.iter_mut().enumerate() {
            let (x, y) = (j % W, j / W);
            *edge = h[j] != 0.0
                && (x > 0 && h[j - 1] == 0.0
                    || x < W - 1 && h[j + 1] == 0.0
                    || y > 0 && h[j - W] == 0.0
                    || y < H - 1 && h[j + W] == 0.0);
        }
        blur(&mut self.halo, &mut self.tmp, 4);
    }

    fn floor_at(&self, x: f64, y: f64) -> f64 {
        let (x, y) = (x + 8.0, y + 8.0);
        let i = floor(x).clamp(0, FW as i32 - 2);
        let j = floor(y).clamp(0, FH as i32 - 2);
        let (f, g) = (x - i as f64, y - j as f64);
        let k = j as usize * FW + i as usize;
        let at = |k: usize| self.floor[k] as f64;
        mix(
            mix(at(k), at(k + 1), f),
            mix(at(k + FW), at(k + FW + 1), f),
            g,
        )
    }
}

impl Theme for Port {
    fn id(&self) -> &'static str {
        "koi"
    }

    fn name(&self) -> &'static str {
        "Koi"
    }

    fn credit(&self) -> &'static str {
        "Our own drawing. Lettering after Gwendolyn by Robert Leuschke (OFL)."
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
                page: hex(0x081214),
                field: hex(0x0e1d20),
                text: hex(0xe6efe6),
                dim: hex(0x7b908d),
                accent: hex(0xff7a4d),
                cursor: hex(0xff6a3c),
            }
        } else {
            Look {
                page: hex(0xeef2e8),
                field: hex(0xe0e8dc),
                text: hex(0x12363a),
                dim: hex(0x53665f),
                accent: hex(0xb0381a),
                cursor: hex(0xd9482a),
            }
        }
    }

    /// Written in from left to right, the dot of the i in the colour of a koi.
    fn logo(&self, dark: bool, t: f64) -> Logo {
        let ink = hex(if dark { 0xe4f0e6 } else { 0x17505a });
        let dot = self.look(dark).cursor;
        let part = |d: &LogoDot| d.x as f64 / LOGO_WIDTH + 0.5;
        Logo(
            self.logo
                .iter()
                .map(|d| LogoDot {
                    alpha: cl((t - 0.55 * part(d)) / 0.4) as f32,
                    ink: if d.y < -35.0 && part(d) > 0.50 && part(d) < 0.62 {
                        dot
                    } else {
                        ink
                    },
                    ..*d
                })
                .filter(|d| d.alpha > 0.0)
                .collect(),
        )
    }

    crate::kit::draw_quickly!();
}

impl Port {
    #[inline(always)]
    fn picture(&mut self, dark: bool, t: f64, plate: &mut Plate) {
        let (p, sway) = (clock(t), (2.0 * PI * t / LOOP * 3.0).sin());
        self.solids(p, sway);
        if dark {
            self.halo.fill(0.0);
            self.edge.fill(false);
        } else {
            self.company();
        }

        let inks = &self.inks[dark as usize];
        plate.clear(inks.ground);
        // the plates first, all of them, then the dots on top
        for j in 0..N {
            let m = self.m[j];
            if m != 0 {
                let thin = self.edge[j] && (m == WHITE || m == RED && self.c[j] < 0.6);
                let ink = if thin {
                    inks.ramp[WHITE as usize][0].0
                } else {
                    inks.plate[m as usize]
                };
                let r = 0.72 * (self.c[j] as f64).sqrt();
                plate.mark(j % W, j / W, r as f32, ink, Shape::Soft);
            }
        }

        let ct = p * 7.0 + 0.25 * sway;
        let by_x: Vec<(f64, f64)> = (0..W)
            .map(|x| {
                let x = x as f64;
                (
                    0.5 * (x * 0.11 - ct * 0.7).sin(),
                    0.7 * (x * 0.13 + ct * 0.8).sin(),
                )
            })
            .collect();
        for yi in 0..H {
            let y = yi as f64;
            let by_y = 0.9 * (y * 0.16 + ct * 0.9).sin();
            for xi in 0..W {
                let (j, x) = (yi * W + xi, xi as f64);
                let b = (BAY[(yi & 3) * 4 + (xi & 3)] as f64 + 0.5) / 16.0 - 0.5;
                let (m, edge) = (self.m[j], self.edge[j]);
                let (mut ramp, mut l, mut q) = (0, 0.0, 1.0);
                let spread;
                if m != 0 {
                    ramp = m;
                    l = self.l[j] as f64;
                    q = (self.c[j] as f64).sqrt();
                    spread = if m == LEAF || m == PETAL { 0.5 } else { 0.80 };
                    if edge && m < GOLD {
                        if m == WHITE || self.c[j] < 0.6 {
                            ramp = WHITE;
                            l = 0.0;
                        } else {
                            l -= 0.25;
                        }
                    } else if !dark && m == WHITE {
                        l = l.max(0.3);
                    }
                } else if self.fl[j] as f64 > 0.14 + 0.10 * b {
                    ramp = self.fm[j];
                    l = self.fl[j] as f64 * 1.12 - 0.10;
                    spread = 0.55;
                    if !dark && ramp == WHITE_VEIL {
                        l = if edge { 0.12 } else { l + 0.16 };
                    }
                } else {
                    spread = 0.62;
                }
                if ramp == 0 {
                    let (rx, ry) = ring(x, y, p);
                    let (wx, wy) = (by_y + by_x[xi].0, by_x[xi].1);
                    let n1 = self.lattice.caustic(
                        x * 0.066 + rx * 0.16 + 3.0,
                        y * 0.088 + ry * 0.16 + 5.0,
                        ct * 0.35,
                    );
                    let n2 = self.lattice.caustic(
                        x * 0.115 + rx * 0.2 + 31.0,
                        y * 0.15 + ry * 0.2 + 17.0,
                        ct * 0.5,
                    );
                    let net = n1 * n1 * 0.75 + n2 * n2 * 0.30;
                    let pool = self.pool[j];
                    l = 0.22
                        + 0.27 * pool
                        + 0.47
                            * self.floor_at(x + wx + rx * 2.2, y + wy + ry * 2.2)
                            * (0.52 + 0.48 * pool);
                    l += 0.62 * net * (0.40 + 0.60 * pool) * (1.0 - 0.65 * l);
                    l *= 1.0 - if dark { 0.70 } else { 0.86 } * self.paint.shade[j] as f64;
                    if !dark {
                        l = (l - 0.45) * 1.22 + 0.40;
                        l = if l > 0.66 { 0.66 + (l - 0.66) * 0.6 } else { l }
                            - 0.27 * self.halo[j] as f64;
                    }
                    l += -(rx * LIGHT[0] + ry * LIGHT[1]) * 0.34;
                    l = l as f32 as f64;
                }
                let ramp = &inks.ramp[ramp as usize];
                let last = (ramp.len() - 1) as f64;
                let (ink, r) = ramp[(l * last + b * spread + 0.5).clamp(0.0, last) as usize];
                plate.mark(xi, yi, (r as f64 * q) as f32, ink, Shape::Soft);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(koi: &mut Port, dark: bool, t: f64) -> Plate {
        let mut plate = Plate::default();
        koi.draw(dark, t, &mut plate);
        plate
    }

    /// FNV-1a over everything a plate says; radii to a thousandth of a cell.
    fn print(plate: &Plate) -> u64 {
        let ground = plate.ground.iter().flatten().copied();
        let marks = plate.marks.iter().flat_map(|m| {
            let ([a, b], [c, d]) = (
                m.cell.to_le_bytes(),
                ((m.r * 1024.0).round() as u16).to_le_bytes(),
            );
            [a, b, c, d, m.ink[0], m.ink[1], m.ink[2], m.shape as u8]
        });
        ground.chain(marks).fold(0xcbf2_9ce4_8422_2325, |h, b| {
            (h ^ b as u64).wrapping_mul(0x0100_0000_01b3)
        })
    }

    /// These plates were held against the original page and agreed with it.
    #[test]
    fn plates_stay_as_approved() {
        let mut koi = Port::new();
        for (dark, t, want) in [
            (true, 0.3, 0xf1f7_3704_cff9_0ee4),
            (true, 6.5, 0x4891_f335_4ed8_ef65),
            (true, 17.5, 0xe521_1d91_d68c_8a4b),
            (false, 6.5, 0xc9e1_500a_6da5_d561),
            (false, 13.0, 0xff76_36c5_2de5_46a1),
            (false, 21.0, 0xa7c4_cc45_ed9e_a511),
        ] {
            let got = print(&draw(&mut koi, dark, t));
            assert_eq!(got, want, "dark {dark}, t {t}: {got:#x}");
        }
    }

    #[test]
    fn the_short_sine_is_exact_enough() {
        for i in -4000..4000 {
            let x = i as f64 * 0.0173;
            assert!((sin(x) - x.sin()).abs() < 1e-12, "sine of {x}");
            assert!((cos(x) - x.cos()).abs() < 1e-12, "cosine of {x}");
        }
    }

    #[test]
    fn the_loop_closes() {
        let mut koi = Port::new();
        for dark in [true, false] {
            for t in [0.0, 5.0, 19.25] {
                let (a, b) = (draw(&mut koi, dark, t), draw(&mut koi, dark, t + LOOP));
                assert!(
                    a.marks == b.marks && a.ground == b.ground,
                    "dark {dark}, t {t}"
                );
            }
            // no jump at the seam: the last moment is the first
            let (a, b) = (draw(&mut koi, dark, LOOP - 1e-7), draw(&mut koi, dark, 0.0));
            assert_eq!(print(&a), print(&b));
        }
    }

    #[test]
    fn the_name_is_written_in() {
        let koi = Port::new();
        assert_eq!(koi.logo(true, 0.0).0.len(), 0);
        assert!(koi.logo(true, 0.4).0.len() < 821);
        let whole = koi.logo(true, 1.0).0;
        assert_eq!(whole.len(), 821);
        assert!(whole.iter().all(|d| d.alpha == 1.0));
    }
}
