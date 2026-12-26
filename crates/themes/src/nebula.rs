//! Cosmic Cliffs, after a photograph by the James Webb Space Telescope. The original is docs/design/themes/nebula.html; formulas and
//! order are the page's. `assets/nebula.py` made the asset.
//!
//! The lettering follows Marcellus (Brian J. Bonislawsky, Astigmatic, SIL Open Font License), stems set on the grid, the dot of the i a
//! star as Webb sees one.

use crate::kit::{Eight, Four, Whole, hex, unpack, widely};
use crate::{H as CH, Logo, LogoDot, Look, Plate, Rgb, Shape, Theme, W as CW};
use std::f64::consts::{PI, TAU};
use std::sync::OnceLock;

/// The photograph has two pixels to a cell each way.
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

/// The same noise out of a table, for the many places the haze asks about in every frame.
struct Grain(Vec<f32>);

impl Grain {
    /// The haze asks from -2 to 66 across and from 0 to 20 down.
    const FROM: i32 = -4;
    const WIDE: usize = 80;
    const HIGH: usize = 24;

    fn new() -> Self {
        Grain(
            (0..Self::WIDE * Self::HIGH)
                .map(|k| {
                    hash(
                        (k % Self::WIDE) as i32 + Self::FROM,
                        (k / Self::WIDE) as i32,
                    ) as f32
                })
                .collect(),
        )
    }

    #[inline(always)]
    fn at<const WIDE: bool>(&self, x: Eight<WIDE>, y: Eight<WIDE>) -> Eight<WIDE> {
        let all = Eight::<WIDE>::all;
        let x = x.sub(all(Self::FROM as f32)); // never below 0, so cutting is rounding down
        let (i, j) = (x.cut(), y.cut());
        let (f, g) = (x.sub(i.number()), y.sub(j.number()));
        let curve = |f: Eight<WIDE>| f.mul(f).mul(all(3.0).sub(all(2.0).mul(f)));
        let (u, v) = (curve(f), curve(g));
        let k = j.times(Self::WIDE as i32).add(i);
        let at = |n: usize| Eight::from(&self.0, k.add(Whole::all(n as i32)));
        let (a, b, c, d) = (at(0), at(1), at(Self::WIDE), at(Self::WIDE + 1));
        a.add(b.sub(a).mul(u))
            .add(c.sub(a).mul(v))
            .add(a.sub(b).sub(c).add(d).mul(u).mul(v))
    }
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
    if t < 0.8 {
        0.0
    } else if t < 11.6 {
        ease((t - 0.8) / 10.8)
    } else if t < 13.0 {
        1.0
    } else if t < 23.8 {
        1.0 - ease((t - 13.0) / 10.8)
    } else {
        0.0
    }
}

// ---- the picture, once
/// Where the gas of a point comes from: this many steps either way along its stream, `LEN` pixels in all.
const STEP: usize = 8;
const LEN: f64 = 14.0;
const WAY: usize = 2 * STEP + 1;
const CYCLES: f64 = 3.0;

/// Cell x, y, size 0 to 3, tint.
#[rustfmt::skip]
const STARS: [[u8; 4]; 169] = [
    [72, 8, 3, 0], [81, 25, 3, 1], [174, 26, 3, 1], [151, 39, 3, 0], [185, 94, 3, 2], [42, 83, 3, 2],
    [132, 89, 1, 0], [166, 77, 2, 0], [52, 68, 1, 0], [6, 36, 2, 1], [108, 25, 1, 1], [129, 2, 2, 1],
    [30, 10, 2, 1], [20, 80, 1, 0], [18, 38, 1, 0], [58, 64, 1, 0], [171, 12, 1, 1], [163, 13, 1, 1],
    [189, 18, 1, 1], [144, 19, 1, 1], [54, 25, 1, 0], [2, 71, 1, 1], [27, 51, 1, 0], [75, 63, 1, 0],
    [167, 9, 1, 1], [109, 11, 1, 1], [14, 21, 1, 0], [61, 40, 1, 1], [154, 30, 0, 1], [183, 12, 0, 1],
    [15, 89, 0, 0], [132, 12, 0, 1], [30, 85, 0, 1], [20, 94, 0, 0], [44, 49, 0, 0], [14, 2, 0, 1],
    [114, 99, 0, 0], [42, 17, 0, 2], [87, 68, 0, 1], [121, 62, 0, 0], [67, 60, 0, 1], [43, 38, 0, 1],
    [93, 76, 0, 0], [55, 3, 0, 2], [54, 94, 0, 1], [4, 89, 0, 0], [3, 15, 0, 1], [57, 22, 0, 0],
    [191, 82, 0, 0], [156, 5, 0, 1], [39, 25, 0, 1], [30, 92, 0, 1], [11, 18, 0, 1], [24, 28, 0, 0],
    [72, 20, 0, 0], [105, 94, 0, 0], [189, 14, 0, 1], [192, 63, 0, 0], [3, 63, 0, 1], [24, 25, 0, 1],
    [165, 89, 0, 1], [142, 84, 0, 0], [189, 6, 0, 1], [21, 58, 0, 1], [19, 23, 0, 1], [143, 92, 0, 0],
    [193, 47, 0, 1], [135, 31, 0, 1], [136, 61, 0, 1], [82, 66, 0, 1], [47, 47, 0, 1], [75, 74, 0, 1],
    [122, 21, 0, 1], [150, 12, 0, 1], [32, 44, 0, 0], [109, 19, 0, 1], [182, 40, 0, 0], [109, 59, 0, 1],
    [44, 43, 0, 1], [95, 68, 0, 1], [42, 64, 0, 1], [99, 54, 0, 1], [22, 86, 0, 0], [60, 58, 0, 1],
    [35, 26, 0, 1], [99, 92, 0, 0], [29, 25, 0, 1], [74, 83, 0, 1], [53, 61, 0, 1], [158, 79, 0, 0],
    [169, 68, 0, 0], [157, 8, 0, 1], [81, 56, 0, 1], [104, 55, 0, 1], [59, 50, 0, 1], [7, 6, 0, 2],
    [17, 9, 0, 2], [162, 16, 0, 1], [9, 15, 0, 1], [144, 22, 0, 1], [134, 46, 0, 1], [60, 46, 0, 2],
    [36, 14, 0, 2], [35, 6, 0, 1], [99, 28, 0, 0], [161, 27, 0, 1], [93, 48, 0, 1], [39, 33, 0, 1],
    [104, 12, 0, 1], [125, 52, 0, 1], [160, 11, 0, 1], [162, 35, 0, 1], [173, 35, 0, 1], [147, 8, 0, 1],
    [131, 42, 0, 1], [156, 15, 0, 1], [64, 26, 0, 1], [136, 20, 0, 0], [120, 11, 0, 1], [51, 14, 0, 2],
    [141, 29, 0, 1], [186, 14, 0, 1], [132, 51, 0, 1], [155, 11, 0, 0], [100, 20, 0, 1], [133, 55, 0, 1],
    [99, 2, 0, 2], [150, 24, 0, 1], [125, 28, 0, 0], [125, 22, 0, 1], [103, 3, 0, 1], [199, 4, 0, 1],
    [95, 18, 0, 1], [39, 15, 0, 1], [137, 34, 0, 1], [182, 3, 0, 1], [124, 3, 0, 1], [189, 2, 0, 0],
    [113, 13, 0, 1], [20, 6, 0, 2], [133, 27, 0, 1], [61, 35, 0, 1], [190, 11, 0, 1], [160, 8, 0, 1],
    [129, 18, 0, 1], [90, 30, 0, 2], [138, 47, 0, 1], [123, 48, 0, 1], [101, 48, 0, 1], [62, 14, 0, 2],
    [104, 16, 0, 0], [110, 22, 0, 0], [19, 19, 0, 2], [174, 14, 0, 1], [23, 2, 0, 2], [151, 2, 0, 1],
    [177, 13, 0, 1], [115, 22, 0, 1], [192, 17, 0, 1], [49, 32, 0, 2], [135, 38, 0, 1], [12, 13, 0, 1],
    [24, 22, 0, 1], [19, 12, 0, 2], [54, 13, 0, 2], [94, 10, 0, 0], [141, 37, 0, 1], [50, 39, 0, 2],
    [29, 18, 0, 2],
];
/// Length of the rays of the large ones, which come first, in cells.
const RAYS: [f64; 13] = [
    11.4, 5.4, 9.6, 6.4, 12.0, 6.9, 0.0, 4.4, 0.0, 4.0, 0.0, 4.2, 4.6,
];

/// A star that is born while one watches: cell, moment, size, tint.
struct Birth {
    x: i32,
    y: i32,
    at: f64,
    size: f64,
    tint: u8,
}

const fn birth(x: i32, y: i32, at: f64, size: f64, tint: u8) -> Birth {
    Birth {
        x,
        y,
        at,
        size,
        tint,
    }
}

const BORN: [Birth; 5] = [
    birth(21, 64, 0.08, 0.85, 0),
    birth(148, 83, 0.22, 1.1, 1),
    birth(68, 86, 0.38, 0.7, 1),
    birth(181, 51, 0.5, 0.75, 0),
    birth(29, 76, 0.59, 0.62, 1),
];

#[inline(always)]
fn taste(p: &[Px], k: usize, w: [f32; 4]) -> Four {
    let p = &p[k..k + W + 2];
    Four::sum([&p[0], &p[1], &p[W], &p[W + 1]], w)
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

/// The photograph as the page decodes it, 400 by 200, in 8 bits.
fn decode(y: &[u8], u: &[u8], v: &[u8]) -> Vec<Rgb> {
    let (y, u, v) = (whole(y, W), grown(&whole(u, CW)), grown(&whole(v, CW)));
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

/// `box` of the page: the mean over `2 r + 1` pixels each way, twice.
fn soften(a: &mut [f32], r: usize) {
    let mut b = vec![0f32; N];
    let n = (2 * r + 1) as f64;
    let before = |i: usize| i.saturating_sub(r);
    for _ in 0..2 {
        for (b, a) in b
            .as_chunks_mut::<W>()
            .0
            .iter_mut()
            .zip(a.as_chunks::<W>().0)
        {
            let mut s = a[0] as f64 * r as f64 + a[..=r].iter().map(|&v| v as f64).sum::<f64>();
            for x in 0..W {
                b[x] = (s / n) as f32;
                s += a[(x + r + 1).min(W - 1)] as f64 - a[before(x)] as f64;
            }
        }
        for x in 0..W {
            let at = |y: usize| b[y * W + x] as f64;
            let mut s = at(0) * r as f64 + (0..=r).map(at).sum::<f64>();
            for y in 0..H {
                a[y * W + x] = (s / n) as f32;
                s += at((y + r + 1).min(H - 1)) - at(before(y));
            }
        }
    }
}

/// How a pixel moves and takes the light.
#[derive(Clone, Copy, Default)]
struct Spot {
    /// Two whirls, across and down.
    cux: [f32; 2],
    cuy: [f32; 2],
    drift: f32,
    /// Slope of the dust, for the light that wanders over it.
    rel: [f32; 2],
    /// Closeness to the ridge, seen from the dust and from the sky.
    rim: f32,
    haze: f32,
    /// Height over the ridge; how far the haze there is drawn up by the end of the watch.
    height: f32,
    lift: f32,
}

struct Scene {
    /// The mean colour along the stream, which stays, and the difference from it, which moves.
    base: Vec<Px>,
    det: Vec<Px>,
    dust: Vec<bool>,
    /// Of the four pixels that begin here: 0 all sky, 1 all dust, 2 mixed. Then the same of the first and the last alone.
    four: Vec<u8>,
    two: Vec<u8>,
    spots: Vec<Spot>,
    /// A place for every pixel, `WAY` times: see `by_step`.
    way: Vec<[f32; 2]>,
    /// Ground of every cell, and which of its four pixels belong to it.
    plate: Vec<u8>,
    edge: Vec<u8>,
}

/// Follows the stream both ways from every pixel of some rows, without ever crossing the edge between dust and sky.
fn follow(way: &mut [[f32; 2]], from: usize, dust: &[bool], v: &[[f32; 2]]) {
    let taste = |x: f64, y: f64| -> [f64; 2] {
        let (x, y) = (
            x.clamp(0.0, W as f64 - 1.001),
            y.clamp(0.0, H as f64 - 1.001),
        );
        let (i, j) = (x as usize, y as usize);
        let (f, g, k) = (x - i as f64, y - j as f64, j * W + i);
        let (a, b) = (&v[k..k + 2], &v[k + W..k + W + 2]);
        std::array::from_fn(|c| {
            (a[0][c] as f64 * (1.0 - f) + a[1][c] as f64 * f) * (1.0 - g)
                + (b[0][c] as f64 * (1.0 - f) + b[1][c] as f64 * f) * g
        })
    };
    let near = |x: f64, y: f64| {
        let (x, y) = ((x + 0.5).max(0.0) as usize, (y + 0.5).max(0.0) as usize);
        dust[y.min(H - 1) * W + x.min(W - 1)]
    };
    for (k, way) in (from..).zip(way.as_chunks_mut::<WAY>().0) {
        let at = ((k % W) as f64, (k / W) as f64);
        *way = [[at.0 as f32, at.1 as f32]; WAY];
        for d in [-1.0, 1.0] {
            let h = LEN / STEP as f64 * d;
            let (mut x, mut y) = at;
            for s in 1..=STEP {
                let [u, v] = taste(x, y);
                let [u, v] = taste(x + u * h * 0.5, y + v * h * 0.5);
                let (a, b) = (x + u * h, y + v * h);
                let go = near(a, b) == dust[k];
                if go {
                    (x, y) = (a, b);
                }
                let place = [x as f32, y as f32];
                if d < 0.0 {
                    way[..=STEP - s].fill(place);
                } else {
                    way[STEP + s..].fill(place);
                }
                if !go {
                    break;
                }
            }
        }
    }
}

/// How high the haze over every column climbs: it is boiled off the ridge in tongues, each at its own pace; behind the name it stays
/// low. Height and lift for every pixel.
fn haze(dust: &[bool]) -> (Vec<f32>, Vec<f32>) {
    let around = |x: usize, r: isize| {
        (-r..=r).map(move |d| (x as isize + d).clamp(0, W as isize - 1) as usize)
    };
    let top: Vec<usize> = (0..W)
        .map(|x| (0..H - 1).find(|y| dust[y * W + x]).unwrap_or(H - 1))
        .collect();
    let ridge: Vec<f64> = (0..W)
        .map(|x| around(x, 5).map(|i| top[i]).min().unwrap_or(H) as f64)
        .collect();
    let (mut height, mut lift) = (vec![0f32; N], vec![0f32; N]);
    for col in 0..W {
        let m: f64 = around(col, 6).map(|i| ridge[i] / 13.0).sum();
        let x = col as f64;
        let calm = 1.0 - 0.8 * sm(116.0, 144.0, x) * sm(286.0, 258.0, x);
        let tongue = 0.12
            + 0.75 * sm(0.25, 0.8, noise(x * 0.085 + 5.0, 2.5))
            + 0.55 * (noise(x * 0.23, 9.5) - 0.4)
            + 0.7 * (-(x - 103.0) * (x - 103.0) / 150.0).exp()
            + 0.35 * (-(x - 56.0) * (x - 56.0) / 260.0).exp();
        let a = (tongue * calm).max(0.0);
        for y in 0..H {
            let h = (m - y as f64).max(0.0);
            height[y * W + col] = h as f32;
            lift[y * W + col] = (a * (-h * h / 1500.0).exp()) as f32;
        }
    }
    // softened sideways, so no upright seam stands where the cliff falls away; never so far that dust would be drawn into the sky
    let soft = |row: &[f32]| {
        let mut row = row.to_vec();
        for _ in 0..2 {
            row = (0..W)
                .map(|x| (around(x, 9).map(|i| row[i] as f64).sum::<f64>() / 19.0) as f32)
                .collect();
        }
        row
    };
    let rows = height.as_chunks_mut::<W>().0.iter_mut();
    for (height, lift) in rows.zip(lift.as_chunks_mut::<W>().0) {
        let softer = soft(height);
        for (h, s) in height.iter_mut().zip(softer) {
            *h = (s as f64).min(*h as f64 * 1.6) as f32;
        }
        let softer = soft(lift);
        lift.copy_from_slice(&softer);
    }
    (height, lift)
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
    fn new(data: &[u8], enc: &[f32]) -> Self {
        let (y, rest) = data.split_at(N);
        let (u, rest) = rest.split_at(CW * CH);
        let (v, rest) = rest.split_at(CW * CH);
        let (vx, rest) = rest.split_at(CW * CH);
        let (vy, mat) = rest.split_at(CW * CH);
        let lin: Vec<f32> = (0..256).map(|i| light(i as u8)).collect();
        let p0: Vec<Px> = decode(y, u, v)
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
        let mat: Vec<f32> = whole(&mat[..N], W)
            .iter()
            .map(|&v| (v as f64 / 255.0) as f32)
            .collect();
        let dust: Vec<bool> = mat.iter().map(|&v| v > 0.5).collect();
        let (vx, vy) = (whole(vx, CW), whole(vy, CW));
        let stream: Vec<[f32; 2]> = (0..N)
            .map(|k| {
                let fx = ((k % W) as f64 / 2.0 - 0.25).clamp(0.0, 198.99);
                let fy = ((k / W) as f64 / 2.0 - 0.25).clamp(0.0, 98.99);
                let (i, j) = (fx as usize, fy as usize);
                let (f, g) = (fx - i as f64, fy - j as f64);
                [&vx, &vy].map(|m| {
                    let s = |a: usize, b: usize| m[(j + b) * CW + i + a] as f64;
                    let v = (s(0, 0) * (1.0 - f) + s(1, 0) * f) * (1.0 - g)
                        + (s(0, 1) * (1.0 - f) + s(1, 1) * f) * g;
                    ((v - 128.0) / 120.0) as f32
                })
            })
            .collect();

        let mut way = vec![[0f32; 2]; N * WAY];
        // the one long job, shared out: a few rows at a time, for rows full of sky and rows full of dust take differently long
        std::thread::scope(|s| {
            const ROWS: usize = H / 4;
            for (i, part) in way.chunks_mut(ROWS * W * WAY).enumerate() {
                let (dust, stream) = (&dust, &stream);
                s.spawn(move || follow(part, i * ROWS * W, dust, stream));
            }
        });

        let bell: [f64; WAY] = std::array::from_fn(|s| {
            0.5 + 0.5 * ((s as f64 - STEP as f64) / (STEP as f64 + 1.0) * PI).cos()
        });
        let all: f64 = bell.iter().sum();
        let base: Vec<Px> = way
            .as_chunks::<WAY>()
            .0
            .iter()
            .map(|way| {
                let mut sum = [0f64; 4];
                for (p, c) in way.iter().zip(bell) {
                    let (i, j) = ((p[0] as f64 + 0.5) as usize, (p[1] as f64 + 0.5) as usize);
                    let p = &p0[j.min(H - 1) * W + i.min(W - 1)];
                    (0..4).for_each(|z| sum[z] += p[z] as f64 * c);
                }
                sum.map(|v| (v / all) as f32)
            })
            .collect();
        let det = p0
            .iter()
            .zip(&base)
            .map(|(p, b)| std::array::from_fn(|c| p[c] - b[c]))
            .collect();

        let cells = (0..CW * CH).map(|c| {
            let k = c / CW * 2 * W + c % CW * 2;
            let k = [k, k + 1, k + W, k + W + 1];
            let ground = k.iter().map(|&k| mat[k] as f64).sum::<f64>() > 2.0;
            let mask = (0..4).fold(0, |m, i| m | ((dust[k[i]] == ground) as u8) << i);
            (ground as u8, if mask == 0 { 15 } else { mask })
        });
        let (plate, edge) = cells.unzip();

        // height of the dust, taken from its light
        let mut l: Vec<f32> = p0
            .iter()
            .zip(&dust)
            .map(|(p, &d)| {
                if d {
                    show(enc, bright(p.map(f64::from))) as f32
                } else {
                    0.45
                }
            })
            .collect();
        soften(&mut l, 2);
        let (mut near, mut far) = (mat.clone(), mat);
        soften(&mut near, 5);
        soften(&mut far, 9);
        let (height, lift) = haze(&dust);
        let spots = (0..N)
            .map(|k| {
                let (col, row) = (k % W, k / W);
                let (x, y) = (col as f64, row as f64);
                let s = if dust[k] { 0.030 } else { 0.022 };
                let whirl = |a: f64, b: f64| (noise(a, b) - 0.5) as f32;
                let inner = (1..W - 1).contains(&col) && (1..H - 1).contains(&row);
                let slope = |a: usize, b: usize| ((l[b] as f64 - l[a] as f64) * 9.0) as f32;
                Spot {
                    cux: [
                        whirl(x * s, y * s + 40.0),
                        whirl(x * s * 2.1 + 20.0, y * s * 2.1),
                    ],
                    cuy: [
                        whirl(x * s + 9.0, y * s + 70.0),
                        whirl(x * s * 2.1 + 50.0, y * s * 2.1 + 7.0),
                    ],
                    drift: ((noise(x * 0.02 + 3.0, y * 0.03 + 8.0) - 0.5) * 1.3) as f32,
                    rel: if dust[k] && inner {
                        [slope(k - 1, k + 1), slope(k - W, k + W)]
                    } else {
                        [0.0; 2]
                    },
                    rim: if dust[k] {
                        sm(0.92, 0.55, near[k] as f64) as f32
                    } else {
                        0.0
                    },
                    haze: if dust[k] {
                        0.0
                    } else {
                        sm(0.0, 0.45, far[k] as f64) as f32
                    },
                    height: height[k],
                    lift: lift[k],
                }
            })
            .collect();

        let of = |k: &[usize]| {
            let n = k.iter().filter(|&&k| dust[k.min(N - 1)]).count();
            if n == 0 {
                0
            } else if n == k.len() {
                1
            } else {
                2
            }
        };
        Scene {
            four: (0..N).map(|k| of(&[k, k + 1, k + W, k + W + 1])).collect(),
            two: (0..N).map(|k| of(&[k, k + W + 1])).collect(),
            base,
            det,
            dust,
            spots,
            way: by_step(&way),
            plate,
            edge,
        }
    }
}

// ---- print: five sizes of dot, the ink chosen so that dot and ground together give the colour of the picture
const RAD: [f64; 5] = [0.24, 0.35, 0.44, 0.52, 0.6];
const LO: f64 = 0.1;
const HI: f64 = 0.7;
const DITH: f64 = 0.6;
const BAY: [f64; 16] = [
    0.0, 8.0, 2.0, 10.0, 12.0, 4.0, 14.0, 6.0, 3.0, 11.0, 1.0, 9.0, 15.0, 7.0, 13.0, 5.0,
];

/// From -0.5 to 0.5.
fn bay(x: usize, y: usize) -> f64 {
    (BAY[(y & 3) * 4 + (x & 3)] + 0.5) / 16.0 - 0.5
}

/// Ground of sky and dust, and how much brighter the picture is printed on them; dark version first.
const GROUND: [[u32; 2]; 2] = [[0x081038, 0x1b0a12], [0x0a1748, 0x260d14]];
const GAIN: [[f64; 2]; 2] = [[1.0, 1.0], [1.3, 1.24]];
/// The star of the i, then the letters from top to bottom.
const LOGO: [[u32; 7]; 2] = [
    [
        0xffffff, 0xdcecff, 0xeef2f6, 0xfff3dc, 0xffe3b0, 0xffcb80, 0xfbb158,
    ],
    [
        0xd9741c, 0x17357e, 0x26397a, 0x4b3a68, 0x85402f, 0xa84a1a, 0xbf560f,
    ],
];
/// Blue, golden and violet stars, from the heart to the ends of the rays.
const TINT: [[u32; 3]; 3] = [
    [0xffffff, 0xbcd8ff, 0x6fa4ee],
    [0xffffff, 0xffe6b4, 0xf3bc72],
    [0xffffff, 0xd6ccff, 0x9d92ee],
];
#[rustfmt::skip]
const PAL: [[u32; 25]; 2] = [
    [
        0x2473e3, 0x409bed, 0x225bbf, 0x1f4295, 0x568ec5, 0x83c2ee, 0x202f62, 0x1d1f3c, 0x503167,
        0x20140d, 0x643048, 0xe6bf93, 0xa15770, 0xfbf0c1, 0x51211d, 0x993e34, 0x86301c, 0xffd58a,
        0xd9945f, 0xbb5830, 0xd27640, 0xffb05b, 0xc7451b, 0xe96326, 0xfb8a38,
    ],
    [
        0x267cf0, 0x225ecd, 0x4faff8, 0x4e8fd5, 0x20459d, 0x92d4f6, 0x232d5e, 0x101c37, 0x50356e,
        0x1b170c, 0xf8fade, 0xe6bc96, 0x733a5a, 0x4b2124, 0xb4626d, 0x762e26, 0xfbe9a7, 0xab4d38,
        0xdf8a5d, 0xa63921, 0xfece78, 0xd45429, 0xffae56, 0xfe8b3a, 0xf16b2a,
    ],
];

/// What a byte is in linear light.
fn light(v: u8) -> f32 {
    (v as f64 / 255.0).powf(2.2) as f32
}

/// From linear light to what the screen is given.
fn show(enc: &[f32], v: f64) -> f64 {
    enc[(v.clamp(0.0, 1.0) * 4096.0 + 0.5) as usize] as f64
}

fn bright(c: [f64; 4]) -> f64 {
    0.3 * c[0] + 0.55 * c[1] + 0.15 * c[2]
}

/// The inks and grounds of one version.
struct Inks {
    ground: [Rgb; 2],
    light: [[f64; 4]; 2],
    /// How bright the grounds are, and a little more.
    level: [f64; 2],
    pal: [Rgb; 25],
    /// The ink for every colour in 5 bits a channel, 255 until it is asked for.
    near: Vec<u8>,
}

impl Inks {
    fn new(v: usize, enc: &[f32]) -> Self {
        let ground = GROUND[v].map(hex);
        let light = ground.map(|c| [c[0], c[1], c[2], 0].map(|v| light(v) as f64));
        Inks {
            ground,
            light,
            level: light.map(|c| show(enc, bright(c)) * 1.04),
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
                let p = p.map(|v| v as f64 / 255.0);
                let (dr, dg, db, m) = (p[0] - r, p[1] - g, p[2] - b, (p[0] + r) / 2.0);
                let d = (2.0 + m) * dr * dr + 4.0 * dg * dg + (3.0 - m) * db * db;
                if d < least {
                    least = d;
                    *slot = i as u8;
                }
            }
        }
        self.pal[*slot as usize]
    }
}

/// The light of the stars, cell by cell.
struct Sky {
    light: Vec<f32>,
    tint: Vec<u8>,
}

impl Sky {
    fn lit(&mut self, x: i32, y: i32, v: f64, tint: u8) {
        if (0..CW as i32).contains(&x) && (0..CH as i32).contains(&y) {
            let k = y as usize * CW + x as usize;
            if v > self.light[k] as f64 {
                self.light[k] = v as f32;
                self.tint[k] = tint;
            }
        }
    }

    /// White heart, six long rays and two short ones, as the mirrors of Webb draw them. Rays climb one dot in two, so they print clean.
    /// `l` is their length in cells.
    fn star(&mut self, x: i32, y: i32, l: f64, v: f64, tint: u8) {
        self.lit(x, y, v, tint);
        if l < 1.0 {
            return;
        }
        let near = (l / 3.0).clamp(0.0, 1.0) * v;
        for (a, b) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            self.lit(x + a, y + b, near * 0.86, tint);
        }
        let slant = sm(4.4, 6.4, l);
        if slant > 0.0 {
            for (a, b) in [(1, 1), (-1, 1), (1, -1), (-1, -1)] {
                self.lit(x + a, y + b, near * 0.45 * slant, tint);
            }
        }
        for i in 2..=l as i32 {
            let f = v * (1.0 - (i - 1) as f64 / (l + 0.01)).powf(1.15);
            self.lit(x, y - i, f, tint);
            self.lit(x, y + i, f, tint);
        }
        let e = if slant > 0.0 { l * 0.86 } else { 0.0 };
        for i in 2..=e as i32 {
            let f = slant * v * (1.0 - (i - 1) as f64 / (e + 0.01)).powf(1.25);
            let j = i >> 1;
            for (a, b) in [(-1, -1), (-1, 1), (1, -1), (1, 1)] {
                if i & 1 == 1 {
                    self.lit(x + a * i, y + b * j, f * 0.5, tint);
                    self.lit(x + a * i, y + b * (j + 1), f * 0.5, tint);
                } else {
                    self.lit(x + a * i, y + b * j, f, tint);
                }
            }
        }
        let s = l * 0.34;
        for i in 2..=s as i32 {
            let f = 0.7 * v * (1.0 - (i - 1) as f64 / (s + 0.01));
            self.lit(x - i, y, f, tint);
            self.lit(x + i, y, f, tint);
        }
    }

    fn shine(&mut self, u: f64) {
        self.light.fill(0.0);
        for (i, &[x, y, size, tint]) in STARS.iter().enumerate() {
            let (n, h) = (i as i32, hash(i as i32, 7));
            let f = (2 + n * 5 % 4) as f64;
            let a = (TAU * (f * u + h)).sin() - (TAU * h).sin();
            let b = (TAU * ((f + 3.0) * u + h * 3.7)).sin() - (TAU * h * 3.7).sin();
            let w = a * 0.6 + b * 0.4;
            let (l, v) = match size {
                0 => {
                    let v = 0.26 + 0.6 * hash(n, 3).powf(1.6);
                    (0.0, v * (1.0 + 0.36 * w))
                }
                1 => (1.1 + 0.9 * w, 1.0 + 0.36 * w),
                _ => {
                    let l = RAYS[i];
                    let much = if l > 9.0 { 0.13 } else { 0.09 };
                    (l * (1.0 + much * w), 1.0 + 0.1 * w)
                }
            };
            self.star(x as i32, y as i32, l, v.clamp(0.0, 1.0), tint);
        }
        for s in &BORN {
            let p = (u - s.at) / 0.34;
            if p > 0.0 {
                let flare = 1.0 + 0.35 * sm(0.25, 0.5, p) * sm(1.0, 0.6, p);
                let l = 6.6 * s.size * sm(0.12, 0.5, p) * flare;
                self.star(s.x, s.y, l, sm(0.0, 0.22, p), s.tint);
            }
        }
    }
}

pub struct Port {
    scene: Scene,
    spots: Vec<Spots>,
    enc: Vec<f32>,
    inks: [Inks; 2],
    /// How much of a cell each size of dot covers.
    cover: [f64; 5],
    grain: Grain,
    /// Worked over in every frame.
    out: Vec<Px>,
    sky: Sky,
    beam: Vec<f32>,
}

/// The beam is the same along slanted lines. In ten thousandths of the width: 25 for a pixel to the right, 11 for one down.
const BEAM: usize = 25 * W + 11 * H;

/// The spots of eight pixels in a row, each quantity together.
#[repr(align(32))]
struct Spots {
    cux: [[f32; 8]; 2],
    cuy: [[f32; 8]; 2],
    drift: [f32; 8],
    rel: [[f32; 8]; 2],
    rim: [f32; 8],
    haze: [f32; 8],
    height: [f32; 8],
    lift: [f32; 8],
    dust: [bool; 8],
    on_dust: Eight<false>,
}

impl Spots {
    fn all(scene: &Scene) -> Vec<Self> {
        let eights = scene
            .spots
            .as_chunks::<8>()
            .0
            .iter()
            .zip(scene.dust.as_chunks::<8>().0);
        eights
            .map(|(s, &dust)| {
                let of = |f: fn(&Spot) -> f32| std::array::from_fn(|i| f(&s[i]));
                Spots {
                    cux: [of(|s| s.cux[0]), of(|s| s.cux[1])],
                    cuy: [of(|s| s.cuy[0]), of(|s| s.cuy[1])],
                    drift: of(|s| s.drift),
                    rel: [of(|s| s.rel[0]), of(|s| s.rel[1])],
                    rim: of(|s| s.rim),
                    haze: of(|s| s.haze),
                    height: of(|s| s.height),
                    lift: of(|s| s.lift),
                    dust,
                    on_dust: Eight::mask(dust),
                }
            })
            .collect()
    }
}

/// The first of the four pixels around eight places, and how much each of them counts.
#[inline(always)]
fn between<const WIDE: bool>(x: Eight<WIDE>, y: Eight<WIDE>) -> ([i32; 8], [[f32; 8]; 4]) {
    let x = x.clamp(0.0, W as f32 - 1.001);
    let y = y.clamp(0.0, H as f32 - 1.001);
    let (i, j) = (x.cut(), y.cut());
    let (f, g) = (x.sub(i.number()), y.sub(j.number()));
    let (e, d) = (Eight::all(1.0).sub(f), Eight::all(1.0).sub(g));
    (
        j.times(W as i32).add(i).0,
        [e.mul(d).0, f.mul(d).0, e.mul(g).0, f.mul(g).0],
    )
}

impl Port {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        let data = unpack(include_bytes!("../assets/nebula.z"));
        let enc: Vec<f32> = (0..4097)
            .map(|i| (i as f64 / 4096.0).powf(1.0 / 2.2) as f32)
            .collect();
        let mut scene = Scene::new(&data, &enc);
        let spots = Spots::all(&scene);
        scene.spots = vec![];
        Port {
            spots,
            scene,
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
            grain: Grain::new(),
            out: vec![[0.0; 4]; N],
            sky: Sky {
                light: vec![0.0; CW * CH],
                tint: vec![0; CW * CH],
            },
            beam: vec![0.0; BEAM],
        }
    }

    widely!(Port, paint => paint_at(u: f64));

    /// `u`: 0 the picture as it was taken, 1 the end of the watch.
    #[inline(always)]
    fn paint_at<const WIDE: bool>(&mut self, u: f64) {
        let (s, grain) = (&self.scene, &self.grain);
        let live = sm(0.0, 0.08, u) * sm(1.0, 0.92, u);
        // one broad beam goes over the ridges from left to right, a weaker one after it
        let first = mix(-0.25, 1.3, u);
        for (i, w) in self.beam.iter_mut().enumerate() {
            let e = (i as f64 - 11.0 * CH as f64) / 10000.0;
            let (a, b) = (e - first, e - (first - 0.62));
            *w = (live * ((-a * a * 42.0).exp() + 0.7 * (-b * b * 42.0).exp())) as f32;
        }
        // the light leans from side to side
        let lean = [
            ((TAU * u).sin() * 0.62) as f32,
            (-0.42 * (1.0 - (TAU * u).cos()) * 0.5) as f32,
        ];
        let turn = |a: f64| (a.sin() as f32, (1.0 - a.cos()) as f32);
        let ((sa, ca), (sb, cb)) = (turn(TAU * u), turn(TAU * 2.0 * u));
        let ph0 = 0.5 + CYCLES * u;
        let (ph0, live, u) = ((ph0 - ph0.floor()) as f32, live as f32, u as f32);

        let all = Eight::<WIDE>::all;
        let (one, half) = (all(1.0), all(0.5));
        let steps = all(STEP as f32);
        for (n, (out, spot)) in self
            .out
            .as_chunks_mut::<8>()
            .0
            .iter_mut()
            .zip(&self.spots)
            .enumerate()
        {
            let (col, row) = (n * 8 % W, n * 8 / W);
            let x = Eight::<WIDE>(std::array::from_fn(|i| (col + i) as f32));
            let (y, dust) = (all(row as f32), Eight(spot.on_dust.0));
            let [ax, bx] = spot.cux.map(Eight::<WIDE>);
            let [ay, by] = spot.cuy.map(Eight::<WIDE>);
            let rim = Eight(spot.rim);
            let am = dust.pick(all(3.2).mul(one.sub(rim)), all(7.0));
            let ((sa, ca), (sb, cb)) = ((all(sa), all(ca)), (all(sb), all(cb)));
            let cx = am.mul(
                ax.mul(sa)
                    .add(ay.mul(ca))
                    .add(all(0.6).mul(bx.mul(sb).add(by.mul(cb)))),
            );
            let cy = am.mul(
                ay.mul(sa)
                    .sub(ax.mul(ca))
                    .add(all(0.6).mul(by.mul(sb).sub(bx.mul(cb)))),
            );
            let lift = Eight(spot.lift);
            let up = one.sub(one.div(one.add(all(u).mul(lift).mul(all(1.5)))));
            let cy = dust.pick(cy, Eight(spot.height).mul(up).add(half.mul(cy)));

            // what stays
            let (j, w) = between(x.add(cx), y.add(cy));
            let mut c: [Four; 8] = std::array::from_fn(|i| {
                if s.four[j[i] as usize] == spot.dust[i] as u8 {
                    taste(&s.base, j[i] as usize, w.map(|w| w[i]))
                } else {
                    Four::new(&s.base[n * 8 + i])
                }
            });
            let least = c;
            // what moves, in two halves of a cycle that take turns
            let ph = all(ph0).add(Eight(spot.drift).mul(all(live))).add(all(2.0)); // never below 0, so cutting is rounding down
            let fa = ph.sub(ph.cut().number());
            let fb = fa.less(half).pick(fa.add(half), fa.sub(half));
            let wa = one.sub(fa.mul(all(2.0)).sub(one).abs());
            let wb = one.sub(wa);
            let norm = one.div(wa.mul(wa).add(wb.mul(wb)).sqrt());
            for (f, wz) in [(fa, wa.mul(norm)), (fb, wb.mul(norm))] {
                let d = steps.sub(f.mul(all(2.0)).sub(one).mul(steps));
                let i = d.cut().min(2 * STEP as i32 - 1);
                let f = d.sub(i.number());
                // Two numbers to a place, and a whole picture of places to a step.
                let at = i
                    .times(N as i32)
                    .add(Whole::all((n * 8) as i32))
                    .add(Whole([0, 1, 2, 3, 4, 5, 6, 7]))
                    .times(2);
                let way = s.way.as_flattened();
                let from = |k: usize| Eight::from(way, at.add(Whole::all(k as i32)));
                let e = one.sub(f);
                let px = from(0).mul(e).add(from(2 * N).mul(f)).add(cx);
                let py = from(1).mul(e).add(from(2 * N + 1).mul(f)).add(cy);
                let (j, w) = between(px, py);
                for i in 0..8 {
                    if wz.0[i] < 0.01 {
                        continue;
                    }
                    let p = if s.two[j[i] as usize] == spot.dust[i] as u8 {
                        taste(&s.det, j[i] as usize, w.map(|w| w[i]))
                    } else {
                        Four::new(&s.det[n * 8 + i])
                    };
                    c[i] = c[i].add(p.mul(Four::all(wz.0[i])));
                }
            }

            // the light
            let first = 25 * col + 11 * row;
            let beam: [f32; 8] = std::array::from_fn(|i| self.beam[first + 25 * i]);
            let w = Eight::<WIDE>(beam);
            let [ra, rb] = spot.rel.map(Eight::<WIDE>);
            let g = one.add(ra.mul(all(lean[0]))).add(rb.mul(all(lean[1])));
            let on_dust = g
                .clamp(0.55, 1.6)
                .mul(one.add(w.mul(all(0.30).add(all(0.75).mul(rim)))));
            let blue = one.add(all(0.25).mul(w).mul(rim));
            let v = if live > 0.0 {
                let at = x.mul(all(0.055)).add(all(3.0)).add(cx.mul(all(0.05)));
                grain
                    .at(at, y.mul(all(0.018)).add(all(u).mul(all(7.0))))
                    .sub(half)
            } else {
                all(0.0)
            };
            let at = x.mul(all(0.16)).add(cx.mul(all(0.1)));
            let tongue = grain
                .at(at, y.mul(all(0.07)).add(all(u).mul(all(5.0))))
                .sub(all(0.45));
            let g = one
                .add(v.mul(all(live)).mul(all(1.1)))
                .add(w.mul(all(0.18).add(all(0.65).mul(Eight(spot.haze)))));
            let g = g.mul(one.add(all(u).mul(lift).mul(tongue).mul(all(1.1))));
            let g = dust.pick(on_dust, g);
            for i in 0..8 {
                if spot.dust[i] {
                    out[i] = c[i].mul(Four::all(g.0[i])).get();
                    out[i][2] *= blue.0[i];
                } else {
                    let mut c = c[i].max(least[i].mul(Four::all(0.78))).get();
                    c[0] = c[0].min(c[2] * 0.86);
                    out[i] = Four::new(&c).mul(Four::all(g.0[i])).get();
                }
            }
        }
    }

    /// New stars: first a white point, then its rays, then the dust around it warms and a thin shell of light opens. Backwards it goes
    /// home into the dust.
    fn warm(&mut self, u: f64) {
        for s in &BORN {
            let p = (u - s.at) / 0.34;
            if p <= 0.1 {
                continue;
            }
            let (bx, by) = (s.x * 2 + 1, s.y * 2 + 1);
            let warm = sm(0.1, 0.55, p) * (1.0 - 0.5 * sm(0.7, 1.1, p));
            let r = 4.0 + s.size * 17.0 * sm(0.40, 1.15, p);
            let shell = sm(0.40, 0.56, p) * sm(1.12, 0.7, p);
            let q = (r + 5.0).max(15.0 * s.size).ceil() as i32;
            for y in (by - q).max(0)..(by + q).min(H as i32) {
                for x in (bx - q).max(0)..(bx + q).min(W as i32) {
                    let (fx, fy) = (x as f64, y as f64);
                    let d = (fx + 0.5 - bx as f64).hypot(fy + 0.5 - by as f64);
                    let a = warm * 0.30 * (-d * d / (60.0 * s.size * s.size)).exp();
                    let rr = (d - r) / (1.5 + r * 0.07);
                    let c = if shell > 0.0 {
                        let torn = sm(0.22, 0.7, noise(fx * 0.13 + s.at * 40.0, fy * 0.13));
                        shell * 0.52 * (-rr * rr).exp() * torn
                    } else {
                        0.0
                    };
                    let o = &mut self.out[y as usize * W + x as usize];
                    o[0] += (a + c * 0.95) as f32;
                    o[1] += (a * 0.34 + c * 0.40) as f32;
                    o[2] += (a * 0.05 + c * 0.08) as f32;
                }
            }
        }
    }
}

fn mix(a: f64, b: f64, k: f64) -> f64 {
    a + (b - a) * k
}

/// Side of a dot of the lettering in page pixels, and how many of them the name is wide.
const G: f64 = 2.6;
const WIDE: usize = 109;

/// Place, radius, ink and moment of writing of every dot of the name.
fn letters() -> Vec<([f64; 3], usize, f64)> {
    let data = unpack(include_bytes!("../assets/nebula.z"));
    let grid = &data[2 * N + 4 * CW * CH..];
    // the dot of the i, 65.5 dots from the left and 22.5 above the baseline
    let mut dots = vec![];
    let mut put = |i: f64, j: f64, r: f64| {
        let at = [
            (65.5 - WIDE as f64 / 2.0 + i) * G,
            (j - 22.5) * G,
            r * G * 0.49,
        ];
        dots.push((at, 0, 65.0 / WIDE as f64 + 0.12 + 0.02 * i.hypot(j)));
    };
    for j in [-1.0, 0.0, 1.0] {
        for i in [-1.0, 0.0, 1.0] {
            put(i, j, 1.0);
        }
    }
    for a in [-1.0, 1.0] {
        put(0.0, 2.0 * a, 1.0);
        put(2.0 * a, 0.0, 0.95);
        put(3.0 * a, 0.0, 0.6);
        // the ray up is long, the one down is short, for the stem begins there
        let tall = [0.95, 0.85, 0.7, 0.55, 0.4];
        for (i, r) in tall.iter().enumerate().take(if a < 0.0 { 5 } else { 1 }) {
            put(0.0, a * (3 + i) as f64, *r);
        }
        for b in [-1.0, 1.0] {
            put(2.0 * a, b, 0.95);
            put(3.0 * a, b, 0.6);
            put(3.0 * a, 2.0 * b, 0.6);
            put(4.0 * a, 2.0 * b, 0.85);
            put(5.0 * a, 2.0 * b, 0.4);
            put(5.0 * a, 3.0 * b, 0.45);
            put(6.0 * a, 3.0 * b, 0.6);
        }
    }
    for (k, &v) in grid.iter().enumerate().filter(|(_, v)| **v > 0) {
        let (x, y) = (k % WIDE, k / WIDE);
        let ink = (y as f64 / 27.0).clamp(0.0, 1.0) * 4.999 + bay(x, y) * 0.7;
        let at = [
            (x as f64 + 0.5 - WIDE as f64 / 2.0) * G,
            (y as f64 - 26.5) * G,
            v as f64 / 9.0 * G * 0.49,
        ];
        dots.push((at, 1 + (ink + 0.5).floor() as usize, x as f64 / WIDE as f64));
    }
    dots.sort_by_key(|d| d.1); // one ink after the other
    dots
}

impl Theme for Port {
    fn id(&self) -> &'static str {
        "nebula"
    }

    fn name(&self) -> &'static str {
        "Cosmic Cliffs"
    }

    fn credit(&self) -> &'static str {
        "NIRCam Image of the 'Cosmic Cliffs' in Carina, James Webb Space Telescope, release weic2205a, 12 July 2022, https://esawebb.org/images/weic2205a/. Credit: NASA, ESA, CSA, and STScI. Licence, https://esawebb.org/copyright/: Creative Commons Attribution 4.0 International, https://creativecommons.org/licenses/by/4.0/. Changes: the stars were lifted off and are drawn anew at their true places and in their true colours; the middle of the ridge was lowered, the frame cropped to 2:1, contrast and colour raised; set in motion. Lettering after Marcellus by Brian J. Bonislawsky, Astigmatic (OFL)."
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
                page: hex(0x070a18),
                field: hex(0x10152b),
                text: hex(0xf0e8dc),
                dim: hex(0x8289a4),
                accent: hex(0xf39a3c),
                cursor: hex(0xf39a3c),
            }
        } else {
            Look {
                page: hex(0xf5eee3),
                field: hex(0xe9dfd0),
                text: hex(0x2a2037),
                dim: hex(0x6c6670),
                accent: hex(0xb8480f),
                cursor: hex(0xb8480f),
            }
        }
    }

    fn logo(&self, dark: bool, t: f64) -> Logo {
        static NAME: OnceLock<Vec<([f64; 3], usize, f64)>> = OnceLock::new();
        let inks = LOGO[!dark as usize].map(hex);
        let dots = NAME.get_or_init(letters).iter();
        // it comes out of the dark once, left to right, then stays
        Logo(
            dots.filter_map(|&([x, y, r], ink, w)| {
                let r = r * sm(w * 0.8, w * 0.8 + 0.22, t);
                (r > 0.05).then(|| LogoDot {
                    x: x as f32,
                    y: y as f32,
                    r: r as f32,
                    ink: inks[ink],
                    alpha: 1.0,
                })
            })
            .collect(),
        )
    }

    crate::kit::draw_quickly!();
}

impl Port {
    #[inline(always)]
    fn picture(&mut self, dark: bool, t: f64, plate: &mut Plate) {
        let u = clock(t);
        self.paint(u);
        self.warm(u);
        self.sky.shine(u);
        let v = !dark as usize;
        let (inks, enc, out) = (&mut self.inks[v], &self.enc, &self.out);
        plate.clear(inks.ground[0]);
        let last = RAD.len() as f64 - 1.0;
        for y in 0..CH {
            for x in 0..CW {
                let (cell, by) = (y * CW + x, bay(x, y));
                let z = self.scene.plate[cell] as usize;
                plate.ground[cell] = inks.ground[z];
                // only the pixels that lie on the ground of the cell count
                let k = y * 2 * W + x * 2;
                let (mut c, mut n) = ([0f64; 4], 0.0);
                for (i, k) in [k, k + 1, k + W, k + W + 1].into_iter().enumerate() {
                    if self.scene.edge[cell] >> i & 1 == 1 {
                        (0..4).for_each(|z| c[z] += out[k][z] as f64);
                        n += 1.0;
                    }
                }
                let mut c = c.map(|c| c * GAIN[v][z] / n);
                let mut l = show(enc, bright(c));
                let least = inks.level[0] * 1.1;
                if z == 0 && l < least && l > inks.level[0] * 0.5 {
                    // no dot of the sky darker than its ground
                    let m = (least / l).powf(2.2);
                    c = c.map(|v| v * m);
                    l = least;
                }
                let size = (l - LO) / (HI - LO) * last + by * DITH;
                let mut size = (size + 0.5).floor().clamp(0.0, last);
                let star = self.sky.light[cell] as f64;
                let ink = if star > 0.13 && star > l * 0.55 {
                    let v = star + by * 0.12;
                    let heart = if v > 0.74 {
                        0
                    } else if v > 0.40 {
                        1
                    } else {
                        2
                    };
                    let own = (star * (last + 0.4) + 0.5).floor().min(last);
                    size = own.max(if l > 0.3 { size } else { 0.0 });
                    hex(TINT[self.sky.tint[cell] as usize][heart])
                } else {
                    if l < inks.level[z] * 0.8 {
                        continue; // darker than the ground: leave the ground bare
                    }
                    let (full, back) = (self.cover[size as usize], inks.light[z]);
                    let under = |i: usize| show(enc, (c[i] - (1.0 - full) * back[i]) / full);
                    inks.pick([under(0), under(1), under(2)])
                };
                plate.mark(x, y, RAD[size as usize] as f32, ink, Shape::Soft);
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
            (true, 12.0),
            (false, 6.5),
            (false, 17.5),
        ]
        .map(|(dark, t)| print(&plate(&mut port, dark, t)));
        assert_eq!(
            seen,
            [
                0x79e0e63239a70888,
                0x39dbfeed63afa3cf,
                0x397efefe93af0576,
                0x9f9809e5d66da517,
                0x3d0e26297f415113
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
            for t in [0.0, 6.5, 12.0, 21.25] {
                let now = print(&plate(&mut port, dark, t));
                assert_eq!(now, print(&plate(&mut port, dark, t + LOOP)));
            }
            // it rests at the picture as it was taken on both sides of the seam, and arrives there without a jump
            let rest = plate(&mut port, dark, 0.0);
            assert_eq!(print(&rest), print(&plate(&mut port, dark, 23.99)));
            let near = plate(&mut port, dark, 23.75).cells();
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
        let (part, all) = (port.logo(true, 0.3).0, port.logo(true, 1.1).0);
        assert!(!part.is_empty() && part.len() < all.len());
        assert_eq!(all, port.logo(true, 30.0).0);
    }
}
