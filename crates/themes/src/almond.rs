//! Almond Blossom. The original is docs/design/themes/almond.html.
//!
//! The wind carries the wood and the blossom out of place and back again; petals let go and return. The numbers and
//! their order are the page's own, so that every dot comes out as it does there.

use crate::kit::{hex, unpack};
use crate::{H, Logo, LogoDot, Look, Plate, Shape, Theme, W};
use std::f64::consts::PI;

/// Raw deflate, one after the other: the cover of the wood and blossom; where that is not 0, how much is blossom, then
/// green, red less green and blue less green; the same three of the sky for the 200 by 100 cells shown; how far each place
/// swings; the lettering as sizes 0 to 4. All but the first and the last two are kept as differences from `guess`.
const ASSET: &[u8] = include_bytes!("../assets/almond.z");

/// Size of the painting, half a cell to a pixel, and how many cells it reaches past the left edge of the picture.
const TW: usize = 424;
const TH: usize = 212;
const ML: f64 = 6.0;
/// Size of the table of swings.
const SW: usize = 53;
const SH: usize = 27;
/// Cells of the lettering, and their side in page pixels.
const LW: usize = 150;
const LH: usize = 50;
const LP: f32 = 2.6;

const SKY: usize = 7;
const WOOD: usize = SKY + 6;
const BLOOM: usize = WOOD + 5;
const TONES: usize = BLOOM + 5;

/// Sky, wood (dark to light), blossom (shadow to light), then the heart, the bud and three pinks.
const LIGHT: [u32; TONES] = [
    0x4f8fb0, 0x5c9db6, 0x68a9bb, 0x82c0c1, 0x93cbc6, 0xa6d6cb, 0xb9e0d1, 0x16353d, 0x27524f,
    0x44715c, 0x668c66, 0x8ba873, 0xafbf87, 0xc5d3c1, 0xdce2cf, 0xefe9d8, 0xfaf2e4, 0xfffbef,
    0xd9bd5e, 0xb9584a, 0xdc9088, 0xf2b9b0, 0xfadcd4,
];
const DARK: [u32; TONES] = [
    0x14415f, 0x1a4f6c, 0x215e78, 0x2a6d83, 0x357d8d, 0x438e98, 0x559fa2, 0x31655f, 0x47796c,
    0x64957f, 0x86b096, 0xaac9ae, 0xcfe2cb, 0xa2b8c6, 0xcdd4da, 0xeee1df, 0xf9ede7, 0xfffaf3,
    0xe0c063, 0xcc6358, 0xe8a099, 0xf6c2bd, 0xfcdfdb,
];
/// The tones of the canvas itself: every colour is matched to these first, then printed in the tones above, wood onwards.
const KEY: [u32; TONES - SKY] = [
    0x16353d, 0x27524f, 0x44715c, 0x668c66, 0x8ba873, 0xafbf87, 0xc3cf9f, 0xd9dcb2, 0xebe7c9,
    0xf8f1dc, 0xfffaee, 0xd9bd5e, 0xb9584a, 0xdc9c88, 0xf0c6b4, 0xf8ded0,
];
/// How much a dark page lights the wood from above.
const RIM: f64 = 0.30;

const BAYER: [u8; 64] = [
    0, 32, 8, 40, 2, 34, 10, 42, 48, 16, 56, 24, 50, 18, 58, 26, 12, 44, 4, 36, 14, 46, 6, 38, 60,
    28, 52, 20, 62, 30, 54, 22, 3, 35, 11, 43, 1, 33, 9, 41, 51, 19, 59, 27, 49, 17, 57, 25, 15,
    47, 7, 39, 13, 45, 5, 37, 63, 31, 55, 23, 61, 29, 53, 21,
];
/// Dot sizes.
const RS: [f32; 6] = [0.0, 0.17, 0.25, 0.33, 0.41, 0.49];

/// Petals: home in the painting (x, y, half length, half width, angle), then release time, where it hangs when the wind
/// rests, turns, flutter and size.
const PETALS: [[f64; 11]; 26] = [
    [
        23.41, 18.81, 2.93, 2.32, 70.0, 0.33, 36.0, 46.0, 0.79, 0.9, 0.95,
    ],
    [
        16.34, 17.48, 3.17, 2.2, 30.0, 0.44, 29.0, 26.0, 0.94, 0.7, 0.35,
    ],
    [
        25.37, 12.39, 2.44, 2.2, -50.0, 0.31, 50.0, 32.0, 0.55, 0.9, 0.65,
    ],
    [
        15.12, 38.05, 2.44, 2.2, 80.0, 0.08, 51.0, 71.0, 0.67, 1.4, 0.1,
    ],
    [
        20.49, 37.39, 2.68, 1.95, 15.0, 0.15, 52.0, 53.0, -0.63, 1.0, 0.8,
    ],
    [
        161.71, 44.91, 2.68, 2.44, -50.0, 0.48, 156.0, 40.0, -0.93, 0.7, 0.5,
    ],
    [
        146.1, 62.17, 4.15, 2.68, 90.0, 0.37, 171.0, 73.0, -0.56, 0.8, 0.95,
    ],
    [
        157.8, 73.45, 3.66, 2.2, 42.0, 0.28, 190.0, 76.0, 0.74, 1.0, 0.35,
    ],
    [
        103.41, 66.37, 2.68, 1.83, 65.0, 0.3, 134.0, 76.0, -0.82, 0.9, 0.65,
    ],
    [
        103.17, 55.97, 2.44, 2.2, 90.0, 0.42, 99.0, 71.0, 0.45, 0.7, 0.1,
    ],
    [
        45.12, 59.07, 3.66, 3.05, 40.0, 0.41, 35.0, 77.0, 0.53, 0.7, 0.8,
    ],
    [
        109.76, 73.67, 2.44, 1.71, 90.0, 0.06, 158.0, 86.0, -0.74, 1.5, 0.5,
    ],
    [
        62.5, 15.5, 1.7, 1.2, -59.0, 0.09, 107.0, 13.0, 0.88, 1.3, 0.95,
    ],
    [
        173.5, 43.5, 1.7, 1.2, -60.0, 0.39, 193.0, 57.0, -0.46, 0.7, 0.35,
    ],
    [
        145.5, 76.5, 1.7, 1.2, 47.0, 0.22, 176.0, 89.0, -0.73, 1.0, 0.65,
    ],
    [
        49.5, 21.5, 1.7, 1.2, -1.0, 0.19, 82.0, 30.0, -0.55, 1.0, 0.1,
    ],
    [33.5, 18.5, 1.7, 1.2, 14.0, 0.04, 71.0, 55.0, 0.46, 1.5, 0.8],
    [75.5, 66.5, 1.7, 1.2, 16.0, 0.46, 78.0, 79.0, 0.53, 0.7, 0.5],
    [
        42.5, 85.5, 1.7, 1.2, 33.0, 0.02, 99.0, 89.0, -0.89, 1.7, 0.95,
    ],
    [28.5, 88.5, 1.7, 1.2, -76.0, 0.2, 62.0, 86.0, 0.6, 1.0, 0.35],
    [
        145.5, 53.5, 1.7, 1.2, -3.0, 0.35, 174.0, 54.0, -0.93, 0.8, 0.65,
    ],
    [
        98.5, 48.5, 1.7, 1.2, -57.0, 0.13, 133.0, 57.0, -0.89, 1.0, 0.1,
    ],
    [
        98.5, 19.5, 1.7, 1.2, -16.0, 0.17, 129.0, 34.0, -0.82, 1.0, 0.8,
    ],
    [
        89.5, 51.5, 1.7, 1.2, 68.0, 0.24, 118.0, 68.0, 0.45, 1.0, 0.5,
    ],
    [
        64.5, 32.5, 1.7, 1.2, 7.0, 0.11, 107.0, 40.0, 0.89, 1.3, 0.95,
    ],
    [
        124.5, 49.5, 1.7, 1.2, -69.0, 0.26, 156.0, 59.0, 0.95, 1.0, 0.35,
    ],
];

/// What does not change about a petal.
struct Petal {
    /// Cosine and sine of its angle.
    c: f64,
    s: f64,
    amp: f64,
}

/// A petal that has let go, at one moment.
struct Flying {
    i: usize,
    x: f64,
    y: f64,
    turn: f64,
    fold: f64,
    u: f64,
    /// 0 on the branch, 1 in the air.
    loose: f64,
    a: f64,
    b: f64,
}

/// A cell that the wood or the blossom can reach.
struct Reach {
    cell: usize,
    amp: f64,
    /// Sine and cosine of its place, for the slow wave and the quick one.
    slow: (f64, f64),
    quick: (f64, f64),
}

type Texel = [f32; 4];

pub struct Port {
    /// Premultiplied colour and cover.
    painting: Vec<Texel>,
    bloom: Vec<f32>,
    /// Tone and blueness of each cell.
    sky: Vec<[f64; 2]>,
    reach: Vec<Reach>,
    petals: Vec<Petal>,
    /// For every cell and a border of one, the petals whose home may cover it.
    homes: Vec<u32>,
    key: Vec<[f64; 3]>,
    logo: Vec<u8>,
    // reused from frame to frame
    wood: Vec<Texel>,
    share: Vec<f32>,
    air: Vec<Texel>,
    near: Vec<u8>,
    under: Vec<Vec<u16>>,
    over: Vec<Vec<(u16, f32)>>,
    top: Vec<(u16, f32, u8)>,
}

fn sm(a: f64, b: f64, v: f64) -> f64 {
    let k = ((v - a) / (b - a)).clamp(0.0, 1.0);
    k * k * (3.0 - 2.0 * k)
}

fn mix(a: f64, b: f64, k: f64) -> f64 {
    a + (b - a) * k
}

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
    let (a, b, c, d) = (
        hash(i, j),
        hash(i + 1, j),
        hash(i, j + 1),
        hash(i + 1, j + 1),
    );
    a + (b - a) * u + (c - a) * v + (a - b - c + d) * u * v
}

/// One clock for everything: the wind blows for eleven seconds, holds its breath, and blows back along the same path.
fn clock(t: f64) -> f64 {
    let ramp = |x: f64| {
        let (x, e) = (x.clamp(0.0, 1.0), 0.22);
        let k = 1.0 / (1.0 - e);
        if x < e {
            k * x * x / (2.0 * e)
        } else if x > 1.0 - e {
            1.0 - k * (1.0 - x) * (1.0 - x) / (2.0 * e)
        } else {
            k * (x - e / 2.0)
        }
    };
    let t = (((t + 4.6) % 24.0) + 24.0) % 24.0;
    if t < 11.0 {
        ramp(t / 11.0)
    } else if t < 12.5 {
        1.0
    } else if t < 23.5 {
        1.0 - ramp((t - 12.5) / 11.0)
    } else {
        0.0
    }
}

/// How far the wood has been carried from its place, in cells. Zero at 0, so that the painting is itself again when time
/// comes home.
fn wind(x: f64, y: f64, a: f64, t: f64) -> (f64, f64) {
    let p = x * 0.021 + y * 0.013;
    let s = (t * 15.5 - p).sin() + p.sin();
    let s2 = (t * 23.0 + x * 0.05 - y * 0.03).sin() - (x * 0.05 - y * 0.03).sin();
    let g = sm(0.0, 0.12, t);
    (
        a * (1.9 * s * g + 0.9 * t) + 0.16 * s2 * g,
        a * (1.3 * ((t * 15.5 - p - 0.9).sin() + (p + 0.9).sin()) * g) + 0.14 * s2 * g * a,
    )
}

/// Foretells a value from those to the left, above, and above to the left.
fn guess(a: u8, b: u8, c: u8) -> u8 {
    if c >= a.max(b) {
        a.min(b)
    } else if c <= a.min(b) {
        a.max(b)
    } else {
        a.wrapping_add(b).wrapping_sub(c)
    }
}

/// Undoes the differences for the pixels that are `on`; the others are 0.
fn undo(
    data: &mut impl Iterator<Item = u8>,
    w: usize,
    on: impl ExactSizeIterator<Item = bool>,
) -> Vec<u8> {
    let mut out = vec![0u8; on.len()];
    for (i, on) in on.enumerate() {
        if on {
            let (left, up) = (i % w > 0, i >= w);
            let a = if left { out[i - 1] } else { 0 };
            let b = if up { out[i - w] } else { 0 };
            let c = if left && up { out[i - w - 1] } else { 0 };
            out[i] = data.next().unwrap_or(0).wrapping_add(guess(a, b, c));
        }
    }
    out
}

impl Port {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        let mut data = unpack(ASSET).into_iter();
        let cover: Vec<u8> = data.by_ref().take(TW * TH).collect();
        let mut plane = || undo(&mut data, TW, cover.iter().map(|&a| a > 0));
        let (share, g, rg, bg) = (plane(), plane(), plane(), plane());
        let mut plane = || undo(&mut data, W, (0..W * H).map(|_| true));
        let (sg, srg, sbg) = (plane(), plane(), plane());
        let sway: Vec<f64> = data
            .by_ref()
            .take(SW * SH)
            .map(|v| v as f64 / 35.0)
            .collect();
        let logo: Vec<u8> = data.collect();
        let part = |v: u8| v as f64 / 255.0;

        let bloom = (0..TW * TH)
            .map(|i| (share[i] as f64 / 255.0 * cover[i] as f64 / 255.0) as f32)
            .collect();
        let painting: Vec<Texel> = (0..TW * TH)
            .map(|i| {
                let a = part(cover[i]);
                let c = [rg[i].wrapping_add(g[i]), g[i], bg[i].wrapping_add(g[i])].map(part);
                let l = 0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2];
                let k = if l > 0.02 {
                    mix(l, sm(0.04, 0.94, l), 0.35) / l
                } else {
                    1.0
                };
                let [r, g, b] = c.map(|c| ((mix(l, c, 1.1) * k).clamp(0.0, 1.0) * a) as f32);
                [r, g, b, a as f32]
            })
            .collect();
        let sky = (0..W * H)
            .map(|i| {
                let g = part(sg[i]);
                let r = part(srg[i].wrapping_add(sg[i]));
                let b = part(sbg[i].wrapping_add(sg[i]));
                [0.3 * r + 0.59 * g + 0.11 * b, b - g].map(|v| v as f32 as f64)
            })
            .collect();

        let mut near = vec![false; W * H];
        for i in (0..TW * TH).filter(|&i| cover[i] > 0) {
            let (x, y) = ((i % TW / 2) as i32 - ML as i32, (i / TW / 2) as i32);
            for b in (y - 4).max(0)..=(y + 4).min(H as i32 - 1) {
                for a in (x - 4).max(0)..=(x + 5).min(W as i32 - 1) {
                    near[b as usize * W + a as usize] = true;
                }
            }
        }
        let amp = |cell: usize| {
            let (x, y) = ((cell % W) as f64, (cell / W) as f64);
            let x = ((x + ML + 0.5) / 4.0 - 0.5).min(SW as f64 - 1.001);
            let y = ((y + 0.5) / 4.0 - 0.5).max(0.0).min(SH as f64 - 1.001);
            let (i, j) = (x as usize, y as usize);
            let (u, v, p) = (x - i as f64, y - j as f64, j * SW + i);
            let row = |p: usize| sway[p] * (1.0 - u) + sway[p + 1] * u;
            (row(p) * (1.0 - v) + row(p + SW) * v) as f32 as f64
        };
        let reach = (0..W * H)
            .filter(|&cell| near[cell])
            .map(|cell| {
                let (x, y) = ((cell % W) as f64, (cell / W) as f64);
                let turn = |v: f64| (v.sin() as f32 as f64, v.cos() as f32 as f64);
                Reach {
                    cell,
                    amp: amp(cell),
                    slow: turn(x * 0.021 + y * 0.013),
                    quick: turn(x * 0.05 - y * 0.03),
                }
            })
            .collect();

        let mut homes = vec![0u32; (W + 2) * (H + 2)];
        let petals = PETALS
            .iter()
            .enumerate()
            .map(|(n, p)| {
                let r = p[2].max(p[3]) + 1.0;
                for (i, home) in homes.iter_mut().enumerate() {
                    let (x, y) = ((i % (W + 2)) as f64 - 1.0, (i / (W + 2)) as f64 - 1.0);
                    if (x + 0.5 - p[0]).hypot(y + 0.5 - p[1]) < r + 0.8 {
                        *home |= 1 << n;
                    }
                }
                let angle = p[4] * PI / 180.0;
                Petal {
                    c: angle.cos(),
                    s: angle.sin(),
                    amp: amp(p[1] as usize * W + p[0] as usize),
                }
            })
            .collect();

        Port {
            painting,
            bloom,
            sky,
            reach,
            petals,
            homes,
            key: KEY.map(|k| hex(k).map(part)).to_vec(),
            logo,
            wood: vec![[0.0; 4]; W * H],
            share: vec![0.0; W * H],
            air: vec![[0.0; 4]; W * H],
            near: vec![0; 3 << 15],
            under: vec![vec![]; TONES],
            over: vec![vec![]; TONES],
            top: vec![],
        }
    }

    fn petal(&self, i: usize, t: f64) -> Flying {
        let [hx, hy, ra, rb, _, from, dx, dy, turns, fl, size] = PETALS[i];
        let u = ((t - from) / (1.0 - from)).clamp(0.0, 1.0);
        let (wx, wy) = wind(hx, hy, self.petals[i].amp, t);
        let e = mix(u * u, u, 0.35 * sm(0.0, 0.4, u));
        let loose = sm(0.0, 0.12, u);
        let k = (u * PI * 2.0 * fl).sin() * loose;
        let held = 1.0 - sm(0.0, 0.5, u);
        let l = mix(1.8, 2.6, size);
        Flying {
            i,
            x: hx + wx * held + (dx - hx) * e + k * 2.6,
            y: hy
                + wy * held
                + (dy - hy) * (0.55 * e + 0.45 * u.powf(1.6))
                + ((u * PI * 4.0 * fl).cos() - 1.0) * 1.5 * loose,
            turn: turns * u.powf(1.1) * PI * 2.0,
            fold: mix(1.0, 0.80 + 0.20 * (u * PI * 2.0 * fl * 1.5).cos(), loose),
            u,
            loose,
            a: mix(ra, l, loose),
            b: mix(rb, l * 0.66, loose),
        }
    }

    /// Adds `w` times the painting at this place, given in cells: colour, cover and share of blossom.
    fn look_up(&self, x: f64, y: f64, w: f64, o: &mut [f64; 5]) {
        let x = ((x + ML) * 2.0 - 0.5).max(0.0).min(TW as f64 - 1.01);
        let y = (y * 2.0 - 0.5).max(0.0).min(TH as f64 - 1.01);
        let (i, j) = (x as usize, y as usize);
        let (u, v, p) = (x - i as f64, y - j as f64, j * TW + i);
        let (Some([a, b]), Some([c, d])) = (
            self.painting[p..].first_chunk::<2>(),
            self.painting[p + TW..].first_chunk::<2>(),
        ) else {
            return;
        };
        if a[3] + b[3] + c[3] + d[3] == 0.0 {
            return;
        }
        let (ka, kb, kc, kd) = (
            (1.0 - u) * (1.0 - v) * w,
            u * (1.0 - v) * w,
            (1.0 - u) * v * w,
            u * v * w,
        );
        for k in 0..4 {
            o[k] += a[k] as f64 * ka + b[k] as f64 * kb + c[k] as f64 * kc + d[k] as f64 * kd;
        }
        let f = |p: usize| self.bloom[p] as f64;
        o[4] += f(p) * ka + f(p + 1) * kb + f(p + TW) * kc + f(p + TW + 1) * kd;
    }

    /// Fills `wood`, `share` and `air` for the moment `t` of the clock.
    fn render(&mut self, t: f64) {
        let (s1, c1) = (t * 15.5).sin_cos();
        let (s3, c3) = (t * 23.0).sin_cos();
        let (s9, c9) = 0.9f64.sin_cos();
        let gust = sm(0.0, 0.12, t);
        let flying: Vec<Flying> = (0..PETALS.len())
            .map(|i| self.petal(i, t))
            .filter(|s| s.u > 0.0)
            .collect();
        let aloft = flying.iter().fold(0u32, |m, s| m | 1 << s.i);
        let mut loose = [0.0; PETALS.len()];
        for s in &flying {
            loose[s.i] = s.loose;
        }

        let mut wood = std::mem::take(&mut self.wood);
        for r in &self.reach {
            let (x, y, a) = ((r.cell % W) as f64, (r.cell / W) as f64, r.amp);
            let ((sp, cp), (sq, cq)) = (r.slow, r.quick);
            let e1 = s1 * cp - c1 * sp;
            let e2 = c1 * cp + s1 * sp;
            let s2 = s3 * cq + c3 * sq - sq;
            let wx = a * (1.9 * (e1 + sp) * gust + 0.9 * t) + 0.16 * s2 * gust;
            let wy = (a * 1.3 * (e1 * c9 - e2 * s9 + sp * c9 + cp * s9) + 0.14 * s2 * a) * gust;
            let (mut o, mut gone) = ([0.0; 5], 0.0);
            for n in 0..4 {
                let x = x + 0.25 + 0.5 * (n & 1) as f64 - wx;
                let y = y + 0.25 + 0.5 * (n >> 1) as f64 - wy;
                let at = |v: f64, end: usize| (v.floor().clamp(-1.0, end as f64) + 1.0) as usize;
                let mut homes = self.homes[at(y, H) * (W + 2) + at(x, W)] & aloft;
                let mut shade = 0.0f64;
                while homes != 0 {
                    let i = homes.trailing_zeros() as usize;
                    homes &= homes - 1;
                    let (p, q) = (&PETALS[i], &self.petals[i]);
                    let (a, b) = (x - p[0], y - p[1]);
                    let u = (a * q.c + b * q.s) / p[2];
                    let v = (b * q.c - a * q.s) / p[3];
                    if a * a + b * b <= p[2] * p[2] * 1.6 && u * u + v * v < 1.0 {
                        shade = shade.max(loose[i]);
                    }
                }
                gone += shade * 0.25;
                self.look_up(x, y, 0.25, &mut o);
            }
            // where a petal has flown there is the shade of the cup it left
            if gone > 0.0 {
                let (k, a) = (gone * 0.72, o[3]);
                for (o, c) in o.iter_mut().zip([0.80, 0.83, 0.67]) {
                    *o = mix(*o, c * a, k);
                }
            }
            wood[r.cell] = [o[0], o[1], o[2], o[3]].map(|v| v as f32);
            self.share[r.cell] = o[4] as f32;
        }
        self.wood = wood;

        let mut air = std::mem::take(&mut self.air);
        air.fill([0.0; 4]);
        for s in &flying {
            self.fly(s, &mut air);
        }
        self.air = air;
    }

    /// Lays one petal into `air`, sixteen samples to a cell.
    fn fly(&self, s: &Flying, air: &mut [Texel]) {
        const Z: f64 = 1.0 / 16.0;
        let (p, home) = (&PETALS[s.i], &self.petals[s.i]);
        let r = s.a.max(s.b) * 1.1 + 1.0;
        let (sa, ca) = (p[4] * PI / 180.0 + s.turn).sin_cos();
        let k = sm(0.1, 0.8, s.loose);
        let blush = sm(0.04, 0.24, s.u);
        let light = 1.0 - 0.10 * (1.0 - p[10]) - 0.12 * (1.0 - s.fold);
        let from = |v: f64| (v - r).floor().max(0.0) as usize;
        let to = |v: f64, end: usize| (v + r).ceil().clamp(0.0, end as f64) as usize;
        for y in from(s.y)..to(s.y, H) {
            for x in from(s.x)..to(s.x, W) {
                for n in 0..16 {
                    let a = x as f64 + ((n % 4) as f64 + 0.5) / 4.0 - s.x;
                    let b = y as f64 + ((n / 4) as f64 + 0.5) / 4.0 - s.y;
                    let u = (a * ca + b * sa) / s.a;
                    let v = (b * ca - a * sa) / s.b / s.fold;
                    if u * u + v * v > 1.0 {
                        continue;
                    }
                    // in the air a petal is one small leaf of light, broad at the lip, pointed and rose at the foot
                    if k > 0.0
                        && v.abs() > mix(1.0, (1.0 - u * u).powf(0.7) * (1.02 + 0.30 * u), k) + 1e-6
                    {
                        continue;
                    }
                    let mut c = [1.0, 0.98, 0.93];
                    if k < 1.0 {
                        let mut o = [0.0; 5];
                        self.look_up(
                            p[0] + (u * home.c * p[2] - v * home.s * p[3]),
                            p[1] + (u * home.s * p[2] + v * home.c * p[3]),
                            1.0,
                            &mut o,
                        );
                        if o[3] < 0.3 {
                            continue;
                        }
                        c = [o[0] / o[3], o[1] / o[3], o[2] / o[3]];
                    }
                    let foot = sm(-0.05, -0.5, u) * blush;
                    let leaf = [(1.0, 0.90), (0.98, 0.70), (0.93, 0.62)];
                    let d = &mut air[y * W + x];
                    for i in 0..3 {
                        let own = mix(leaf[i].0, leaf[i].1, foot) * light;
                        d[i] = (d[i] as f64 + mix(c[i], own, k) * Z) as f32;
                    }
                    d[3] = (d[3] as f64 + Z) as f32;
                }
            }
        }
    }

    /// The nearest tone of the canvas, as a tone of the theme. The first colour to fall into a slot answers for it, as in
    /// the page, so the order of asking matters.
    fn pick(&mut self, [r, g, b]: [f64; 3], what: Kind) -> usize {
        let slot = |v: f64| round(v.clamp(0.0, 1.0) * 31.0) as usize;
        let seat = (what as usize) << 15 | slot(r) << 10 | slot(g) << 5 | slot(b);
        if self.near[seat] > 0 {
            return self.near[seat] as usize;
        }
        let (mut best, mut tone) = (1e9, SKY);
        for (i, k) in self.key.iter().enumerate() {
            // a blossom may take the whites, the pinks and the drawn lines, a branch the greens and the red of the buds
            if match what {
                Kind::Branch => i > 5 && i != 12 && i != 13,
                Kind::Blossom => i > 1 && i < 6,
                Kind::Petal => i < 6 || i == 11 || i == 12,
            } {
                continue;
            }
            let (r, g, b) = (k[0] - r, k[1] - g, k[2] - b);
            let dear = [0.0, 0.012, 0.03][(i >= 11) as usize + (i == 12) as usize];
            let d =
                r * r + 1.5 * g * g + b * b + 1.6 * ((r - g) * (r - g) + (g - b) * (g - b)) + dear;
            if d < best {
                (best, tone) = (d, i + SKY);
            }
        }
        self.near[seat] = tone as u8;
        tone
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Branch,
    Blossom,
    Petal,
}

impl Theme for Port {
    fn id(&self) -> &'static str {
        "almond"
    }

    fn name(&self) -> &'static str {
        "Almond Blossom"
    }

    fn credit(&self) -> &'static str {
        "Vincent van Gogh, Almond Blossom, 1890. Public domain, from Wikimedia Commons. Lettering after Petit Formal Script (OFL)."
    }

    fn length(&self) -> f64 {
        24.0
    }

    fn prefers_dark(&self) -> bool {
        false
    }

    fn look(&self, dark: bool) -> Look {
        if dark {
            Look {
                page: hex(0x08141c),
                field: hex(0x0f212b),
                text: hex(0xe8ecd9),
                dim: hex(0x7f98a0),
                accent: hex(0x8fd0cc),
                cursor: hex(0x8fd0cc),
            }
        } else {
            Look {
                page: hex(0xf3f2e6),
                field: hex(0xe6e8da),
                text: hex(0x173f49),
                dim: hex(0x536662),
                accent: hex(0x17626d),
                cursor: hex(0x17626d),
            }
        }
    }

    /// The name writes itself once, from left to right, and then stands still.
    fn logo(&self, dark: bool, t: f64) -> Logo {
        let e = if t < 0.0 { 1.0 } else { (t / 0.95).min(1.0) };
        let ink = hex(if dark { 0xd3e6de } else { 0x1c5761 });
        let mut dots = vec![];
        for y in 0..LH {
            for x in 0..LW {
                let size = self.logo[y * LW + x];
                let v = (e * 1.25 - x as f64 / LW as f64) * 6.0;
                if size > 0 && v > 0.0 {
                    dots.push(LogoDot {
                        x: (x as f32 + 0.5 - 75.0) * LP,
                        y: (y as f32 + 0.5 - 36.0) * LP,
                        r: [0.25, 0.34, 0.43, 0.51][size as usize - 1] * LP,
                        ink,
                        alpha: if v < 1.0 { 0.35 } else { 1.0 },
                    });
                }
            }
        }
        Logo(dots)
    }

    crate::kit::draw_quickly!();
}

impl Port {
    #[inline(always)]
    fn picture(&mut self, dark: bool, t: f64, plate: &mut Plate) {
        plate.clear(hex(if dark { 0x0b2738 } else { 0x72b4ba }));
        let t = clock(t);
        self.render(t);
        self.near.fill(0);
        self.under.iter_mut().for_each(Vec::clear);
        self.over.iter_mut().for_each(Vec::clear);
        self.top.clear();
        for cell in 0..W * H {
            let (x, y) = (cell % W, cell / W);
            let dither = (BAYER[(y & 7) * 8 + (x & 7)] as f64 + 0.5) / 64.0 - 0.5;
            let [r, g, b, a] = self.wood[cell].map(f64::from);
            let blossom = self.share[cell] as f64 > 0.5 * a;
            if a > 0.42 {
                let mut c = [r / a, g / a, b / a];
                if !blossom && dark {
                    let up = if y > 0 {
                        self.wood[cell - W][3] as f64
                    } else {
                        1.0
                    };
                    let m = 1.0 + RIM * ((1.0 - up * 1.6).clamp(0.0, 1.0) - 0.15);
                    c = c.map(|c| c * m);
                }
                let n = self.pick(c, if blossom { Kind::Blossom } else { Kind::Branch });
                let l = 0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2];
                // below every dot a larger one in the next darker tone
                let first = [SKY, WOOD, BLOOM, BLOOM + 1].contains(&n);
                self.under[if first { n } else { n - 1 }].push(cell as u16);
                let r = RS[round(2.4 + l * 2.6 + dither * 0.9).clamp(2.0, 5.0) as usize];
                self.over[n].push((cell as u16, r));
            } else {
                // sky: the painter's own patches of turquoise and blue; light moves over them with the wind
                let [s, h] = self.sky[cell];
                let (fx, fy) = (x as f64, y as f64);
                let light = noise(fx * 0.035 - t * 3.2, fy * 0.075 + fx * 0.012) - 0.5;
                let v = (s - 0.50) / 0.20 + light * 0.36 - 0.45 * (a * 1.6).clamp(0.0, 1.0);
                let c = round(v * 5.2 + 0.6 - 14.0 * (h - 0.045).max(0.0) + dither * 0.9)
                    .clamp(0.0, SKY as f64 - 1.0) as usize;
                let size = round(1.1 + v * 3.1 + dither).clamp(dark as u8 as f64, 5.0) as usize;
                if size > 0 {
                    self.over[c].push((cell as u16, RS[size]));
                }
            }
            // a petal in the air is printed over all the rest, each dot as large as the petal's share of the cell, so that
            // it glides and does not hop
            let [r, g, b, a] = self.air[cell].map(f64::from);
            if a > 0.10 {
                let n = self.pick([r / a, g / a, b / a], Kind::Petal);
                if a > 0.6 {
                    let below = if n > WOOD && n < BLOOM { n - 1 } else { n };
                    self.top.push((cell as u16, 0.62, below as u8));
                }
                let size = 0.16 + 0.35 * (a * 1.15).min(1.0);
                self.top.push((cell as u16, size as f32, n as u8));
            }
        }

        let tones = if dark { DARK } else { LIGHT }.map(hex);
        let mut mark = |cell: u16, r: f32, n: usize| {
            plate.mark(
                cell as usize % W,
                cell as usize / W,
                r,
                tones[n],
                Shape::Soft,
            );
        };
        for (n, cells) in self.under.iter().enumerate() {
            let r = if n >= WOOD { 0.60 } else { 0.58 };
            cells.iter().for_each(|&cell| mark(cell, r, n));
        }
        for (n, dots) in self.over.iter().enumerate() {
            dots.iter().for_each(|&(cell, r)| mark(cell, r, n));
        }
        for &(cell, r, n) in &self.top {
            mark(cell, r, n as usize);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plate(theme: &mut Port, dark: bool, t: f64) -> Plate {
        let mut plate = Plate::default();
        theme.draw(dark, t, &mut plate);
        plate
    }

    #[test]
    fn plates_stay_as_approved() {
        let mut theme = Port::new();
        let mut print = |dark, t| {
            let p = plate(&mut theme, dark, t);
            let mut h = 0xcbf2_9ce4_8422_2325u64;
            let mut eat = |v: u32| h = (h ^ v as u64).wrapping_mul(0x100_0000_01b3);
            p.ground
                .iter()
                .for_each(|&[r, g, b]| eat(u32::from_be_bytes([0, r, g, b])));
            for m in &p.marks {
                let [r, g, b] = m.ink;
                eat(m.cell as u32);
                eat(u32::from_be_bytes([m.shape as u8, r, g, b]));
                eat((m.r * 1000.0).round() as u32);
            }
            h
        };
        let seen =
            [(false, 0.3), (true, 6.5), (false, 13.0), (true, 21.0)].map(|(d, t)| print(d, t));
        assert_eq!(
            seen,
            [
                0x0d39_9ed0_f0ce_9c30,
                0x987e_2b1c_2402_0734,
                0x9157_295a_29ee_80e2,
                0xa98e_90c9_22ea_d33c
            ],
            "{seen:#x?}"
        );
    }

    #[test]
    fn the_loop_closes() {
        let mut theme = Port::new();
        let mut fresh = Port::new();
        for (dark, t) in [(false, 0.0), (true, 4.75), (false, 8.5), (true, 19.25)] {
            let first = plate(&mut fresh, dark, t);
            assert!(first.marks.len() > W * H);
            assert_eq!(theme.length(), 24.0);
            assert_eq!(first.marks, plate(&mut theme, dark, t + 24.0).marks);
        }
        // the last moment runs into the first
        let (a, b) = (
            plate(&mut theme, false, 24.0 - 1e-9),
            plate(&mut theme, false, 0.0),
        );
        assert_eq!(a.marks, b.marks);
    }
}
