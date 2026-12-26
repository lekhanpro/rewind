//! The Starry Night. The original is docs/design/themes/starry.html; formulas and order are the page's.
//! `assets/starry.py` made the assets.

use crate::kit::{Four, hex, unpack};
use crate::{H as CH, Logo, LogoDot, Look, Plate, Rgb, Shape, Theme, W as CW};
use std::f64::consts::{PI, TAU};
use std::sync::OnceLock;

/// The painting has two pixels to a cell each way.
const W: usize = 400;
const H: usize = 200;
const N: usize = W * H;
/// Red, green, blue in linear light, and one lane to spare.
type Px = [f32; 4];

fn sm(a: f64, b: f64, v: f64) -> f64 {
    let k = ((v - a) / (b - a)).clamp(0.0, 1.0);
    k * k * (3.0 - 2.0 * k)
}

fn hash(x: i32, y: i32) -> f64 {
    let h = x
        .wrapping_mul(374761393)
        .wrapping_add(y.wrapping_mul(668265263));
    let h = (h ^ (h as u32 >> 13) as i32).wrapping_mul(1274126177);
    (h as u32 ^ (h as u32 >> 16)) as f64 / 4294967296.0
}

fn noise(x: f64, y: f64) -> f64 {
    let (i, j) = (x.floor(), y.floor());
    let (f, g) = (x - i, y - j);
    let (u, v) = (f * f * (3.0 - 2.0 * f), g * g * (3.0 - 2.0 * g));
    let (i, j) = (i as i32, j as i32);
    let (a, b, c, d) = (
        hash(i, j),
        hash(i + 1, j),
        hash(i, j + 1),
        hash(i + 1, j + 1),
    );
    a + (b - a) * u + (c - a) * v + (a - b - c + d) * u * v
}

// ---- time: rest, forward, rest, back along the same way
const LOOP: f64 = 24.0;

fn ease(k: f64) -> f64 {
    let (a, v) = (0.2, 1.0 / (1.0 - 0.2));
    if k < a {
        v * k * k / (2.0 * a)
    } else if k > 1.0 - a {
        1.0 - v * (1.0 - k) * (1.0 - k) / (2.0 * a)
    } else {
        v * (k - a / 2.0)
    }
}

fn clock(t: f64) -> f64 {
    let t = t.rem_euclid(LOOP);
    if t < 1.0 {
        0.0
    } else if t < 11.5 {
        ease((t - 1.0) / 10.5)
    } else if t < 13.0 {
        1.0
    } else if t < 23.5 {
        1.0 - ease((t - 13.0) / 10.5)
    } else {
        0.0
    }
}

// ---- the painting, once
/// Where the paint of a point comes from, along its stroke, `LEN` pixels either way in `STEP` steps.
const STEP: usize = 8;
const LEN: f64 = 13.0;
const WAY: usize = 2 * STEP + 1;
const CYCLES: f64 = 3.0;
/// x, y, radius of the halo in the 1000 by 500 pixels of the picture.
const STARS: [[f64; 3]; 11] = [
    [98.0, 2.0, 52.0],
    [227.0, 76.0, 42.0],
    [318.0, 169.0, 30.0],
    [30.0, 244.0, 27.0],
    [118.0, 259.0, 36.0],
    [345.0, 292.0, 74.0],
    [407.0, 11.0, 30.0],
    [335.0, 1.0, 38.0],
    [613.0, 28.0, 52.0],
    [708.0, 119.0, 47.0],
    [912.0, 86.0, 110.0],
];
/// The place of each star from left to right: so they open, the moon last.
const TURN: [f64; 11] = [1.0, 3.0, 4.0, 0.0, 2.0, 6.0, 7.0, 5.0, 8.0, 9.0, 10.0];
const MOON: usize = 10;
const VENUS: usize = 5;
/// x, y, half width, half height in the same pixels, turn at the heart in radians.
const SWIRL: [[f64; 5]; 2] = [
    [518.0, 164.0, 158.0, 108.0, 2.1],
    [690.0, 271.0, 102.0, 68.0, 2.3],
];

/// Between four pixels: the first of them and how much each counts.
fn between(x: f32, y: f32) -> (usize, [f32; 4]) {
    let x = x.clamp(0.0, W as f32 - 1.001);
    let y = y.clamp(0.0, H as f32 - 1.001);
    let (i, j) = (x as i32, y as i32);
    let (f, g) = (x - i as f32, y - j as f32);
    (
        j as usize * W + i as usize,
        [(1.0 - f) * (1.0 - g), f * (1.0 - g), (1.0 - f) * g, f * g],
    )
}

#[inline(always)]
fn taste(p: &[Px], x: f32, y: f32) -> Four {
    let (k, w) = between(x, y);
    let p = &p[k..k + W + 2];
    Four::sum([&p[0], &p[1], &p[W], &p[W + 1]], w)
}

fn bil(a: &[f32], x: f64, y: f64) -> f64 {
    let (x, y) = (
        x.clamp(0.0, W as f64 - 1.001),
        y.clamp(0.0, H as f64 - 1.001),
    );
    let (i, j) = (x as usize, y as usize);
    let (f, g, k) = (x - i as f64, y - j as f64, j * W + i);
    let v = |k: usize| a[k] as f64;
    (v(k) * (1.0 - f) + v(k + 1) * f) * (1.0 - g) + (v(k + W) * (1.0 - f) + v(k + W + 1) * f) * g
}

/// Undoes the guessing in the asset: every byte was stored less its guess from left, above and between.
fn whole(d: &[u8], w: usize) -> Vec<i32> {
    let mut o = vec![0i32; d.len()];
    for k in 0..d.len() {
        let l = if k % w > 0 { o[k - 1] } else { 0 };
        let u = if k >= w { o[k - w] } else { 0 };
        let lu = if k % w > 0 && k >= w { o[k - w - 1] } else { 0 };
        o[k] = (d[k] as i32 + (l + u - lu).clamp(l.min(u), l.max(u))) & 255;
    }
    o
}

/// A colour plane at twice its size, rounded as browsers round it when they open a WebP.
fn grown(a: &[i32]) -> Vec<i32> {
    let at = |i: isize, j: isize| {
        a[j.clamp(0, CH as isize - 1) as usize * CW + i.clamp(0, CW as isize - 1) as usize]
    };
    let mut o = vec![0; N];
    for y in 0..H as isize {
        for x in 0..W as isize {
            let (i, j) = (x / 2, y / 2); // the pixel's own sample, then its neighbours aside, above or below, and across
            let (dx, dy) = (x % 2 * 2 - 1, y % 2 * 2 - 1);
            let own = at(i, j);
            let (side, over, far) = (at(i + dx, j), at(i, j + dy), at(i + dx, j + dy));
            let sum = own + side + over + far + 8;
            o[y as usize * W + x as usize] = (((sum + 2 * (side + over)) >> 3) + own) >> 1;
        }
    }
    o
}

/// The painting as the page decodes it, 400 by 200, in 8 bits.
fn decode(data: &[u8]) -> Vec<Rgb> {
    let (y, uv) = data.split_at(N);
    let (y, u, v) = (
        whole(y, W),
        grown(&whole(&uv[..CW * CH], CW)),
        grown(&whole(&uv[CW * CH..2 * CW * CH], CW)),
    );
    let byte = |v: i32| (v >> 6).clamp(0, 255) as u8;
    let m = |a: i32, k: i32| (a * k) >> 8;
    (0..N)
        .map(|k| {
            let l = m(y[k], 19077);
            [
                byte(l + m(v[k], 26149) - 14234),
                byte(l - m(u[k], 6419) - m(v[k], 13320) + 8708),
                byte(l + m(u[k], 33050) - 17685),
            ]
        })
        .collect()
}

/// A pixel in the light of a star, and how it answers.
struct Lit {
    k: u32,
    /// Ring there, and where in the wave it stands.
    ring: f32,
    wave: [f32; 2],
    halo: f32,
    core: f32,
}

/// What pulls at a pixel: a star or swirl, and how.
struct Pull {
    by: u8,
    x: f32,
    y: f32,
    k: f32,
}

/// What a pixel shows.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Land,
    Sky,
    /// Sky within reach of a star or a swirl.
    Bent,
}

struct Scene {
    p0: Vec<Px>,
    det: Vec<Px>,
    base: Vec<Px>,
    cyp: Vec<f32>,
    kind: Vec<Kind>,
    /// `WAY` places for every pixel.
    way: Vec<[f32; 2]>,
    drift: Vec<f32>,
    glow: Vec<Vec<Lit>>,
    /// The pulls of pixel k are those from `reach[k]` up to `reach[k + 1]`.
    spins: (Vec<u32>, Vec<Pull>),
    tugs: (Vec<u32>, Vec<Pull>),
}

/// From all places of one pixel after the other to all pixels at one step after the other. In one frame neighbours mostly are at the same step,
/// so what is needed lies close together.
fn by_step(way: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let mut out = Vec::with_capacity(way.len());
    for s in 0..WAY {
        out.extend(way[s..].iter().step_by(WAY));
    }
    out
}

impl Scene {
    fn new() -> Self {
        let data = unpack(include_bytes!("../assets/starry-paint.z"));
        let (paint, maps) = data.split_at(N + 2 * CW * CH);
        let (dirs, masks) = maps.split_at(2 * CW * CH);
        let lin: Vec<f32> = (0..256)
            .map(|i| (i as f64 / 255.0).powf(2.2) as f32)
            .collect();
        let p0: Vec<Px> = decode(paint)
            .iter()
            .map(|c| {
                [
                    lin[c[0] as usize],
                    lin[c[1] as usize],
                    lin[c[2] as usize],
                    0.0,
                ]
            })
            .collect();
        let mask =
            |m: &[u8]| -> Vec<f32> { m.iter().map(|&v| (v as f64 / 255.0) as f32).collect() };
        let (sky, cyp) = (mask(&masks[..N]), mask(&masks[N..]));
        let across = |m: &[u8]| -> Vec<f32> {
            let m = whole(m, CW);
            (0..N)
                .map(|k| {
                    let fx = ((k % W) as f64 / 2.0 - 0.25).clamp(0.0, 198.99);
                    let fy = ((k / W) as f64 / 2.0 - 0.25).clamp(0.0, 98.99);
                    let (i, j) = (fx as usize, fy as usize);
                    let (f, g) = (fx - i as f64, fy - j as f64);
                    let s = |a: usize, b: usize| m[(j + b) * CW + i + a] as f64;
                    let v = (s(0, 0) * (1.0 - f) + s(1, 0) * f) * (1.0 - g)
                        + (s(0, 1) * (1.0 - f) + s(1, 1) * f) * g;
                    ((v - 128.0) / 120.0) as f32
                })
                .collect()
        };
        let (vx, vy) = (across(&dirs[..CW * CH]), across(&dirs[CW * CH..]));
        let drift = (0..N)
            .map(|k| {
                let (x, y) = ((k % W) as f64, (k / W) as f64);
                ((noise(x * 0.018 + 3.0, y * 0.026 + 8.0) - 0.5) * 1.1) as f32
            })
            .collect();

        let mut way = vec![[0f32; 2]; N * WAY];
        let h = LEN / STEP as f64;
        for (k, way) in way.as_chunks_mut::<WAY>().0.iter_mut().enumerate() {
            let at = ((k % W) as f64, (k / W) as f64);
            way[STEP] = [at.0 as f32, at.1 as f32];
            for d in [-1.0, 1.0] {
                let (mut x, mut y) = at;
                for s in 1..=STEP {
                    let mx = x + bil(&vx, x, y) * h * 0.5 * d;
                    let my = y + bil(&vy, x, y) * h * 0.5 * d;
                    x += bil(&vx, mx, my) * h * d;
                    y += bil(&vy, mx, my) * h * d;
                    way[if d < 0.0 { STEP - s } else { STEP + s }] = [x as f32, y as f32];
                }
            }
        }

        // still part of the sky: the mean colour along the stroke. moving part: what differs from it, stroke by stroke
        let mut base = vec![[-1.0, 0.0, 0.0, 0.0]; N];
        let bell: [f64; WAY] = std::array::from_fn(|s| {
            0.5 + 0.5 * ((s as f64 - STEP as f64) / (STEP as f64 + 1.0) * PI).cos()
        });
        for (base, way) in base.iter_mut().zip(way.as_chunks::<WAY>().0) {
            let (mut sum, mut w) = ([0f64; 3], 0.0);
            for (p, c) in way.iter().zip(bell) {
                let i = (p[0] as f64 + 0.5).floor().clamp(0.0, W as f64 - 1.0) as usize;
                let j = (p[1] as f64 + 0.5).floor().clamp(0.0, H as f64 - 1.0) as usize;
                if sky[j * W + i] > 0.9 {
                    (0..3).for_each(|z| sum[z] += p0[j * W + i][z] as f64 * c);
                    w += c;
                }
            }
            if w > 0.2 {
                (0..3).for_each(|z| base[z] = (sum[z] / w) as f32);
            }
        }
        let det = (0..N)
            .map(|k| {
                if sky[k] > 0.9 && base[k][0] >= 0.0 {
                    std::array::from_fn(|c| p0[k][c] - base[k][c])
                } else {
                    [0.0; 4]
                }
            })
            .collect();
        // behind the cypress the sky goes on, for the moments when a branch swings aside
        for _ in 0..14 {
            let c = base.clone();
            for y in 1..H - 1 {
                for k in y * W + 1..y * W + W - 1 {
                    if c[k][0] >= 0.0 {
                        continue;
                    }
                    let (mut sum, mut w) = ([0f64; 3], 0.0);
                    for m in [k - 1, k + 1, k - W, k + W] {
                        if c[m][0] >= 0.0 {
                            (0..3).for_each(|z| sum[z] += c[m][z] as f64);
                            w += 1.0;
                        }
                    }
                    if w > 0.0 {
                        (0..3).for_each(|z| base[k][z] = (sum[z] / w) as f32);
                    }
                }
            }
        }
        for (b, p) in base.iter_mut().zip(&p0) {
            if b[0] < 0.0 {
                *b = *p;
            }
        }

        let stars = STARS.map(|s| s.map(|v| v * 0.4));
        let swirl = SWIRL.map(|s| [s[0] * 0.4, s[1] * 0.4, s[2] * 0.4, s[3] * 0.4]);
        let mut glow: Vec<Vec<Lit>> = (0..stars.len()).map(|_| vec![]).collect();
        let mut kind = vec![Kind::Land; N];
        let (mut spins, mut tugs) = ((vec![0], vec![]), (vec![0], vec![]));
        for k in 0..N {
            let (x, y) = ((k % W) as f64, (k / W) as f64);
            for (i, &[cx, cy, r]) in stars.iter().enumerate() {
                let inside = x >= (cx - r * 1.7).floor()
                    && x < cx + r * 1.75
                    && y >= (cy - r * 1.5).floor()
                    && y < cy + r * 1.5;
                let q = (x + 0.5 - cx).hypot((y + 0.5 - cy) / 0.87) / r;
                if inside && q < 1.6 && sky[k] > 0.5 {
                    let q = q as f32 as f64;
                    let (s, c) = (TAU * q * 1.5).sin_cos();
                    glow[i].push(Lit {
                        k: k as u32,
                        ring: (sm(1.55, 0.75, q) * sm(0.12, 0.45, q)) as f32,
                        wave: [s as f32, c as f32],
                        halo: sm(1.5, 0.7, q) as f32,
                        core: sm(0.42, 0.05, q) as f32,
                    });
                }
            }
            if 1.0 - sky[k] as f64 - cyp[k] as f64 <= 0.5 {
                let bent = swirl
                    .iter()
                    .any(|&[cx, cy, a, b]| ((x + 0.5 - cx) / a).hypot((y + 0.5 - cy) / b) < 1.0)
                    || stars
                        .iter()
                        .any(|&[cx, cy, r]| (x + 0.5 - cx).hypot((y + 0.5 - cy) / 0.87) < r * 1.75);
                kind[k] = if bent { Kind::Bent } else { Kind::Sky };
            }
            if kind[k] == Kind::Bent {
                for (i, s) in swirl.iter().enumerate() {
                    let (dx, dy) = ((x + 0.5 - s[0]) / s[2], (y + 0.5 - s[1]) / s[3]);
                    let q = dx * dx + dy * dy;
                    if q < 1.0 {
                        spins.1.push(Pull {
                            by: i as u8,
                            x: dx as f32,
                            y: dy as f32,
                            k: (-SWIRL[i][4] * (1.0 - q) * (1.0 - q)) as f32,
                        });
                    }
                }
                for (i, s) in stars.iter().enumerate() {
                    let (dx, dy) = (x + 0.5 - s[0], y + 0.5 - s[1]);
                    let q = (dx * dx + dy * dy * 1.32).sqrt() / s[2];
                    if q < 1.75 {
                        let a = sm(1.75, 0.7, q)
                            * match i {
                                MOON => 0.13,
                                VENUS => 0.16,
                                _ => 0.26,
                            };
                        tugs.1.push(Pull {
                            by: i as u8,
                            x: (dx * a) as f32,
                            y: (dy * a) as f32,
                            k: 1.0,
                        });
                    }
                }
            }
            spins.0.push(spins.1.len() as u32);
            tugs.0.push(tugs.1.len() as u32);
        }
        Scene {
            p0,
            det,
            base,
            cyp,
            kind,
            way: by_step(&way),
            drift,
            glow,
            spins,
            tugs,
        }
    }
}

// ---- print: five sizes of dot, the ink chosen so that dot and ground together give his colour
const RAD: [f64; 5] = [0.24, 0.36, 0.45, 0.53, 0.61];
const LO: f64 = 0.1;
const HI: f64 = 0.74;
const DITH: f64 = 0.6;
const BAY: [f64; 16] = [
    0.0, 8.0, 2.0, 10.0, 12.0, 4.0, 14.0, 6.0, 3.0, 11.0, 1.0, 9.0, 15.0, 7.0, 13.0, 5.0,
];
/// Ground of sky, land and cypress, dark version first.
const GROUND: [[u32; 3]; 2] = [
    [0x0d1748, 0x0a1030, 0x07090d],
    [0x122066, 0x0d1540, 0x080a12],
];
const LOGO: [[u32; 4]; 2] = [
    [0xd9a021, 0xecc03a, 0xf3d766, 0xf2e8a6],
    [0x16225c, 0x1f3787, 0x2b50a8, 0x3664b2],
];
#[rustfmt::skip]
const PAL: [[u32; 32]; 2] = [
    [
        0x0d0802, 0x282b01, 0x313728, 0x534502, 0x54492d, 0x3c4e4d, 0x2b4076, 0x9d4a03,
        0x675d42, 0x39569d, 0x4e677d, 0x7a7455, 0xc39704, 0x456bbc, 0x5577a2, 0xdeaf03,
        0xa39f57, 0xd6ac1d, 0x75909f, 0x5e88c3, 0xe3b928, 0xd3bb47, 0x7da0c6, 0xb1bb7f,
        0x9fb2a4, 0xa4bcbe, 0xd3d37c, 0xb7c6a9, 0xfced43, 0x9ebbdc, 0xd4db9b, 0xc5d5c7,
    ],
    [
        0x0d0200, 0x222202, 0x343804, 0x475501, 0x6c3c00, 0x2f413a, 0x4e4524, 0x2a3f6b,
        0x9e4600, 0x5d573a, 0x49626b, 0x8f8511, 0x3a5894, 0x736b4b, 0xc69a01, 0x597992,
        0x486eb2, 0x8b9063, 0xddae02, 0x5e88be, 0xd9af1d, 0x7895a2, 0xc2b247, 0xe5bb26,
        0x7ea2c7, 0xb2bc7e, 0xa0b5aa, 0xecd849, 0xb6c7ae, 0xd3d686, 0xa1bdd3, 0xcad8c4,
    ],
];

/// The inks and grounds of one version.
struct Inks {
    ground: [Rgb; 3],
    light: [[f64; 3]; 3],
    /// Darker than this, a cell of sky or land stays bare.
    bare: [f64; 2],
    pal: [Rgb; 32],
    /// The ink for every colour in 5 bits a channel, 255 until it is asked for.
    near: Vec<u8>,
}

impl Inks {
    fn new(v: usize, enc: &[f32]) -> Self {
        let ground = GROUND[v].map(hex);
        let light = ground.map(|c| c.map(|v| (v as f64 / 255.0).powf(2.2) as f32 as f64));
        let l = |z: usize| 0.3 * light[z][0] + 0.5 * light[z][1] + 0.2 * light[z][2];
        Inks {
            ground,
            light,
            bare: [show(enc, l(0)) * 1.06, show(enc, l(1)) * 1.02],
            pal: PAL[v].map(hex),
            near: vec![255; 1 << 15],
        }
    }

    fn pick(&mut self, c: [f64; 3]) -> Rgb {
        let q = c.map(|v| (v * 31.99) as usize);
        let slot = &mut self.near[q[0] << 10 | q[1] << 5 | q[2]];
        if *slot == 255 {
            let [r, g, b] = q.map(|v| (v as f64 + 0.5) / 32.0);
            let mut least = 1e9;
            for (i, p) in self.pal.iter().enumerate() {
                let (dr, dg, db) = (
                    p[0] as f64 / 255.0 - r,
                    p[1] as f64 / 255.0 - g,
                    p[2] as f64 / 255.0 - b,
                );
                let d = 2.0 * dr * dr + 4.0 * dg * dg + 3.0 * db * db;
                if d < least {
                    least = d;
                    *slot = i as u8;
                }
            }
        }
        self.pal[*slot as usize]
    }
}

/// From linear light to what the screen is given.
fn show(enc: &[f32], v: f64) -> f64 {
    enc[(v.clamp(0.0, 1.0) * 4096.0 + 0.5) as usize] as f64
}

pub struct Port {
    scene: Scene,
    enc: Vec<f32>,
    inks: [Inks; 2],
    /// How much of a cell each size of dot covers.
    cover: [f64; 5],
    /// How far each column of the cypress gives way.
    fall: [f64; W],
    /// Worked over in every frame.
    gain: Vec<f32>,
    flow: Vec<Px>,
    /// The four pixels of a cell added up, and which ground it has.
    sum: Vec<Px>,
    kind: Vec<u8>,
}

impl Port {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        let scene = Scene::new();
        let enc: Vec<f32> = (0..4097)
            .map(|i| (i as f64 / 4096.0).powf(1.0 / 2.2) as f32)
            .collect();
        Port {
            inks: [Inks::new(0, &enc), Inks::new(1, &enc)],
            enc,
            cover: RAD.map(|r| {
                let over = if r <= 0.5 {
                    0.0
                } else {
                    4.0 * (r * r * (0.5 / r).acos() - 0.5 * (r * r - 0.25).sqrt())
                };
                (PI * r * r - over).min(1.0)
            }),
            fall: std::array::from_fn(|x| sm(36.0, 54.0, x as f64) * sm(190.0, 156.0, x as f64)),
            gain: vec![1.0; N],
            flow: scene.base.clone(), // land keeps this, and the sky at its edge mixes with it
            sum: vec![[0.0; 4]; CW * CH],
            kind: vec![0; CW * CH],
            scene,
        }
    }

    /// `u`: 0 the painting as he left it, 1 the end of the night.
    fn paint(&mut self, u: f64) {
        let s = &self.scene;
        let live = sm(0.0, 0.09, u) * sm(1.0, 0.91, u);
        let ph0 = 0.5 + CYCLES * u;
        let open = TURN.map(|n| {
            let c = n / 10.0;
            sm(0.05 + c * 0.66, 0.29 + c * 0.66, u)
        });
        // glow: rings of light walk outward through every halo that has opened
        self.gain.fill(1.0);
        for (i, glow) in s.glow.iter().enumerate() {
            let e = open[i];
            let big = match i {
                MOON => 1.0,
                VENUS => 0.8,
                _ => 0.9,
            };
            let a = (0.30 * live * big * (0.35 + 0.65 * e)) as f32;
            let (ps, pc) = (TAU * (-5.0 * u + hash(i as i32, 5))).sin_cos();
            let (ps, pc) = (ps as f32, pc as f32);
            let halo = (e * if i == VENUS || i == MOON { 0.07 } else { 0.16 }) as f32;
            let core = (e * 0.10) as f32;
            for l in glow {
                let w = l.wave[0] * pc + l.wave[1] * ps;
                let w = if w > 0.0 { w } else { w * 0.4 };
                self.gain[l.k as usize] *=
                    (1.0 + a * l.ring * w) * (1.0 + halo * l.halo + core * l.core);
            }
        }
        // 1. the sky, his strokes flowing along themselves
        let (live32, ph32) = (live as f32, (ph0 - ph0.floor()) as f32);
        // of both halves of a stroke's cycle: where along the stroke, and how much it counts
        let mut taps = [[0f32; 4]; W];
        for y in 0..H {
            let row = y * W..(y + 1) * W;
            for (tap, drift) in taps.iter_mut().zip(&s.drift[row.clone()]) {
                let ph = ph32 + drift * live32 + 2.0; // never below 0, so cutting is rounding down
                let fa = ph - ph as i32 as f32;
                let fb = if fa < 0.5 { fa + 0.5 } else { fa - 0.5 };
                let wa = 1.0 - (fa * 2.0 - 1.0).abs();
                let wb = 1.0 - wa;
                let n = 1.0 / (wa * wa + wb * wb).sqrt();
                let at = |f: f32| STEP as f32 - (f * 2.0 - 1.0) * STEP as f32;
                *tap = [at(fa), wa * n, at(fb), wb * n];
            }
            for (k, tap) in row.zip(&taps) {
                if s.kind[k] == Kind::Land {
                    continue;
                }
                let mut c = Four::new(&s.base[k]);
                for [d, w] in [[tap[0], tap[1]], [tap[2], tap[3]]] {
                    if w < 0.01 {
                        continue;
                    }
                    let i = (d as i32 as usize).min(2 * STEP - 1);
                    let (f, a, b) = (d - i as f32, s.way[i * N + k], s.way[(i + 1) * N + k]);
                    let p = taste(
                        &s.det,
                        a[0] * (1.0 - f) + b[0] * f,
                        a[1] * (1.0 - f) + b[1] * f,
                    );
                    c = c.add(p.mul(Four::all(w)));
                }
                self.flow[k] = c.mul(Four::all(self.gain[k])).get();
            }
        }
        // 2. the two swirls wind up around their hearts, the halos open
        // 3. the cypress in front, the hills and the village untouched
        self.sum.fill([0.0; 4]);
        let (open, turn) = (open.map(|v| v as f32), u as f32);
        for y in 0..H {
            let h = ((H - y) as f64 / 196.0).clamp(0.0, 1.0);
            let sway = live
                * (h * h * 2.5 * (TAU * 2.0 * u).sin()
                    + h * 0.9 * (TAU * (4.0 * u - h * 1.6)).sin());
            for x in 0..W {
                let k = y * W + x;
                let (mut cy, mut sx) = (0.0, x as f64);
                if x > 36 && x < 190 {
                    sx -= self.fall[x] * sway;
                    cy = bil(&s.cyp, sx, y as f64);
                }
                let land = s.kind[k] == Kind::Land;
                let tree = cy > 0.5 || (y > 168 && s.cyp[k] > 0.5);
                let cell = (y >> 1) * CW + (x >> 1);
                if x & y & 1 == 1 {
                    self.kind[cell] = if tree { 2 } else { land as u8 };
                }
                let c = if cy > 0.5 {
                    let i = sx.floor().clamp(0.0, W as f64 - 2.0) as usize + y * W;
                    let f = (sx - sx.floor()) as f32;
                    Four::new(&s.p0[i])
                        .mul(Four::all(1.0 - f))
                        .add(Four::new(&s.p0[i + 1]).mul(Four::all(f)))
                } else if land || tree {
                    Four::new(&s.p0[k])
                } else if s.kind[k] == Kind::Sky {
                    Four::new(&self.flow[k])
                } else {
                    let (mut px, mut py) = (x as f32, y as f32);
                    let of = |v: &(Vec<u32>, Vec<Pull>)| v.0[k] as usize..v.0[k + 1] as usize;
                    for p in &s.spins.1[of(&s.spins)] {
                        let w = &SWIRL[p.by as usize];
                        let (s, c) = (p.k * turn).sin_cos();
                        px += (p.x * c - p.y * s - p.x) * (w[2] * 0.4) as f32;
                        py += (p.x * s + p.y * c - p.y) * (w[3] * 0.4) as f32;
                    }
                    for p in &s.tugs.1[of(&s.tugs)] {
                        px -= p.x * open[p.by as usize];
                        py -= p.y * open[p.by as usize];
                    }
                    taste(&self.flow, px, py)
                };
                let sum = &mut self.sum[cell];
                *sum = Four::new(sum).add(c).get();
            }
        }
    }
}

impl Theme for Port {
    fn id(&self) -> &'static str {
        "starry"
    }

    fn name(&self) -> &'static str {
        "The Starry Night"
    }

    fn credit(&self) -> &'static str {
        "Vincent van Gogh, The Starry Night, 1889. Public domain, from Wikimedia Commons."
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
                page: hex(0x070a16),
                field: hex(0x10152a),
                text: hex(0xece6cf),
                dim: hex(0x8088a3),
                accent: hex(0xf0c93f),
                cursor: hex(0xf0c93f),
            }
        } else {
            Look {
                page: hex(0xf3ecda),
                field: hex(0xe8dfc8),
                text: hex(0x1a2350),
                dim: hex(0x5f6060),
                accent: hex(0x24449c),
                cursor: hex(0x24449c),
            }
        }
    }

    fn logo(&self, dark: bool, t: f64) -> Logo {
        static NAME: OnceLock<Vec<u8>> = OnceLock::new();
        let name = NAME.get_or_init(|| unpack(include_bytes!("../assets/starry-name.z")));
        let inks = LOGO[!dark as usize].map(hex);
        let dots = name.as_chunks::<8>().0.iter().filter_map(|d| {
            let w = f32::from_le_bytes([d[4], d[5], d[6], d[7]]) as f64;
            let r = (d[2] as f64 / 25.0).sqrt() * 2.6 * 0.485 * sm(w, w + 0.18, t);
            (r > 0.05).then(|| LogoDot {
                x: (d[0] as f64 * 2.6 - 131.3) as f32,
                y: (d[1] as f64 + 0.5) as f32 * -2.6,
                r: r as f32,
                ink: inks[d[3] as usize],
                alpha: 1.0,
            })
        });
        Logo(dots.collect())
    }

    crate::kit::draw_quickly!();
}

impl Port {
    #[inline(always)]
    fn picture(&mut self, dark: bool, t: f64, plate: &mut Plate) {
        self.paint(clock(t));
        let (inks, enc) = (&mut self.inks[!dark as usize], &self.enc);
        plate.clear(inks.ground[0]);
        for y in 0..CH {
            for x in 0..CW {
                let (k, bay) = (y * CW + x, BAY[(y & 3) * 4 + (x & 3)]);
                let z = self.kind[k] as usize;
                plate.ground[k] = inks.ground[z];
                let [r, g, b, _] = self.sum[k].map(|v| v as f64 * 0.25);
                let l = show(enc, 0.3 * r + 0.5 * g + 0.2 * b);
                if z < 2 && l < inks.bare[z] {
                    continue; // darker than the ground: leave the ground bare
                }
                let size = (l - LO) / (HI - LO) * 4.0 + ((bay + 0.5) / 16.0 - 0.5) * DITH;
                let size = (size + 0.5).floor().clamp(0.0, 4.0) as usize;
                let (c, back) = (self.cover[size], inks.light[z]);
                let e = 1.0 - c;
                let least = if z == 0 && l < 0.3 { back[2] } else { 0.0 };
                let ink = inks.pick([
                    show(enc, (r - e * back[0]) / c),
                    show(enc, (g - e * back[1]) / c),
                    show(enc, ((b - e * back[2]) / c).max(least)),
                ]);
                plate.mark(x, y, RAD[size] as f32, ink, Shape::Soft);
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

    /// FNV-1a over grounds and marks.
    fn print(plate: &Plate) -> u64 {
        let marks = plate.marks.iter().flat_map(|m| {
            let [a, b] = m.cell.to_le_bytes();
            let r = (m.r * 100.0).round() as u8;
            [a, b, r, m.ink[0], m.ink[1], m.ink[2], m.shape as u8]
        });
        let bytes = plate.ground.iter().flatten().copied().chain(marks);
        bytes.fold(0xcbf29ce484222325, |h, b| {
            (h ^ b as u64).wrapping_mul(0x100000001b3)
        })
    }

    #[test]
    fn plates_stay_as_they_were_approved() {
        let mut port = Port::new();
        let seen = [
            (true, 0.0),
            (true, 6.5),
            (true, 13.0),
            (false, 6.5),
            (false, 17.5),
        ]
        .map(|(dark, t)| print(&plate(&mut port, dark, t)));
        assert_eq!(
            seen,
            [
                0xa49537ea72ba37d1,
                0xc40a5c8cbc2ea412,
                0xcc1ebed5324f71f9,
                0x70446a220aeb38ee,
                0x9e1074b00d92d98c
            ],
            "{seen:#x?}"
        );
        // nothing of an earlier picture is left behind
        assert_eq!(print(&plate(&mut port, true, 6.5)), seen[1]);
        assert_eq!(print(&plate(&mut Port::new(), true, 6.5)), seen[1]);
    }

    #[test]
    fn the_loop_closes() {
        let mut port = Port::new();
        for dark in [true, false] {
            for t in [0.0, 6.5, 13.0, 21.25] {
                let now = print(&plate(&mut port, dark, t));
                assert_eq!(now, print(&plate(&mut port, dark, t + LOOP)));
            }
            // it rests at the painting as he left it on both sides of the seam, and arrives there without a jump
            let rest = plate(&mut port, dark, 0.0);
            assert_eq!(print(&rest), print(&plate(&mut port, dark, 23.99)));
            let near = plate(&mut port, dark, 23.45).cells();
            let moved = rest
                .cells()
                .iter()
                .zip(&near)
                .filter(|(a, b)| a != b)
                .count();
            assert!(moved < CW * CH / 100, "{moved} cells jump");
        }
    }

    #[test]
    fn the_name_is_written_once() {
        let port = Port::new();
        assert!(port.logo(true, 0.0).0.is_empty());
        let (part, all) = (port.logo(true, 0.3).0, port.logo(true, 1.0).0);
        assert!(!part.is_empty() && part.len() < all.len());
        assert_eq!(all.len(), 1021);
        assert_eq!(all, port.logo(true, 30.0).0);
    }
}
