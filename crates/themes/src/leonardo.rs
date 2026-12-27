//! Leonardo's machines: the great wing of Codex Atlanticus f. 858 r, every stroke traced, and the aerial screw of Paris Ms. B f. 83 v,
//! rebuilt in space, both moving. The original is docs/design/themes/leonardo.html; names and order of the drawing follow it.
//!
//! Three samples a cell each way: skins are filled as grids of triangles, the pen lays its strokes over them, and the sum of a cell
//! picks a tone. Of the wing everything that does not move is worked out once: how far each point swings, and how late.

use crate::kit::{hex, unpack};
use crate::{H, Logo, LogoDot, Look, Plate, Rgb, Shape, Theme, W};
use std::f64::consts::{PI, TAU};

const N: usize = W * H;
const SS: usize = 3;
const S: f64 = SS as f64;
const SW: usize = W * SS;
const SH: usize = H * SS;
const NN: usize = SW * SH;

type P2 = [f64; 2];
type P3 = [f64; 3];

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

/// `Math.round`
fn round(v: f64) -> f64 {
    (v + 0.5).floor()
}

fn hash(x: i32, y: i32) -> f64 {
    let h = x
        .wrapping_mul(374_761_393)
        .wrapping_add(y.wrapping_mul(668_265_263)) as u32;
    let h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    (h ^ (h >> 16)) as f64 / 4_294_967_296.0
}

fn noise(x: f64, y: f64) -> f64 {
    let (i, j) = (x.floor(), y.floor());
    let (f, g) = (x - i, y - j);
    let (u, v) = (f * f * (3.0 - 2.0 * f), g * g * (3.0 - 2.0 * g));
    let (i, j) = (i as i32, j as i32);
    let (a, b) = (hash(i, j), hash(i + 1, j));
    if v == 0.0 {
        return a + (b - a) * u;
    }
    let (c, d) = (hash(i, j + 1), hash(i + 1, j + 1));
    a + (b - a) * u + (c - a) * v + (a - b - c + d) * u * v
}

// ---------------------------------------------------------------- palette

/// Colour and size of dot, 0 to 4.
type Tone = (u32, u8);

/// What a skin is printed on, then its tones from shadow to light.
struct Cloth(u32, [Tone; 6]);

struct Inks {
    look: [u32; 6],
    ground: u32,
    logo: u32,
    paper: [Tone; 5],
    ink: [Tone; 6],
    hat: [Tone; 2],
    skin: Cloth,
    sail: Cloth,
}

const LIGHT: Inks = Inks {
    look: [0xefe4cb, 0xe4d6b6, 0x38220f, 0x79664a, 0xa2401f, 0xa2401f],
    ground: 0xe6d6b4,
    logo: 0x38200f,
    paper: [
        (0xd5bf95, 2),
        (0xd5bf95, 1),
        (0xe6d6b4, 0),
        (0xf0e4c8, 1),
        (0xf0e4c8, 2),
    ],
    ink: [
        (0xb5905c, 2),
        (0x8d6138, 2),
        (0x8d6138, 3),
        (0x5d3a1e, 3),
        (0x38220f, 3),
        (0x38220f, 4),
    ],
    hat: [(0xd2b888, 2), (0xb08a50, 3)],
    skin: Cloth(
        0xd3b27c,
        [
            (0x8a5a31, 3),
            (0xa87543, 3),
            (0xc1935b, 3),
            (0xc1935b, 2),
            (0xe6cf9f, 2),
            (0xefddb6, 3),
        ],
    ),
    sail: Cloth(
        0xddc18c,
        [
            (0x73461f, 4),
            (0x8f5c30, 4),
            (0xb07f49, 3),
            (0xc79d63, 2),
            (0xefdfba, 3),
            (0xf9efd6, 4),
        ],
    ),
};

const DARK: Inks = Inks {
    look: [0x0a0e19, 0x141c2c, 0xf3e6c8, 0x8b8a86, 0xeeb05c, 0xe8803f],
    ground: 0x101828,
    logo: 0xf6d79a,
    paper: [
        (0x0b111e, 2),
        (0x0b111e, 1),
        (0x101828, 0),
        (0x1a2539, 1),
        (0x1a2539, 2),
    ],
    ink: [
        (0x7d6440, 2),
        (0xa98045, 2),
        (0xc99a55, 3),
        (0xe6b96c, 3),
        (0xf8d791, 3),
        (0xfff0c6, 4),
    ],
    hat: [(0x0a0f1b, 3), (0x33486a, 3)],
    skin: Cloth(
        0x3a2a24,
        [
            (0x211d2a, 3),
            (0x5c3c2a, 3),
            (0x925e32, 3),
            (0xbf8541, 3),
            (0xdcaa5a, 3),
            (0xf6d28c, 3),
        ],
    ),
    sail: Cloth(
        0x4c3829,
        [
            (0x2a2230, 4),
            (0x6b482f, 3),
            (0xa57440, 3),
            (0xd3a25c, 3),
            (0xefcb88, 4),
            (0xffefc4, 4),
        ],
    ),
};

fn inks(dark: bool) -> &'static Inks {
    if dark { &DARK } else { &LIGHT }
}

// ---------------------------------------------------------------- time: runs forward, rests, runs back along the same path

const LOOP: f64 = 26.0;

fn glide(u: f64) -> f64 {
    const R: f64 = 0.15;
    let (u, v) = (cl(u), 1.0 / (1.0 - R));
    let f = |x: f64| v * (x / 2.0 - R / (2.0 * PI) * (PI * x / R).sin());
    if u < R {
        f(u)
    } else if u > 1.0 - R {
        1.0 - f(1.0 - u)
    } else {
        v * (u - R / 2.0)
    }
}

fn clock(t: f64) -> f64 {
    let t = t.rem_euclid(LOOP);
    if t < 0.2 {
        0.0
    } else if t < 13.4 {
        glide((t - 0.2) / 13.2)
    } else if t < 15.0 {
        1.0
    } else if t < 25.9 {
        1.0 - glide((t - 15.0) / 10.9)
    } else {
        0.0
    }
}

// ---------------------------------------------------------------- sheets of the picture, three samples to a cell

/// A smooth function from 0 to 1, looked up instead of worked out: off by less than a millionth.
struct Table(Vec<[f64; 2]>);

impl Table {
    const STEPS: f64 = 2048.0;

    fn new(f: impl Fn(f64) -> f64) -> Self {
        let f = |i: usize| f(i as f64 / Self::STEPS);
        Table((0..=2048).map(|i| [f(i), f(i + 1) - f(i)]).collect())
    }

    fn at(&self, x: f64) -> f64 {
        let x = cl(x) * Self::STEPS;
        let i = x as usize;
        let [a, d] = self.0[i];
        a + d * (x - i as f64)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    None,
    Skin,
    Sail,
}

/// One sample of a skin: how light it is, and which.
#[derive(Clone, Copy)]
struct Fill {
    l: f32,
    kind: Kind,
}

const BARE: Fill = Fill {
    l: 0.0,
    kind: Kind::None,
};

const FAR: f32 = -1e9;

struct Sheets {
    ink: Vec<f32>,
    fill: Vec<Fill>,
    z: Vec<f32>,
    /// The grid of the skin being stretched, in samples.
    grid: Vec<[f32; 3]>,
    /// Length of the stroke up to each of its points.
    run: Vec<f64>,
}

/// How the pen is held.
struct Pen {
    seed: f64,
    /// Even pressure: no swelling, no thin ends.
    flat: bool,
    /// Fresh ink at the end that is being drawn.
    wet: bool,
    /// Goes behind what lies nearer than its own depth plus this.
    bias: Option<f64>,
}

const fn pen(seed: usize) -> Pen {
    Pen {
        seed: seed as f64,
        flat: false,
        wet: false,
        bias: None,
    }
}

impl Pen {
    const fn flat(self) -> Pen {
        Pen { flat: true, ..self }
    }

    const fn wet(self) -> Pen {
        Pen { wet: true, ..self }
    }

    const fn deep(self, bias: f64) -> Pen {
        Pen {
            bias: Some(bias),
            ..self
        }
    }
}

fn even(_: f64) -> f64 {
    1.0
}

impl Sheets {
    fn new() -> Self {
        Sheets {
            ink: vec![0.0; NN],
            fill: vec![BARE; NN],
            z: vec![FAR; NN],
            grid: vec![],
            run: vec![],
        }
    }

    /// One stroke through `p`: `w` its width in cells, `k` how dark, drawn up to the part `b`; `swell` widens it along its way.
    fn stroke(&mut self, p: &[P3], w: f64, k: f64, b: f64, o: Pen, swell: impl Fn(f64) -> f64) {
        if b <= 0.0 {
            return;
        }
        let mut len = 0.0;
        self.run.clear();
        self.run.push(0.0);
        for s in p.windows(2) {
            len += (s[1][0] - s[0][0]).hypot(s[1][1] - s[0][1]);
            self.run.push(len);
        }
        if len == 0.0 {
            return;
        }
        let end = b * len;
        let wide = |s: f64| {
            let e = s.min(len - s);
            let hand = if o.flat {
                1.0
            } else {
                (0.80 + 0.40 * noise(s * 0.16 + o.seed * 7.3, o.seed))
                    * (0.45 + 0.55 * sm(0.0, (len * 0.2).min(5.0), e))
            };
            w * S / 2.0 * hand * swell(s / len)
        };
        let wet = if o.wet && b < 1.0 { 0.35 } else { 0.0 };
        let mut last = wide(0.0);
        for (s, d) in p.windows(2).zip(self.run.windows(2)) {
            let (p, q) = (s[0], s[1]);
            if d[1] <= 0.0 || d[0] >= end {
                continue;
            }
            let l = if d[1] > d[0] { d[1] - d[0] } else { 1e-6 };
            let f1 = ((end - d[0]) / l).min(1.0);
            let (ax, ay) = (p[0] * S, p[1] * S);
            let (bx, by) = (mix(p[0], q[0], f1) * S, mix(p[1], q[1], f1) * S);
            let (s0, s1) = (d[0], mix(d[0], d[1], f1));
            let (za, zb) = (p[2], mix(p[2], q[2], f1));
            // both segments that meet in a point are as wide there
            let (wa, wb) = (last, wide(s1));
            last = wb;
            let m = wa.max(wb) + 1.0;
            let (dx, dy) = (bx - ax, by - ay);
            let l2 = dx * dx + dy * dy + 1e-9;
            let from = |a: f64, b: f64| (a.min(b) - m).floor().max(0.0) as usize;
            let to = |a: f64, b: f64, n: usize| ((a.max(b) + m).ceil() + 1.0).clamp(0.0, n as f64);
            let (x0, x1) = (from(ax, bx), to(ax, bx, SW) as usize);
            let (y0, y1) = (from(ay, by), to(ay, by, SH) as usize);
            if x0 >= x1 {
                continue;
            }
            // nothing is inked further than this from the middle of the stroke
            let reach = (wa.max(wb) + 0.5).max(0.0).powi(2);
            for y in y0..y1 {
                let v = y as f64 + 0.5 - ay;
                let row = y * SW + x0..y * SW + x1;
                let z = &self.z[row.clone()];
                for (i, (ink, &z)) in self.ink[row].iter_mut().zip(z).enumerate() {
                    let u = (x0 + i) as f64 + 0.5 - ax;
                    let t = cl((u * dx + v * dy) / l2);
                    let (ex, ey) = (u - dx * t, v - dy * t);
                    let e = ex * ex + ey * ey;
                    if e >= reach {
                        continue;
                    }
                    let c = mix(wa, wb, t) + 0.5 - e.sqrt();
                    if c <= 0.0 {
                        continue;
                    }
                    if let Some(bias) = o.bias
                        && mix(za, zb, t) + bias < z as f64
                    {
                        continue;
                    }
                    let fresh = if wet > 0.0 {
                        wet * sm(7.0, 0.0, end - mix(s0, s1, t))
                    } else {
                        0.0
                    };
                    let v = c.min(1.0) * (k + fresh);
                    if v > *ink as f64 {
                        *ink = v as f32;
                    }
                }
            }
        }
    }

    /// One stretched skin of `nu` by `nv` patches: `pt` says where a point of it is, `paint` how light. `paint` also learns which side
    /// is seen, and may leave a hole. With `deep` it hides what is farther away, ink too.
    fn skin(
        &mut self,
        (nu, nv): (usize, usize),
        kind: Kind,
        deep: bool,
        mut pt: impl FnMut(f64, f64) -> P3,
        paint: impl Fn(f64, f64, bool) -> Option<f64>,
    ) {
        let m = nv + 1;
        let (fu, fv) = (nu as f64, nv as f64);
        self.grid.clear();
        for i in 0..=nu {
            for j in 0..=nv {
                let p = pt(i as f64 / fu, j as f64 / fv);
                self.grid
                    .push([(p[0] * S) as f32, (p[1] * S) as f32, p[2] as f32]);
            }
        }
        for i in 0..nu {
            for j in 0..nv {
                let at = |i: usize, j: usize| {
                    let g = self.grid[i * m + j].map(f64::from);
                    (g, i as f64 / fu, j as f64 / fv)
                };
                let (a, b, c, d) = (at(i, j), at(i, j + 1), at(i + 1, j), at(i + 1, j + 1));
                for (a, b, c) in [(a, c, b), (c, d, b)] {
                    let ([ax, ay, az], ua, va) = a;
                    let ([bx, by, bz], ub, vb) = b;
                    let ([cx, cy, cz], uc, vc) = c;
                    let det = (bx - ax) * (cy - ay) - (cx - ax) * (by - ay);
                    if det.abs() < 1e-7 {
                        continue;
                    }
                    let from = |a: f64, b: f64, c: f64| (a.min(b).min(c) - 0.5).ceil().max(0.0);
                    let to = |a: f64, b: f64, c: f64, n: usize| {
                        ((a.max(b).max(c) - 0.5).floor() + 1.0).clamp(0.0, n as f64) as usize
                    };
                    let (x0, x1) = (from(ax, bx, cx) as usize, to(ax, bx, cx, SW));
                    let (y0, y1) = (from(ay, by, cy) as usize, to(ay, by, cy, SH));
                    let (qx, qy) = ((cy - ay) / det, (cx - ax) / det);
                    let (rx, ry) = ((by - ay) / det, (bx - ax) / det);
                    let over = [1.0 / qx, -1.0 / rx, 1.0 / (rx - qx)];
                    for y in y0..y1 {
                        let v = y as f64 + 0.5 - ay;
                        // the part of the row between the three edges, a hair too wide
                        let (mut lo, mut hi) = (x0 as f64, x1 as f64);
                        for (k, over, c) in [
                            (qx, over[0], v * qy - 1.1e-4),
                            (-rx, over[1], -v * ry - 1.1e-4),
                            (rx - qx, over[2], v * (ry - qy) - 1.00011),
                        ] {
                            let x = c * over + ax - 0.5;
                            if k > 0.0 {
                                lo = lo.max(x);
                            } else if k < 0.0 {
                                hi = hi.min(x + 1.0);
                            }
                        }
                        for x in lo as usize..(hi + 1.0) as usize {
                            if x < x0 || x >= x1 {
                                continue;
                            }
                            let u = x as f64 + 0.5 - ax;
                            let (q, r) = (u * qx - v * qy, v * ry - u * rx);
                            if q < -1e-4 || r < -1e-4 || q + r > 1.0001 {
                                continue;
                            }
                            let j = y * SW + x;
                            let depth = az + (bz - az) * q + (cz - az) * r;
                            if deep && depth <= self.z[j] as f64 {
                                continue;
                            }
                            let u = ua + (ub - ua) * q + (uc - ua) * r;
                            let v = va + (vb - va) * q + (vc - va) * r;
                            if let Some(l) = paint(u, v, det > 0.0) {
                                self.fill[j] = Fill { l: l as f32, kind };
                                if deep {
                                    self.ink[j] = 0.0;
                                    self.z[j] = depth as f32;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------- the great wing. Every stroke was traced from Codex Atlanticus f. 858 r, in pixels of the scan

const RIB: [&[P2]; 8] = [
    &[
        [500., 120.],
        [450., 97.],
        [400., 81.],
        [300., 70.],
        [200., 64.],
        [100., 69.],
        [0., 79.],
        [-120., 98.],
        [-260., 135.],
    ],
    &[
        [500., 119.],
        [450., 107.],
        [400., 104.],
        [300., 118.],
        [200., 152.],
        [100., 198.],
        [0., 258.],
        [-110., 336.],
        [-230., 450.],
    ],
    &[
        [500., 140.],
        [450., 146.],
        [400., 160.],
        [350., 195.],
        [290., 238.],
        [230., 285.],
        [180., 340.],
        [137., 405.],
        [100., 470.],
        [78., 525.],
        [66., 600.],
        [64., 655.],
    ],
    &[
        [537., 180.],
        [500., 190.],
        [450., 220.],
        [400., 262.],
        [355., 325.],
        [330., 385.],
        [300., 455.],
        [275., 522.],
        [255., 590.],
        [240., 680.],
        [235., 755.],
    ],
    &[
        [578., 208.],
        [534., 258.],
        [500., 330.],
        [480., 390.],
        [470., 470.],
        [466., 560.],
        [468., 640.],
        [480., 720.],
        [505., 780.],
    ],
    &[
        [620., 235.],
        [604., 270.],
        [595., 330.],
        [598., 420.],
        [610., 480.],
        [632., 545.],
        [665., 620.],
        [705., 690.],
        [752., 747.],
    ],
    &[
        [666., 250.],
        [664., 300.],
        [670., 355.],
        [695., 420.],
        [740., 500.],
        [790., 550.],
        [850., 605.],
        [928., 655.],
    ],
    &[
        [752., 268.],
        [765., 320.],
        [795., 380.],
        [850., 440.],
        [920., 505.],
        [980., 545.],
        [1036., 577.],
    ],
];
const LEAF: &[P2] = &[
    [100., 80.],
    [200., 92.],
    [280., 110.],
    [340., 132.],
    [400., 160.],
    [470., 208.],
    [535., 258.],
    [560., 295.],
    [595., 330.],
    [640., 355.],
    [700., 373.],
    [770., 381.],
    [822., 384.],
];
const ARM: &[P2] = &[
    [500., 130.],
    [535., 185.],
    [580., 218.],
    [640., 250.],
    [700., 270.],
    [750., 284.],
    [830., 294.],
    [900., 290.],
    [962., 282.],
];
const ROPE: &[P2] = &[
    [500., 120.],
    [560., 150.],
    [640., 180.],
    [735., 205.],
    [838., 216.],
];
const POST: &[P2] = &[
    [772., 40.],
    [800., 110.],
    [835., 192.],
    [865., 265.],
    [888., 334.],
];
const WIRE: [&[P2]; 2] = [
    &[
        [105., 85.],
        [155., 172.],
        [230., 285.],
        [330., 388.],
        [470., 475.],
        [560., 520.],
        [630., 547.],
        [700., 551.],
        [800., 546.],
        [868., 539.],
        [908., 531.],
    ],
    &[
        [137., 405.],
        [200., 455.],
        [275., 522.],
        [350., 565.],
        [468., 620.],
        [560., 642.],
        [650., 652.],
    ],
];
const HINGE: &[P2] = &[
    [500., 118.],
    [497., 160.],
    [500., 195.],
    [515., 230.],
    [535., 258.],
];

/// Catmull and Rom's spline through `p`, cut into `n` equal lengths.
fn curve(p: &[P2], n: usize) -> Vec<P2> {
    let m = p.len() - 1;
    let past = |a: P2, b: P2| [2.0 * a[0] - b[0], 2.0 * a[1] - b[1]];
    let mut g = vec![past(p[0], p[1])];
    g.extend_from_slice(p);
    g.push(past(p[m], p[m - 1]));
    let mut f = vec![];
    for q in g.windows(4) {
        for k in 0..12 {
            let t = k as f64 / 12.0;
            f.push([0, 1].map(|i| {
                let (a, b, c, d) = (q[0][i], q[1][i], q[2][i], q[3][i]);
                0.5 * (2.0 * b
                    + (c - a) * t
                    + (2.0 * a - 5.0 * b + 4.0 * c - d) * t * t
                    + (3.0 * b - a - 3.0 * c + d) * t * t * t)
            }));
        }
    }
    f.push(p[m]);
    let mut run = vec![0.0];
    for s in f.windows(2) {
        run.push(run[run.len() - 1] + (s[1][0] - s[0][0]).hypot(s[1][1] - s[0][1]));
    }
    let (mut k, all) = (0, run[run.len() - 1]);
    (0..=n)
        .map(|i| {
            let d = i as f64 / n as f64 * all;
            while k < f.len() - 2 && run[k + 1] < d {
                k += 1;
            }
            let e = (d - run[k]) / (run[k + 1] - run[k]);
            [mix(f[k][0], f[k + 1][0], e), mix(f[k][1], f[k + 1][1], e)]
        })
        .collect()
}

/// One beat of the wing: down it falls and folds a little, up it opens to the drawn shape.
fn beat(q: f64, lag: f64) -> f64 {
    (1.0 - (cl((q * (6.0 * PI + 2.4) - lag) / (6.0 * PI)) * 6.0 * PI).cos()) / 2.0
}

/// A point of the wing: where it is drawn, how far a full beat carries it, and how late the beat reaches it. Tips and hem follow late.
struct Joint {
    rest: P2,
    swing: [f64; 4],
    lag: f64,
}

impl Joint {
    fn new([x, y]: P2) -> Self {
        let d = ((880.0 - x) / 880.0).max(0.0);
        let h = ((y - 150.0) / 650.0).max(0.0) * sm(1000.0, 640.0, x);
        let a = d.powf(1.6);
        Joint {
            rest: [x, y],
            swing: [a, h, a * 170.0, d],
            lag: 1.2 * d + 1.2 * h,
        }
    }

    fn at(&self, q: f64, (rs, rc): (f64, f64)) -> P3 {
        const KX: f64 = 0.121;
        let (s, [a, h, fall, d]) = (beat(q, self.lag), self.swing);
        let x = self.rest[0] + s * a * 70.0 + s * h * 34.0 - 500.0;
        let y = self.rest[1] + s * fall - s * h * d * 150.0 - s * h * 26.0 - 118.0;
        [
            44.0 + KX * (x * rc - y * rs),
            9.0 + KX * (x * rs + y * rc),
            0.0,
        ]
    }
}

struct Wing {
    ribs: Vec<Vec<Joint>>,
    wires: Vec<Vec<Joint>>,
    leaf: Vec<Joint>,
    arm: Vec<Joint>,
    hinge: Vec<Joint>,
    rope: Vec<Joint>,
    post: Vec<Joint>,
    /// How light the skin is, `across[0] + along[0] + across[1] * along[1]`: from rib to rib, and from the hand to the hem.
    across: [Table; 2],
    along: [Table; 2],
}

impl Wing {
    fn new() -> Self {
        let cut = |p: &[P2], n| curve(p, n).into_iter().map(Joint::new).collect::<Vec<_>>();
        Wing {
            ribs: RIB.iter().map(|p| cut(p, 36)).collect(),
            wires: vec![cut(WIRE[0], 60), cut(WIRE[1], 40)],
            leaf: cut(LEAF, 60),
            arm: cut(ARM, 50),
            hinge: cut(HINGE, 12),
            rope: cut(ROPE, 40),
            post: cut(POST, 20),
            across: [
                Table::new(|v| 0.60 - 0.72 * (-v * 4.2).exp() - 0.16 * (-(1.0 - v) * 8.0).exp()),
                Table::new(|v| 0.46 * (-((v - 0.62) / 0.24).powi(2)).exp()),
            ],
            along: [
                Table::new(|u| -0.26 * sm(0.40, 0.0, u) - 0.12 * sm(0.72, 1.0, u)),
                Table::new(|u| sm(0.05, 0.55, u)),
            ],
        }
    }

    fn draw(&self, s: &mut Sheets, p: f64) {
        // the leaf is turned about the joint of the hand a little, so that the arm rises over the page
        let turn = (-0.13f64).sin_cos();
        let now = |c: &[Joint]| c.iter().map(|j| j.at(p, turn)).collect::<Vec<P3>>();
        let ribs: Vec<_> = self.ribs.iter().map(|c| now(c)).collect();
        // skin: seven panels, each hung between two ribs and cut out at the hem
        const DIP: [f64; 7] = [0.10, 0.20, 0.16, 0.13, 0.12, 0.13, 0.12];
        for (i, dip) in DIP.into_iter().enumerate() {
            let (a, b) = (&ribs[i], &ribs[i + 1]);
            let pt = |u: f64, v: f64| {
                let e = u * (1.0 - dip * 4.0 * v * (1.0 - v)) * 36.0;
                let k = (e.floor() as usize).min(35);
                let f = e - k as f64;
                let on = |i: usize| {
                    mix(
                        mix(a[k][i], a[k + 1][i], f),
                        mix(b[k][i], b[k + 1][i], f),
                        v,
                    )
                };
                [on(0), on(1), 0.0]
            };
            s.skin((18, 8), Kind::Skin, false, pt, |u, v, _| {
                let ([a, b], [c, d]) = (&self.across, &self.along);
                Some(a.at(v) + c.at(u) + b.at(v) * d.at(u))
            });
            let hem: Vec<_> = (0..=14).map(|k| pt(1.0, k as f64 / 14.0)).collect();
            s.stroke(&hem, 0.8, 0.55, 1.0, pen(i + 3), even);
        }
        for (i, c) in self.wires.iter().enumerate() {
            let late = 0.05 * i as f64;
            let drawn = sm(0.02 + late, 0.24 + late, p);
            s.stroke(&now(c), 0.95, 0.66, drawn, pen(31 + i).wet(), even);
        }
        const WIDE: [f64; 8] = [2.0, 1.6, 1.55, 1.6, 1.75, 1.7, 1.5, 1.4];
        for (i, (r, w)) in ribs.iter().zip(WIDE).enumerate() {
            s.stroke(r, w, 1.0, 1.0, pen(i + 1), |s| 1.12 - 0.55 * s);
        }
        s.stroke(&now(&self.leaf), 1.4, 0.9, 1.0, pen(12), even);
        s.stroke(&now(&self.arm), 2.8, 1.0, 1.0, pen(13).flat(), |s| {
            0.62 + 0.40 * s
        });
        s.stroke(&now(&self.hinge), 1.8, 1.0, 1.0, pen(14), even);
        // the rope, twisted: its strands run along it with the beat
        let run = beat(p, 0.6) * 7.0;
        s.stroke(&now(&self.rope), 1.4, 0.95, 1.0, pen(15).flat(), |s| {
            0.75 + 0.45 * ((s * 30.0 + run) * 2.0 * PI / 2.4).sin()
        });
        s.stroke(&now(&self.post), 2.6, 1.0, 1.0, pen(16).flat(), even);
    }
}

// ---------------------------------------------------------------- the aerial screw, Ms. B f. 83 v, built again in space so that it can turn

const CX: f64 = 156.5;
const TILT: f64 = 0.34;
const TURNS: f64 = 1.8;
const SEAMS: f64 = 10.0;
const FOOT: f64 = 83.0;
const RING: f64 = 16.5;
const NECK: f64 = 57.0;

fn top() -> f64 {
    (1.0 - TILT * TILT).sqrt()
}

/// `h`: height on the sheet, down is more. `a` grows from the right towards us, then to the left.
fn at(r: f64, a: f64, h: f64) -> P3 {
    let (s, c) = a.sin_cos();
    [
        CX + r * c,
        h + r * s * TILT,
        r * s * top() - h * TILT / top(),
    ]
}

fn line(a: P3, b: P3, n: usize) -> Vec<P3> {
    (0..=n)
        .map(|i| [0, 1, 2].map(|k| mix(a[k], b[k], i as f64 / n as f64)))
        .collect()
}

fn ring(r: f64, h: f64, n: usize, to: f64) -> Vec<P3> {
    (0..=n)
        .map(|i| at(r, mix(0.0, to, i as f64 / n as f64), h))
        .collect()
}

/// How far the rim of the sail stands from the mast.
fn width(u: f64) -> f64 {
    34.5 - 17.0 * u.powf(0.9)
}

/// How wide the sail is, against its next turn above.
fn ledge() -> Table {
    Table::new(|u| width(u) / width((u + 1.0 / TURNS).min(1.0)))
}

fn screw(s: &mut Sheets, ledge: &Table, p: f64) {
    // the sail swings a third of a turn round its best view, so it always reads as one rising spiral
    let an = 5.6 + 2.0 * PI / 3.0 * (p - 0.5);
    let un = mix(0.66, 1.0, sm(0.0, 0.34, p));
    // the platform, the frame and the mast
    for (r0, r1, h, l) in [
        (RING * 0.62, RING, FOOT, 0.60),
        (0.0, RING * 0.62, FOOT + 0.4, 0.16),
    ] {
        s.skin(
            (48, 2),
            Kind::Sail,
            true,
            |u, v| at(mix(r0, r1, v), u * 2.0 * PI, h),
            |u, _, _| Some(l + 0.12 * (u * 2.0 * PI - 2.6).cos()),
        );
    }
    s.skin(
        (40, 1),
        Kind::Sail,
        true,
        |u, v| at(RING, PI * u, FOOT + v * 2.4),
        |u, _, _| Some(0.10 + 0.22 * (-((u - 0.68) / 0.2).powi(2)).exp()),
    );
    let z = |seed| pen(seed).deep(0.6);
    s.stroke(&ring(RING, FOOT, 56, TAU), 1.0, 1.0, 1.0, z(70), even);
    s.stroke(&ring(RING, FOOT + 2.4, 40, PI), 1.1, 1.0, 1.0, z(71), even);
    s.stroke(
        &ring(RING * 0.62, FOOT, 56, TAU),
        0.7,
        0.8,
        1.0,
        z(72),
        even,
    );
    // four legs, tied at half height, turning with the mast
    for i in 0..4 {
        let a = an + i as f64 * PI / 2.0 + 1.2;
        let half = |a| at(RING * 0.40 + 1.5, a, mix(FOOT, NECK, 0.5));
        let leg = line(at(RING * 0.80, a, FOOT - 0.3), at(3.0, a, NECK), 8);
        s.stroke(&leg, 1.6, 1.0, 1.0, z(80 + i), even);
        let tie = line(half(a), half(a + PI / 2.0), 8);
        s.stroke(&tie, 0.8, 0.75, 1.0, z(84 + i), even);
    }
    s.skin(
        (16, 1),
        Kind::Sail,
        true,
        |u, v| at(3.6, u * 2.0 * PI, mix(75.0, FOOT - 0.4, v)),
        |u, _, _| Some(0.32 + 0.5 * (u * 2.0 * PI - 2.3).cos()),
    );
    s.stroke(&ring(3.6, 75.0, 20, TAU), 0.7, 0.9, 1.0, z(90), even);
    for a in [an, an + PI] {
        let bar = line(at(3.0, a, 77.0), at(RING * 0.9, a, 76.6), 8);
        s.stroke(&bar, 0.8, 0.9, 1.0, z(91), even);
    }
    let mast = line([CX, FOOT - 7.0, -60.0], [CX, 9.0, -9.0 * TILT / top()], 20);
    s.stroke(&mast, 2.2, 1.0, 1.0, z(92).flat(), even);
    for e in [-1.0, 1.0] {
        let peg = [
            [CX + e * 1.2, 13.0, 9.0],
            [CX + e * 1.8, 8.0, 9.0],
            [CX + e * 0.4, 4.4, 9.0],
        ];
        s.stroke(&peg, 1.0, 1.0, sm(0.10, 0.22, p), pen(93), even);
    }

    // the sail climbs round it, cloth and rim together
    const NU: usize = 160;
    let th = |u: f64| u * TURNS * 2.0 * PI + an;
    let rim = |u: f64, k: f64| at(width(u) * k, th(u), 49.0 - 33.0 * u);
    let side = 3.7f64.sin_cos();
    let shadow = |u: f64, k: f64| {
        if u + 1.0 / TURNS < un + 0.03 {
            0.40 * sm(1.10, 0.5, k * ledge.at(u))
        } else {
            0.0
        }
    };
    s.skin(
        (NU, 5),
        Kind::Sail,
        true,
        |u, v| rim(u * un, mix(0.05, 1.0, v)),
        |u, v, face| {
            if face {
                return Some(0.10 + 0.10 * v);
            }
            let u = u * un;
            let (a, k) = (th(u), 0.05 + 0.95 * v);
            let f = (u * TURNS * SEAMS + 0.5) % 1.0;
            let (sin, cos) = a.sin_cos();
            let l = 0.70 + 0.24 * (cos * side.1 + sin * side.0)
                - shadow(u, k)
                - 0.24 * sm(0.36, 0.0, v)
                - 0.10 * sm(0.80, 1.0, v) * sm(-0.2, 0.5, sin);
            Some(l + (0.11 * (f * PI).sin() - 0.07) * sm(0.1, 0.5, v))
        },
    );
    // the hem of the cloth, a hand deep
    const HEM: f64 = 2.4;
    let down = |p: P3, d: f64| [p[0], p[1] + d, p[2]];
    s.skin(
        (NU, 1),
        Kind::Sail,
        true,
        |u, v| down(rim(u * un, 1.0), v * HEM),
        |u, _, _| {
            let a = th(u * un);
            (a.sin() >= -0.12).then(|| 0.24 + 0.20 * (a - 2.6).cos())
        },
    );
    // seams, from the mast to the rim
    for i in 1..=18 {
        let u = (i as f64 - 0.5) / SEAMS / TURNS;
        if u < un - 0.004 {
            let seam = line(rim(u, 0.1), rim(u, 1.0), 6);
            s.stroke(&seam, 0.8, 0.8, 1.0, pen(i).deep(0.8).flat(), even);
        }
    }
    let (mut edge, mut hem) = (vec![], vec![]);
    for i in 0..=NU {
        let u = i as f64 / NU as f64 * un;
        let q = rim(u, 1.0);
        edge.push(q);
        let near = th(u).sin() > -0.05;
        if near {
            hem.push(down(q, HEM));
        }
        if !near || i == NU {
            if hem.len() > 1 {
                s.stroke(&hem, 0.8, 0.9, 1.0, z(95).flat(), even);
            }
            hem.clear();
        }
    }
    s.stroke(&edge, 1.25, 1.0, 1.0, pen(96).deep(0.9).flat(), even);
    for u in [0.0, un] {
        let end = line(rim(u, 0.05), rim(u, 1.0), 8);
        s.stroke(&end, 1.2, 1.0, 1.0, pen(97).deep(0.9), even);
        if th(u).sin() > -0.05 {
            let q = rim(u, 1.0);
            s.stroke(&[q, down(q, HEM)], 1.1, 1.0, 1.0, z(2).flat(), even);
        }
    }
    for u in [0.05, 0.17, 0.29, 0.41] {
        let stay = line(rim(u, 1.0), at(RING * 0.95, th(u), FOOT), 8);
        let drawn = sm(0.06 + 0.3 * u, 0.24 + 0.3 * u, p);
        s.stroke(&stay, 0.7, 0.62, drawn, z(98), even);
    }
}

// ---------------------------------------------------------------- print

const BAY: [u8; 64] = [
    0, 32, 8, 40, 2, 34, 10, 42, 48, 16, 56, 24, 50, 18, 58, 26, 12, 44, 4, 36, 14, 46, 6, 38, 60,
    28, 52, 20, 62, 30, 54, 22, 3, 35, 11, 43, 1, 33, 9, 41, 51, 19, 59, 27, 49, 17, 57, 25, 15,
    47, 7, 39, 13, 45, 5, 37, 63, 31, 55, 23, 61, 29, 53, 21,
];
const R5: [f64; 5] = [0.0, 0.17, 0.27, 0.37, 0.485];
/// Distance of the slanted strokes of the shadow.
const HS: i32 = 5;

/// What a cell of the sheet is before anything is drawn on it.
struct Paper {
    /// Slow clouds, a few stains, a fold, darker edges.
    l: f32,
    /// Where the name floats the ink is old and pale, so the letters stay clear.
    pale: f32,
    /// When the strokes that gather to a cloud round the screw get here.
    cloud: f64,
}

fn paper() -> Vec<Paper> {
    let mut out = Vec::with_capacity(N);
    for yi in 0..H as i32 {
        for xi in 0..W as i32 {
            let (x, y) = (xi as f64, yi as f64);
            let l = 0.56
                + 0.42 * (noise(x * 0.035 + 3.0, y * 0.045 + 8.0) - 0.5)
                + 0.20 * (noise(x * 0.11, y * 0.13 + 40.0) - 0.5);
            let e = x.min(199.0 - x).min(y * 1.2).min((99.0 - y) * 1.2);
            let pale =
                sm(60.0, 72.0, x) * sm(134.0, 122.0, x) * sm(24.0, 31.0, y) * sm(54.0, 47.0, y);
            // each stroke with its own ends
            let n = (xi - yi + 400).div_euclid(HS);
            let e2 = hash(n, 7) * 10.0;
            let (ex, ey) = ((x - CX + 3.0) / (41.0 - e2), (y - 45.0) / (39.0 - e2));
            let cloud = if xi > 112 && ex * ex + ey * ey < 1.0 {
                let n = n as f64;
                0.012 * (n - 73.0) + if n > 72.0 { 0.05 * (1.0 + ex) } else { 0.0 }
            } else {
                f64::INFINITY
            };
            out.push(Paper {
                l: (l - 0.30 * sm(26.0, 0.0, e)) as f32,
                pale: pale as f32,
                cloud,
            });
        }
    }
    out
}

/// What the samples of a cell come to.
#[derive(Clone, Copy)]
struct Cell {
    ink: f32,
    light: f32,
    cover: f32,
    sail: bool,
}

fn pick<const K: usize>(tones: &[Tone; K], l: f64, b: f64) -> Tone {
    tones[round(l * (K - 1) as f64 + b).clamp(0.0, (K - 1) as f64) as usize]
}

const LOGO: &[u8] = include_bytes!("../assets/leonardo-logo.z");
/// Width of the name, in page pixels.
const LW: f64 = 229.883_333_333_333_33;

pub struct Port {
    wing: Wing,
    ledge: Table,
    paper: Vec<Paper>,
    /// Across from the left edge, down from the baseline, radius.
    logo: Vec<P3>,
    sheets: Sheets,
    cells: Vec<Cell>,
}

impl Port {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        let raw = unpack(LOGO);
        let n = raw.len() / 4;
        let logo = (0..n).map(|i| {
            let size = raw[2 * n + i] as f64 + raw[3 * n + i] as f64 * 256.0;
            [
                (raw[i] as f64 + 0.5) * 2.6,
                (raw[n + i] as f64 - 28.0 + 0.5) * 2.6,
                0.8 + size / 100_000.0,
            ]
        });
        Port {
            wing: Wing::new(),
            ledge: ledge(),
            paper: paper(),
            logo: logo.collect(),
            sheets: Sheets::new(),
            cells: Vec::with_capacity(N),
        }
    }

    fn scene(&mut self, p: f64) {
        let s = &mut self.sheets;
        s.ink.fill(0.0);
        s.fill.fill(BARE);
        s.z.fill(FAR);
        self.wing.draw(s, p);
        screw(s, &self.ledge, p);
        self.cells.clear();
        for y in 0..H {
            for x in 0..W {
                let (mut a, mut f, mut skin, mut sail) = (0.0f64, 0.0f64, 0, 0);
                for v in 0..SS {
                    let o = (y * SS + v) * SW + x * SS;
                    for (&ink, fill) in s.ink[o..o + SS].iter().zip(&s.fill[o..o + SS]) {
                        a += ink as f64;
                        f += fill.l as f64;
                        skin += (fill.kind == Kind::Skin) as u32;
                        sail += (fill.kind == Kind::Sail) as u32;
                    }
                }
                let c = (skin + sail) as f64;
                self.cells.push(Cell {
                    ink: (a / 9.0) as f32,
                    light: if c > 0.0 { (f / c) as f32 } else { 0.0 },
                    cover: (c / 9.0) as f32,
                    sail: sail > 0 && sail >= skin,
                });
            }
        }
    }
}

impl Theme for Port {
    fn id(&self) -> &'static str {
        "leonardo"
    }

    fn name(&self) -> &'static str {
        "Leonardo's machines"
    }

    fn credit(&self) -> &'static str {
        "Leonardo's machines. The great wing: every stroke traced from Codex Atlanticus f. 858 r (Biblioteca Ambrosiana), its outer \
         ribs carried on past the edge of his sheet, its post raised to the top of ours. The aerial screw: rebuilt in space from Paris \
         Ms. B f. 83 v (Institut de France), with his slanted left-handed hatching. Both by Leonardo da Vinci (1452-1519), scans on \
         Wikimedia Commons: File:Leonardo da Vinci - Ambrosiana-Codice-Atlantico-Codex-Atlanticus-f-858-recto.jpg, File:Leonardo da \
         Vinci helicopter.jpg. Licence stated on each page (PD-Art, Public Domain Mark 1.0): \"This is a faithful photographic \
         reproduction of a two-dimensional, public domain work of art.\" The motion, wash, shadow and code are our own. The idea of \
         printing a scene as dots was learned from ascii.rest (MIT). Logo: Fondamento, Brian J. Bonislawsky / Astigmatic (OFL)."
    }

    fn length(&self) -> f64 {
        LOOP
    }

    fn prefers_dark(&self) -> bool {
        false
    }

    fn look(&self, dark: bool) -> Look {
        let [page, field, text, dim, accent, cursor] = inks(dark).look.map(hex);
        Look {
            page,
            field,
            text,
            dim,
            accent,
            cursor,
        }
    }

    fn logo(&self, dark: bool, t: f64) -> Logo {
        let (ink, dot) = (hex(inks(dark).logo), self.look(dark).cursor);
        let dots = self.logo.iter().filter_map(|&[x, y, r]| {
            let alpha = cl((t - 0.55 * x / LW) / 0.4);
            // the dot of the i
            let i = y < -46.0 && x > LW * 0.55 && x < LW * 0.66;
            (alpha > 0.0).then_some( LogoDot {
                x: (x - LW / 2.0) as f32,
                y: y as f32,
                r: r as f32,
                ink: if i { dot } else { ink },
                alpha: alpha as f32,
            })
        });
        Logo(dots.collect())
    }

    crate::kit::draw_quickly!();
}

impl Port {
    #[inline(always)]
    fn picture(&mut self, dark: bool, t: f64, plate: &mut Plate) {
        let (th, p) = (inks(dark), clock(t));
        self.scene(p);
        plate.clear(hex(th.ground));
        let print = |plate: &mut Plate, x, y, r: f64, ink: u32| {
            plate.mark(x, y, r as f32, hex(ink) as Rgb, Shape::Soft);
        };
        for (j, c) in self.cells.iter().enumerate() {
            if c.cover as f64 > 0.05 {
                let cloth = if c.sail { &th.sail } else { &th.skin };
                let r = 0.72 * (c.cover as f64).sqrt();
                print(plate, j % W, j / W, r, cloth.0);
            }
        }
        // the shadow on the sheet, laid in with slanted strokes from his left hand. The wing lifts off the paper as it rises, and its
        // shadow slips away from it
        let slip = round(4.0 + 4.0 * (1.0 - beat(p, 0.9))) as usize;
        for y in 0..H {
            for x in 0..W {
                let j = y * W + x;
                let (cell, paper) = (self.cells[j], &self.paper[j]);
                let b = (BAY[(y & 7) * 8 + (x & 7)] as f64 + 0.5) / 64.0 - 0.5;
                let (a, c) = (cell.ink as f64, cell.cover as f64);
                let (f, pale) = (cell.light as f64, paper.pale as f64);
                let (tone, s) = if a > 0.16 + 0.05 * b {
                    let mut l = cl(a * 1.32 - 0.18);
                    if dark && c > 0.5 && !cell.sail {
                        l = 0.5 + 0.5 * l;
                    }
                    let l = l * (1.0 - if dark { 0.70 } else { 0.50 } * pale);
                    (pick(&th.ink, l, b * 0.45), 1.0)
                } else if c > 0.5 + 0.4 * b {
                    let l = if dark {
                        f * (1.0 - 0.62 * pale)
                    } else {
                        mix(f, 0.86, 0.62 * pale)
                    };
                    let cloth = if cell.sail { &th.sail } else { &th.skin };
                    (pick(&cloth.1, l, b * 0.85), c.sqrt())
                } else {
                    let mut shade = 0.0;
                    if x >= slip && y >= slip {
                        let from = self.cells[(y - slip) * W + x - slip];
                        if !from.sail {
                            shade = from.cover;
                        }
                    }
                    let cloud = shade < 0.5 && p > paper.cloud;
                    let tone =
                        if (shade > 0.5 || cloud) && (x + 400 - y).is_multiple_of(HS as usize) {
                            th.hat[1]
                        } else if shade > 0.5 {
                            th.hat[0]
                        } else {
                            pick(&th.paper, paper.l as f64, b)
                        };
                    (tone, 1.0)
                };
                print(plate, x, y, R5[tone.1 as usize] * s, tone.0);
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
    fn of_plate(p: &Plate) -> u64 {
        let marks = p.marks.iter().flat_map(|m| {
            let (c, r) = (m.cell.to_le_bytes(), m.r.to_le_bytes());
            [
                c[0], c[1], r[0], r[1], r[2], r[3], m.ink[0], m.ink[1], m.ink[2],
            ]
        });
        let all = p.ground.iter().flatten().copied().chain(marks);
        all.fold(0xcbf2_9ce4_8422_2325, |h, b| {
            (h ^ b as u64).wrapping_mul(0x100_0000_01b3)
        })
    }

    /// These plates were compared with the original: no pixel was off by more than 2 of 255.
    #[test]
    fn plates_stay_as_approved() {
        let mut port = Port::new();
        for (dark, t, want) in [
            (true, 0.3, 0xccbf_b282_1382_f91e),
            (true, 7.5, 0x5c51_fd84_3a53_162e),
            (true, 20.0, 0xe834_baf6_41a5_404b),
            (false, 5.0, 0xc6e8_ca9e_1e8f_0c17),
            (false, 14.2, 0x358d_6b51_7d4d_15e3),
        ] {
            let got = of_plate(&plate(&mut port, dark, t));
            assert_eq!(got, want, "dark {dark}, t {t}: {got:#x}");
        }
    }

    #[test]
    fn loop_closes() {
        let mut port = Port::new();
        let first = plate(&mut port, false, 0.0).marks;
        // it rests before the seam
        for t in [25.95, 25.999, 26.0, 52.0] {
            assert!(plate(&mut port, false, t).marks == first, "{t}");
        }
        for t in [3.25, 14.5, 20.0] {
            let there = plate(&mut port, false, t).marks;
            assert!(
                there != first && plate(&mut port, false, t + LOOP).marks == there,
                "{t}"
            );
        }
        // and it comes to that rest without a jump: hardly a cell changes from one frame to the next
        let mut before = plate(&mut port, false, 25.7).cells();
        for i in 1..=12 {
            let now = plate(&mut port, false, 25.7 + i as f64 * 0.05).cells();
            let moved = before.iter().zip(&now).filter(|(a, b)| a != b).count();
            assert!(moved < 400, "{moved} cells in step {i}");
            before = now;
        }
    }

    #[test]
    fn plate_does_not_depend_on_what_came_before() {
        let (mut port, mut plates) = (Port::new(), vec![]);
        for t in [12.0, 2.0, 24.0, 12.0] {
            plates.push(plate(&mut port, true, t).marks);
        }
        assert!(plates[0] == plates[3] && plates[0] == plate(&mut Port::new(), true, 12.0).marks);
    }

    #[test]
    fn name_writes_itself_and_rests() {
        let port = Port::new();
        assert!(port.logo(true, 0.0).0.is_empty());
        let half = port.logo(true, 0.4).0.len();
        let done = port.logo(true, 1.0).0;
        assert!(half > 0 && half < done.len());
        assert_eq!(done.len(), 870);
        assert_eq!(done, port.logo(true, 9.0).0);
    }
}
