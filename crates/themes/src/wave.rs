//! The Wave. The original is docs/design/themes/wave.html: everything here follows its script, function by function and
//! in the same order, so that the two can be read side by side.

use crate::kit::{cut, hex, unpack};
use crate::{H, Logo, LogoDot, Look, Plate, Rgb, Shape, Theme, W};
use std::f64::consts::PI;

const SS: usize = 3;
/// Fine points across, down and in all.
const N: usize = W * SS;
const M: usize = H * SS;
const NN: usize = N * M;
/// Threads and steps of the mesh.
const NK: usize = 40;
const NS: usize = 132;

type Curve = [[f64; 2]; 12];
/// The wave is a fan of five drawn curves, all born in the tip of the lip and ending on the edge of the picture:
/// the first is the hollow face, the last the back. Three drawings of the fan: a young wave that already bows, pitching,
/// about to break. Everything between is interpolated.
#[rustfmt::skip]
const KEY: [[Curve; 5]; 3] = [
    [
        [[107.,52.],[108.3,54.],[109.5,57.],[110.,61.],[108.5,66.],[103.,71.],[94.,75.5],[76.,79.],[50.,81.5],[18.,82.],[-5.,81.5],[-30.,80.5]],
        [[107.,52.],[108.8,52.6],[112.,55.],[114.5,59.5],[114.5,66.],[111.5,73.],[104.,81.],[92.,89.],[76.,97.],[54.,106.],[30.,115.],[2.,128.]],
        [[107.,52.],[109.,50.6],[113.5,51.],[118.,54.5],[120.5,60.5],[121.5,68.],[120.5,77.],[117.5,87.],[112.5,97.],[107.,108.],[102.,119.],[97.,130.]],
        [[107.,52.],[107.8,48.8],[112.,46.6],[118.5,47.],[125.5,51.],[132.5,57.5],[140.,66.5],[149.,77.5],[159.,88.5],[170.,100.],[181.5,112.5],[195.,127.]],
        [[107.,52.],[106.6,47.6],[110.,43.6],[117.,42.],[126.5,43.5],[137.5,47.4],[149.5,52.2],[163.,57.2],[177.,61.2],[191.,64.3],[205.,66.4],[222.,67.8]],
    ],
    [
        [[86.,33.],[90.,31.],[97.,32.],[106.,36.],[113.,44.],[116.,54.],[113.,65.],[103.,75.],[82.,81.],[52.,84.],[18.,83.],[-20.,81.]],
        [[86.,33.],[90.,30.],[97.,29.],[107.,31.],[117.,38.],[123.,49.],[124.,62.],[119.,75.],[106.,87.],[84.,99.],[54.,112.],[5.,135.]],
        [[86.,33.],[90.,29.],[97.,27.],[107.,27.],[119.,31.],[129.,41.],[134.,55.],[135.,70.],[131.,85.],[124.,100.],[117.,114.],[110.,128.]],
        [[86.,33.],[89.,28.],[97.,24.],[107.,23.],[121.,24.],[135.,33.],[146.,46.],[155.,61.],[164.,77.],[174.,93.],[184.,110.],[197.,126.]],
        [[86.,33.],[88.,25.],[95.,19.5],[107.,17.],[121.,18.],[137.,25.],[152.,35.],[168.,46.],[183.,54.],[196.,59.],[208.,61.],[222.,62.]],
    ],
    [
        [[62.,47.],[70.,38.],[85.,28.5],[104.,26.5],[120.,35.],[127.,50.],[121.,66.],[103.,78.],[78.,84.],[50.,86.],[20.,84.],[-20.,82.]],
        [[62.,47.],[68.,36.],[83.,25.],[103.,21.5],[123.,27.],[134.,42.],[135.,60.],[124.,76.],[104.,88.],[82.,98.],[52.,110.],[5.,135.]],
        [[62.,47.],[66.,33.5],[80.,21.],[102.,16.5],[126.,20.],[141.,34.],[147.,52.],[143.,70.],[133.,86.],[122.,102.],[116.,115.],[110.,128.]],
        [[62.,47.],[63.5,31.5],[76.,17.5],[99.,11.5],[125.,12.],[145.,25.],[159.,42.],[168.,60.],[176.,78.],[184.,94.],[192.,110.],[200.,126.]],
        [[62.,47.],[61.,30.],[73.,15.],[96.,7.5],[122.,8.],[145.,17.],[163.,31.],[180.,46.],[194.,55.],[206.,60.],[214.,62.],[224.,62.]],
    ],
];

/// Where along the lip, how far it turns outwards, length, half width; from the tip back to the crest, so that each
/// lies over the next like tiles.
const CLAWS: [[f64; 4]; 5] = [
    [0.90, 0.95, 9.0, 1.7],
    [0.70, 1.2, 12.0, 2.2],
    [0.50, 1.3, 14.0, 2.5],
    [0.30, 1.3, 14.0, 2.5],
    [0.10, 1.2, 12.0, 2.2],
];

/// Six broad bands carved in the dark back: place k, half width in cells, from s, to s, blue rather than band colour.
const BANDS: [(f64, f64, f64, f64, bool); 6] = [
    (0.545, 1.9, 0.20, 0.86, true),
    (0.60, 1.9, 0.30, 0.97, false),
    (0.69, 1.7, 0.17, 0.74, false),
    (0.775, 2.1, 0.27, 1.0, false),
    (0.86, 1.8, 0.15, 0.80, false),
    (0.94, 1.5, 0.24, 0.98, false),
];

// what covers a fine point of foam
const LIGHT: u8 = 1;
const SHADE: u8 = 2;
/// Carved line around a claw.
const CARVED: u8 = 3;

// what a fine point shows
const NONE: u8 = 0;
const FOAM: u8 = 1;
const FOAM_PALE: u8 = 2;
/// The sun, streaks of foam, and the edge of the hollow.
const CREAM: u8 = 3;
const LIT: u8 = 4;
const LIT_CUT: u8 = 5;
const BLUE: u8 = 6;
const BLUE_CUT: u8 = 7;
const DEEP: u8 = 8;
const BAND: u8 = 9;
const BAND_BLUE: u8 = 10;
/// The outermost line of the back, at night.
const BACK: u8 = 11;
const FAR: u8 = 12;
const FAR_LINE: u8 = 13;
/// The sun on the far sea.
const GLITTER: u8 = 14;
const HORIZON: u8 = 15;

struct Kind {
    ink: Rgb,
    light: f64,
    /// Whether it lies on the dark plate, on the cream plate, and belongs to the foam: 0 or 1.
    dark: u8,
    cream: u8,
    foam: u8,
}

impl Kind {
    fn new(kind: u8, inks: &Inks) -> Self {
        let (ink, light) = match kind {
            NONE => ([0; 3], 0.0),
            FOAM | CREAM | GLITTER => (inks.cream, 1.0),
            FOAM_PALE => (inks.pale, 1.0),
            LIT => (inks.sky, 0.95),
            LIT_CUT => (inks.cream, 0.95),
            BLUE => (inks.blue, 0.85),
            BLUE_CUT => (inks.pale, 0.85),
            DEEP => (inks.deep, 0.42),
            BAND => (inks.band, 0.95),
            BAND_BLUE => (inks.blue, 0.95),
            BACK => (inks.blue, 1.0),
            FAR => (inks.far, 0.8),
            FAR_LINE => (inks.pale, 0.9),
            _ => (inks.plate, 0.2),
        };
        let cream = matches!(kind, FOAM | FOAM_PALE | CREAM);
        Kind {
            ink,
            light,
            dark: (kind != NONE && !cream) as u8,
            cream: cream as u8,
            foam: matches!(kind, FOAM | FOAM_PALE) as u8,
        }
    }
}

/// The fine points of a cell added up.
#[derive(Clone, Copy, Default)]
struct Sums {
    ink: [u16; 3],
    light: f32,
    dark: u8,
    cream: u8,
    rim: u8,
}

struct Inks {
    ground: Rgb,
    plate: Rgb,
    deep: Rgb,
    band: Rgb,
    blue: Rgb,
    sky: Rgb,
    pale: Rgb,
    cream: Rgb,
    haze: Rgb,
    top: Rgb,
    far: Rgb,
}

const LIGHT_INKS: Inks = Inks {
    ground: [0xef, 0xd3, 0xb8],
    plate: [0x0e, 0x24, 0x48],
    deep: [0x17, 0x38, 0x6a],
    band: [0x23, 0x5a, 0x92],
    blue: [0x2c, 0x6e, 0xa6],
    sky: [0x7f, 0xb3, 0xc2],
    pale: [0xc4, 0xd9, 0xcc],
    cream: [0xfb, 0xf4, 0xe2],
    haze: [0xe0, 0x96, 0x7a],
    top: [0x33, 0x64, 0x8f],
    far: [0x3b, 0x7b, 0xa6],
};

const DARK_INKS: Inks = Inks {
    ground: [0x15, 0x21, 0x3a],
    plate: [0x07, 0x0f, 0x20],
    deep: [0x12, 0x30, 0x5c],
    band: [0x1d, 0x4a, 0x7c],
    blue: [0x2a, 0x6a, 0xa3],
    sky: [0x7d, 0xb0, 0xc2],
    pale: [0xc4, 0xd9, 0xcc],
    cream: [0xf7, 0xec, 0xd2],
    haze: [0x5d, 0x75, 0x96],
    top: [0x0a, 0x13, 0x26],
    far: [0x1f, 0x4d, 0x7a],
};

fn sm(a: f64, b: f64, v: f64) -> f64 {
    let k = ((v - a) / (b - a)).clamp(0.0, 1.0);
    k * k * (3.0 - 2.0 * k)
}

fn mix(a: f64, b: f64, k: f64) -> f64 {
    a + (b - a) * k
}

fn hypot(x: f64, y: f64) -> f64 {
    (x * x + y * y).sqrt()
}

/// The same as `f64::floor`, which is a slow call on processors without a rounding instruction.
fn floor(v: f64) -> f64 {
    let i = cut(v) as f64;
    if i > v { i - 1.0 } else { i }
}

/// `f64::max` without its care for NaN, for the innermost loops.
fn larger(a: f64, b: f64) -> f64 {
    if a > b { a } else { b }
}

/// `Math.round`
fn round(v: f64) -> f64 {
    floor(v + 0.5)
}

/// A value for every fine point. The size is fixed so that the loops need not ask for it.
fn fine() -> Box<[f32; NN]> {
    match vec![0.0; NN].into_boxed_slice().try_into() {
        Ok(v) => v,
        Err(_) => unreachable!(),
    }
}

fn hash(x: i32, y: i32) -> f64 {
    let h = x
        .wrapping_mul(374761393)
        .wrapping_add(y.wrapping_mul(668265263)) as u32;
    let h = (h ^ (h >> 13)).wrapping_mul(1274126177);
    (h ^ (h >> 16)) as f64 / 4294967296.0
}

fn rnd(i: i32, j: i32) -> f64 {
    hash(i * 7 + 3, j * 13 + 5)
}

fn lag(a: f64, b: f64, c: f64, t: f64) -> f64 {
    let (p, q, r) = (0.0, 0.55, 1.0);
    a * (t - q) * (t - r) / ((p - q) * (p - r))
        + b * (t - p) * (t - r) / ((q - p) * (q - r))
        + c * (t - p) * (t - q) / ((r - p) * (r - q))
}

/// Catmull-Rom through `p`.
fn at(p: &[f64], u: f64) -> f64 {
    let n = p.len() as isize - 1;
    let i = (n - 1).min(u.floor() as isize);
    let t = u - i as f64;
    let g = |j: isize| {
        if j < 0 {
            2.0 * p[0] - p[1]
        } else if j > n {
            2.0 * p[n as usize] - p[n as usize - 1]
        } else {
            p[j as usize]
        }
    };
    let (a, b, c, d) = (g(i - 1), g(i), g(i + 1), g(i + 2));
    0.5 * (2.0 * b
        + (c - a) * t
        + (2.0 * a - 5.0 * b + 4.0 * c - d) * t * t
        + (3.0 * b - a - 3.0 * c + d) * t * t * t)
}

const LOOP: f64 = 22.0;
const TOP: f64 = 0.018;
const LOW: f64 = 0.012;

/// One clock for everything: the wave rises for 10 s, hangs at the full curl for 2.5 s, runs back for 8 s, and rests.
/// Speeds match at every join, so time turns over like a tide. The picture opens just before the full curl.
fn clock(t: f64) -> f64 {
    let her = |a: f64, va: f64, b: f64, vb: f64, d: f64, u: f64| {
        let (v, w) = (u * u, u * u * u);
        a * (2.0 * w - 3.0 * v + 1.0)
            + va * d * (w - 2.0 * v + u)
            + b * (3.0 * v - 2.0 * w)
            + vb * d * (w - v)
    };
    let t = ((t + 9.4) % LOOP + LOOP) % LOOP;
    let (vt, vl) = (4.0 * TOP / 2.5, 4.0 * LOW / 1.5);
    if t < 10.0 {
        return her(LOW, vl, 1.0 - TOP, vt, 10.0, t / 10.0);
    }
    if t < 12.5 {
        let u = (t - 10.0) / 1.25 - 1.0;
        return 1.0 - TOP * u * u;
    }
    if t < 20.5 {
        return her(1.0 - TOP, -vt, LOW, -vl, 8.0, (t - 12.5) / 8.0);
    }
    let u = (t - 20.5) / 0.75 - 1.0;
    LOW * u * u
}

/// The fine points from `c - r` to `c + r`, first and last, within `n`.
fn reach(c: f64, r: f64, n: usize) -> (usize, usize) {
    let a = ((c - r) * SS as f64).floor().max(0.0) as usize;
    let b = ((c + r) * SS as f64).ceil().min(n as f64 - 1.0);
    // an empty stretch when it ends before the picture begins
    if b < 0.0 { (1, 0) } else { (a, b as usize) }
}

/// The middle of a fine point, in cells.
fn mid(i: usize) -> f64 {
    (i as f64 + 0.5) / SS as f64
}

/// Curves looked up instead of worked out, at some 80 thousand points a picture. They are off by 2e-5 at most, so every
/// yes or no that is closer than that is asked again with the true values: the answer is always the exact one.
struct Curves {
    sine: [f32; STEPS + 2],
    taper: [f32; STEPS + 2],
    stroke: [f32; STEPS + 2],
    band: [f32; STEPS + 2],
}

const STEPS: usize = 2048;

fn stroke_swell(u: f64) -> f64 {
    (PI * u.powf(0.8)).sin().powf(0.7)
}

fn band_swell(u: f64) -> f64 {
    (PI * u.powf(0.7)).sin().powf(0.8)
}

impl Curves {
    fn new() -> Self {
        let table = |f: fn(f64) -> f64| {
            std::array::from_fn(|i| f((i as f64 / STEPS as f64).min(1.0)).max(-1.0) as f32)
        };
        Curves {
            sine: table(|v| (v * 2.0 * PI).sin()),
            taper: table(|v| v.powf(0.62)),
            stroke: table(stroke_swell),
            band: table(band_swell),
        }
    }

    /// `v` from 0 to 1.
    fn look(table: &[f32; STEPS + 2], v: f64) -> f64 {
        let v = v * STEPS as f64;
        let i = (v as usize).min(STEPS);
        let (a, b) = (table[i] as f64, table[i + 1] as f64);
        a + (b - a) * (v - i as f64)
    }

    fn sine(&self, v: f64) -> f64 {
        let v = v * (0.5 / PI);
        Self::look(&self.sine, v - floor(v))
    }
}

/// The curves are steep at both ends, too steep to look up.
fn steep(v: f64) -> bool {
    !(0.01..0.99).contains(&v)
}

/// Streaks of foam that run down the wave from the lip.
fn strand(k: f64, s: f64, g: f64, gap: f64, solid: f64, curves: &Curves) -> bool {
    // no streak is as long as this, and all are whole up to there
    if s >= 0.47 * g {
        return false;
    }
    if s <= 0.055 * g * solid {
        return true;
    }
    // whether the point is on a streak, and whether that is certain
    let ask = |sine: f64, exact: bool| {
        let n = 5.0;
        let c = k * n + 0.22 * sine;
        let j = floor(c);
        let part = c - j;
        let sure = part > 1e-4 && part < 0.9999 && (part - 0.5).abs() > 1e-4;
        if j < 0.0 || j >= n {
            return (s < 0.1 * g, sure);
        }
        let u = (part - 0.5).abs() * 2.0;
        let s0 = (0.055 + 0.05 * hash(j as i32 + (part > 0.5) as i32, 71)) * g * solid;
        let l = (0.21 + 0.26 * hash(j as i32, 99)) * g;
        let v = ((s - s0) / (l - s0)).clamp(0.0, 1.0);
        let whole = v == 0.0 || v == 1.0;
        let w = 1.0
            - match (whole, exact) {
                (true, _) => v,
                (_, true) => v.powf(0.62),
                _ => Curves::look(&curves.taper, v),
            };
        let cells = gap / n;
        let sure = sure
            && (whole || !steep(v))
            && ((1.0 - w) * cells - 0.8).abs() > 1e-2
            && (w * cells - 0.75).abs() > 1e-2
            && (u - w).abs() > 1e-3;
        if (1.0 - w) * cells < 0.8 {
            return (s < l, sure);
        }
        if w * cells < 0.75 {
            return (false, sure);
        }
        (u < w, sure)
    };
    let turn = s * 9.0 + k * 4.0;
    match ask(curves.sine(turn), false) {
        (yes, true) => yes,
        _ => ask(turn.sin(), true).0,
    }
}

/// Carved strokes in the lit face: each has its own place, length and swell, and slides up the wave with world time.
fn stroke(k: f64, s: f64, gap: f64, t: f64, curves: &Curves) -> bool {
    if gap / 9.0 < 3.2 {
        return false;
    }
    let turn = s * 7.0 + k * 20.0;
    let about = 0.13 * curves.sine(turn);
    for n in [9, 18] {
        let w = gap / n as f64;
        if w < 3.2 {
            continue;
        }
        let middle = |sway: f64| {
            let c = k * n as f64 + sway;
            let j = floor(c);
            (j as i32, (c - j - 0.5).abs() * w)
        };
        // a stroke is much narrower than its lane, so whoever is near one is sure of the lane
        let (j, f) = middle(about);
        if f > 1.2 {
            continue;
        }
        let (h, h2) = (hash(j + 7, n), hash(j + 31, n));
        let z = s * 1.25 + h - t * 0.22;
        let z = z - z.trunc() + 1.0;
        let u = (z - floor(z)) / (0.45 + 0.45 * h2);
        if u >= 1.0 {
            continue;
        }
        let width = |swell: f64| {
            (0.35 + 0.55 * h2) * swell * sm(2.6, 5.5, w) * if n == 9 { 1.2 } else { 0.85 }
        };
        let off = f - width(Curves::look(&curves.stroke, u));
        let inside = if steep(u) || off.abs() < 1e-3 {
            let f = middle(0.13 * turn.sin()).1;
            f <= 1.1 && f < width(stroke_swell(u))
        } else {
            off < 0.0
        };
        if inside {
            return true;
        }
    }
    false
}

/// The dark back with its bands.
fn band(k: f64, s: f64, gap: f64, t: f64, curves: &Curves) -> u8 {
    for (k0, w, a, b, blue) in BANDS {
        if k0 - k > 0.1 {
            break;
        }
        let width = |swell: f64| w * swell * (gap / 70.0).min(1.0);
        // a band sways by 0.012 and swells to 1 at most: leave the points that are out of reach
        if (k - k0).abs() * gap - 0.013 * gap > width(1.0) {
            continue;
        }
        let u = (s + 0.05 * t - 0.05 - a) / (b - a);
        if u <= 0.0 || u >= 1.0 {
            continue;
        }
        let turn = s * 5.0 + k0 * 9.0;
        let away = |sine: f64| (k - k0 - 0.012 * sine).abs() * gap;
        let off = away(curves.sine(turn)) - width(Curves::look(&curves.band, u));
        let inside = if steep(u) || off.abs() < 1e-3 {
            away(turn.sin()) < width(band_swell(u))
        } else {
            off < 0.0
        };
        if inside {
            return if blue { BAND_BLUE } else { BAND };
        }
    }
    DEEP
}

/// The colours a dot may take, and which of them was found for a colour asked before.
struct Inkwell {
    inks: Inks,
    all: Vec<Rgb>,
    near: Vec<u8>,
    asked: Vec<u32>,
    /// The latest answer: large parts of the sky ask the same again and again.
    last: ([f32; 3], Rgb),
}

const UNASKED: u8 = 255;

impl Inkwell {
    fn new(inks: Inks) -> Self {
        let mut all: Vec<Rgb> = vec![];
        let mut ramp = |a: Rgb, b: Rgb, n: usize, z: usize| {
            for i in 0..n - z {
                let k = i as f64 / (n - 1) as f64;
                all.push([0, 1, 2].map(|j| round(mix(a[j] as f64, b[j] as f64, k)) as u8));
            }
        };
        ramp(inks.plate, inks.deep, 3, 1);
        ramp(inks.deep, inks.blue, 4, 1);
        ramp(inks.blue, inks.sky, 4, 1);
        ramp(inks.sky, inks.pale, 3, 1);
        ramp(inks.pale, inks.cream, 3, 0);
        all.extend([inks.haze, inks.far, inks.top]);
        Inkwell {
            inks,
            all,
            near: vec![UNASKED; 1 << 20],
            asked: vec![],
            last: ([-1.0; 3], [0; 3]),
        }
    }

    /// Neighbouring colours share a slot, and the first one asked for decides. So this starts afresh with every picture.
    fn forget(&mut self) {
        for key in self.asked.drain(..) {
            self.near[key as usize] = UNASKED;
        }
        self.last.0 = [-1.0; 3];
    }

    fn pick(&mut self, c: [f32; 3]) -> Rgb {
        if c == self.last.0 {
            return self.last.1;
        }
        let ink = self.find(c);
        self.last = (c, ink);
        ink
    }

    fn find(&mut self, c: [f32; 3]) -> Rgb {
        let [r, g, b] = c.map(f64::from);
        let m = r.max(g).max(b).max(0.001);
        let part = |v: f64| (v * 31.0 + 0.5) as u32;
        let key = part(r / m) << 15 | part(g / m) << 10 | part(b / m) << 5 | part(m);
        let slot = &mut self.near[key as usize];
        if *slot == UNASKED {
            self.asked.push(key);
            let mut best = 1e9;
            for (i, p) in self.all.iter().enumerate() {
                let [x, y, z] = [
                    p[0] as f64 / 255.0 - r,
                    p[1] as f64 / 255.0 - g,
                    p[2] as f64 / 255.0 - b,
                ];
                let d = x * x + 1.4 * (y * y) + z * z;
                if d < best {
                    best = d;
                    *slot = i as u8;
                }
            }
        }
        self.all[*slot as usize]
    }
}

pub struct Port {
    inks: [Inkwell; 2],
    logo: Vec<u8>,
    curves: Box<Curves>,
    /// Where along the flow the lit face ends and the blue ends, over s.
    b1: Vec<f32>,
    b2: Vec<f32>,
    /// `mid` for every number.
    mids: Vec<f64>,
    // the mesh
    mx: Vec<f32>,
    my: Vec<f32>,
    /// For every fine point: thread of the fan (-1 outside the wave), way along it, and width of the fan there.
    fk: Box<[f32; NN]>,
    fs: Box<[f32; NN]>,
    fd: Box<[f32; NN]>,
    foam: Vec<u8>,
    drops: Vec<f32>,
    /// Up to this column the foam has a contour, of this radius.
    tip_x: f64,
    tip_r: f64,
    kind: Vec<u8>,
    cells: Vec<Sums>,
    /// Colour and tone of every cell.
    cr: Vec<[f32; 3]>,
    tone: Vec<f32>,
    /// Cells of the sky with the outline of the foam.
    line: Vec<bool>,
}

const LOGO_W: usize = 86;

impl Port {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        let b1: Vec<f32> = (0..=1024)
            .map(|i| {
                let s = i as f64 / 1024.0;
                (0.10 + 0.16 * sm(0.95, 0.35, s) * sm(0.1, 0.4, s)) as f32
            })
            .collect();
        let b2 = (0..=1024)
            .map(|i| {
                let s = i as f64 / 1024.0;
                (b1[i] as f64 + 0.05 + 0.30 * sm(0.05, 0.45, s) * sm(1.0, 0.5, s)) as f32
            })
            .collect();
        Port {
            inks: [Inkwell::new(LIGHT_INKS), Inkwell::new(DARK_INKS)],
            logo: unpack(include_bytes!("../assets/wave-logo.z")),
            curves: Box::new(Curves::new()),
            b1,
            b2,
            mids: (0..N).map(mid).collect(),
            mx: vec![0.0; (NK + 1) * (NS + 1)],
            my: vec![0.0; (NK + 1) * (NS + 1)],
            fk: fine(),
            fs: fine(),
            fd: fine(),
            foam: vec![0; NN],
            drops: vec![0.0; W * H],
            tip_x: 0.0,
            tip_r: 0.0,
            kind: vec![NONE; NN],
            cells: vec![Sums::default(); W * H],
            cr: vec![[0.0; 3]; W * H],
            tone: vec![0.0; W * H],
            line: vec![false; W * H],
        }
    }

    fn mesh(&mut self, t: f64) {
        let mut key = [[[0.0; 5]; 12]; 2];
        for i in 0..12 {
            for c in 0..5 {
                for (xy, key) in key.iter_mut().enumerate() {
                    key[i][c] = lag(KEY[0][c][i][xy], KEY[1][c][i][xy], KEY[2][c][i][xy], t);
                }
            }
        }
        for a in 0..=NK {
            let k = a as f64 / NK as f64 * 4.0;
            let [x, y] = key.map(|key| key.map(|c| at(&c, k)));
            for b in 0..=NS {
                let (u, j) = (b as f64 / NS as f64 * 11.0, a * (NS + 1) + b);
                self.mx[j] = at(&x, u) as f32;
                self.my[j] = at(&y, u) as f32;
            }
        }
    }

    /// Fills a triangle of the mesh; corners are x, y, k, s.
    fn tri(&mut self, a: [f64; 4], b: [f64; 4], c: [f64; 4], gap: f64) {
        let ([ax, ay, ka, sa], [bx, by, kb, sb], [cx, cy, kc, sc]) = (a, b, c);
        let d = (bx - ax) * (cy - ay) - (cx - ax) * (by - ay);
        if d.abs() < 1e-6 {
            return;
        }
        let span = |a: f64, b: f64, c: f64, n: usize| {
            let from = -floor(0.5 - a.min(b).min(c) * SS as f64);
            let to = floor(a.max(b).max(c) * SS as f64 - 0.5) + 1.0;
            from.max(0.0) as usize..to.clamp(0.0, n as f64) as usize
        };
        let (xs, ys) = (span(ax, bx, cx, N), span(ay, by, cy, M));
        if xs.is_empty() || ys.is_empty() {
            return;
        }
        // Each side of the triangle leaves over the points with x * side >= q, where q changes from row to row: that gives
        // the first and the last point of a row, a hair too generous, and the page's own test decides. `q * per + rest` is
        // the end that a side sets, or out of the way when it sets the other end.
        let (sign, size, per_d) = (d.signum(), d.abs(), 1.0 / d);
        let (low, high) = (-1e-3 * size, 1.001 * size);
        let sides = [(cy - ay) * sign, (ay - by) * sign, (by - cy) * sign];
        let ends = |first: bool, rest: f64| {
            sides.map(|side| match (side > 0.0) == first {
                true => (SS as f64 / side, 0.0),
                false => (0.0, rest),
            })
        };
        let (first, last) = (ends(true, -1e9), ends(false, 1e9));
        let start = ax * SS as f64 + 0.5;
        let gap = gap as f32;
        for y in ys {
            let dy = self.mids[y] - ay;
            let (vy, wy) = ((cx - ax) * dy, (bx - ax) * dy);
            let q = [low + vy * sign, low - wy * sign, (wy - vy) * sign - high];
            let end = |i: usize, (per, rest): (f64, f64)| q[i] * per + rest;
            let from = larger(larger(end(0, first[0]), end(1, first[1])), end(2, first[2]));
            let to = -larger(larger(-end(0, last[0]), -end(1, last[1])), -end(2, last[2]));
            let x0 = larger(start + from - 1e-6, xs.start as f64) as usize;
            let x1 = (larger(start + to + 1e-6, 0.0) as usize).min(xs.end);
            for x in x0..x1 {
                let dx = self.mids[x] - ax;
                let (v, w) = (dx * (cy - ay) - vy, wy - dx * (by - ay));
                let (v1, w1) = (v * sign, w * sign);
                if v1 < low || w1 < low || v1 + w1 > high {
                    continue;
                }
                let (v, w) = (v * per_d, w * per_d);
                let i = y * N + x;
                self.fk[i] = (ka + (kb - ka) * v + (kc - ka) * w) as f32;
                self.fs[i] = (sa + (sb - sa) * v + (sc - sa) * w) as f32;
                self.fd[i] = gap;
            }
        }
    }

    fn field(&mut self, t: f64) {
        self.fk.fill(-1.0);
        self.mesh(t);
        for a in 0..NK {
            for b in 0..NS {
                let p = a * (NS + 1) + b;
                let corner = |m: &Self, i: usize, a: usize, b: usize| {
                    [
                        m.mx[i] as f64,
                        m.my[i] as f64,
                        a as f64 / NK as f64,
                        b as f64 / NS as f64,
                    ]
                };
                let (r, s) = (p + NS + 1, p + NS + 2);
                let p0 = corner(self, p, a, b);
                let q0 = corner(self, p + 1, a, b + 1);
                let r0 = corner(self, r, a + 1, b);
                let s0 = corner(self, s, a + 1, b + 1);
                let (ex, ey) = (q0[0] - p0[0], q0[1] - p0[1]);
                let l = match hypot(ex, ey) {
                    0.0 => 1.0,
                    l => l,
                };
                // width of the fan here, in cells per unit of k
                let gap = (((r0[0] - p0[0]) * ey - (r0[1] - p0[1]) * ex) / l).abs() * NK as f64;
                self.tri(p0, q0, r0, gap);
                self.tri(q0, s0, r0, gap);
            }
        }
    }

    /// A point on thread `k` and the direction there.
    fn edge(&self, k: f64, s: f64) -> [f64; 4] {
        let a = (k * NK as f64).clamp(0.0, NK as f64);
        let b = (s * NS as f64).min(NS as f64 - 1e-3);
        let j = b.floor();
        let (f, p) = (b - j, (a + 0.5).floor() as usize * (NS + 1) + j as usize);
        let [x, x1, y, y1] =
            [self.mx[p], self.mx[p + 1], self.my[p], self.my[p + 1]].map(f64::from);
        [mix(x, x1, f), mix(y, y1, f), x1 - x, y1 - y]
    }

    /// Calls `put` for every fine point of a disc.
    fn disc(foam: &mut [u8], x: f64, y: f64, r: f64, put: impl Fn(&mut u8)) {
        let ((x0, x1), (y0, y1)) = (reach(x, r, N), reach(y, r, M));
        for j in y0..=y1 {
            let dy = mid(j) - y;
            for i in x0..=x1 {
                let dx = mid(i) - x;
                if dx * dx + dy * dy < r * r {
                    put(&mut foam[j * N + i]);
                }
            }
        }
    }

    /// Foam along the lip. All of it depends on world time only, so when the clock runs backwards every drop returns to
    /// the place it left. Gives the tip.
    fn whiten(&mut self, t: f64) -> [f64; 2] {
        self.foam.fill(0);
        let g = mix(0.13, 1.0, sm(0.10, 1.0, t));
        let born = sm(-0.25, 0.60, t);
        let young = sm(0.05, 0.25, t) * sm(0.75, 0.45, t);
        let len = |x: f64, y: f64| match hypot(x, y) {
            0.0 => 1.0,
            l => l,
        };
        // rolls of foam: x, y, radius; and points on the lip with their direction
        let (mut rolls, mut lip) = (vec![], vec![]);
        for i in 0..20 {
            let q = i as f64 / 20.0;
            let [x, y, dx, dy] = self.edge(1.0, 0.17 * g * (1.0 - q));
            let l = len(dx, dy);
            let r = (0.5 + 2.3 * q) * (0.25 + 0.75 * g) * (1.0 + 0.55 * young);
            let o = r * 0.1;
            rolls.push([x + dy / l * o, y - dx / l * o, r]);
            if i > 4 {
                lip.push([x, y, -dx / l, -dy / l]);
            }
        }
        for i in (0..=6).rev() {
            let n = i as f64;
            let [x, y, dx, dy] = self.edge(0.0, 0.012 + n * 0.020);
            let h = sm(0.52 + 0.04 * n, 1.0, t);
            let l = len(dx, dy);
            let r = (2.6 - 0.24 * n) * (0.6 + 0.5 * rnd(i, 30)) * h;
            rolls.push([x - dy / l * 0.5 * h, y + dx / l * 0.5 * h, r]);
        }
        let [x0, y0, ..] = self.edge(1.0, 0.004);
        let [x1, y1, ..] = self.edge(1.0, 0.02);
        let mut a = (y0 - y1).atan2(x0 - x1) + 0.16 - 1.0 * young;
        let (mut x, mut y) = (x0 + 1.3 * young, y0);
        let n = 17.0;
        let l = 15.0 * g * sm(0.18, 0.80, t);
        for i in 0..17 {
            let q = i as f64 / n;
            let r = 3.4 * (1.0 - q * (0.8 - 0.5 * young)) * (0.22 + 0.78 * g);
            rolls.push([x, y, r]);
            if q < 0.72 {
                lip.push([x, y, a.cos(), a.sin()]);
            }
            x += a.cos() * l / n;
            y += a.sin() * l / n;
            a -= 0.10 * g + 0.05 * young;
        }
        let tip = [x, y];
        // a young lip is a soft round roll, never a point
        if young > 0.02 {
            for [x, y, r] in [[1.4, -1.3, 2.4], [1.8, 0.8, 2.6], [2.4, 2.6, 2.1]] {
                rolls.push([x0 + x, y0 + y, r * young]);
            }
        }
        if born > 0.0 {
            for [x, y, r0] in rolls {
                let r = r0 * born;
                if r > 0.3 {
                    self.roll(x, y, r);
                }
            }
        }
        // claws of foam in the manner of Hokusai: each starts inside the white, curls over the edge, and has one carved
        // line around it
        for [u, out, len, w] in CLAWS {
            let e = u * (lip.len() - 1) as f64;
            let i = (lip.len() - 2).min(e as usize);
            let f = e - i as f64;
            let (p, q) = (lip[i], lip[i + 1]);
            let h = sm(0.26 + 0.2 * u, 0.92, t);
            if h < 0.06 {
                continue;
            }
            let mut a = mix(p[3], q[3], f).atan2(mix(p[2], q[2], f)) + out;
            let mut x = mix(p[0], q[0], f) - a.cos() * 1.2 * g;
            let mut y = mix(p[1], q[1], f) - a.sin() * 1.2 * g;
            let m = 18.0;
            let st = len * (0.3 + 0.7 * h) * g / m;
            let claw: [[f64; 3]; 19] = std::array::from_fn(|j| {
                let q = j as f64 / m;
                let r = (w * (1.0 - q).powf(0.75) + 0.3)
                    * (0.25 + 0.75 * h)
                    * (0.55 + q * 3.0).min(1.0);
                let p = [x, y, r];
                x += a.cos() * st;
                y += a.sin() * st;
                a -= 2.9 / m * (0.15 + 1.7 * q);
                p
            });
            for [x, y, r] in &claw[5..] {
                Self::disc(&mut self.foam, *x, *y, r + 1.0 * h, |v| {
                    if *v != 0 {
                        *v = CARVED
                    }
                });
            }
            for [x, y, r] in claw {
                Self::disc(&mut self.foam, x, y, r, |v| *v = LIGHT);
            }
        }
        self.tip_x = if t > 0.24 { x0 } else { -9.0 };
        self.tip_r = mix(0.16, 0.44, sm(0.24, 0.52, t));
        tip
    }

    /// A roll of foam, with a shade on the foam below it.
    fn roll(&mut self, x: f64, y: f64, r: f64) {
        let p = r + (r * 0.3).min(0.8);
        let span = |c: f64, n: usize| {
            let from = ((c - p) * SS as f64).floor().max(0.0) as usize;
            from..((c + p) * SS as f64).ceil().clamp(0.0, n as f64) as usize
        };
        for j in span(y, M) {
            let dy = mid(j) - y;
            for i in span(x, N) {
                let dx = mid(i) - x;
                let d = hypot(dx, dy);
                let v = &mut self.foam[j * N + i];
                if d < r {
                    *v = LIGHT;
                } else if d < p && *v != 0 && r > 1.2 && dx * 0.5 + dy * 0.86 > -0.2 * r {
                    *v = SHADE;
                }
            }
        }
    }

    /// Each drop is shared out over the four cells around it, so it glides from cell to cell instead of jumping.
    fn drop(&mut self, x: f64, y: f64, r: f64) {
        let (i0, j0) = ((x - 0.5).floor() as i32, (y - 0.5).floor() as i32);
        for j in j0..j0 + 2 {
            for i in i0..i0 + 2 {
                if i < 0 || j < 0 || i >= W as i32 || j >= H as i32 {
                    continue;
                }
                let v = r * (1.05 - 1.25 * hypot(x - i as f64 - 0.5, y - j as f64 - 0.5));
                let d = &mut self.drops[j as usize * W + i as usize];
                if v > *d as f64 {
                    *d = v as f32;
                }
            }
        }
    }

    fn spray(&mut self, t: f64, tip: [f64; 2]) {
        self.drops.fill(0.0);
        // most drops go on round the sun, closing the circle that the wave has begun
        let (cx, cy) = (95.0, 51.0);
        let (x, y) = (tip[0] - cx, tip[1] - cy);
        let (ra, an) = (hypot(x, y), y.atan2(x));
        for i in 0..120 {
            let h = rnd(i, 6).powf(0.8);
            let b = 0.58 + 0.30 * rnd(i, 5);
            let q = (t - b) / (1.0 - b);
            if q <= 0.0 {
                continue;
            }
            let e = 1.0 - (1.0 - q).powf(1.5);
            let go = (0.06 + 1.5 * h * h) * e;
            let rr = ra + (rnd(i, 9) - 0.30) * (5.0 + 17.0 * go);
            self.drop(
                cx + (an - go).cos() * rr,
                cy + (an - go).sin() * rr * 0.96,
                (1.0 - 0.35 * go) * (0.35 + 0.85 * rnd(i, 11) * rnd(i, 12) + 0.1),
            );
        }
        // the rest is thrown off the crest in arcs
        for i in 0..72 {
            let b = 0.34 + 0.5 * rnd(i, 15);
            let q = (t - b) / (1.0 - b);
            if q <= 0.0 {
                continue;
            }
            let [x, y, ..] = self.edge(1.0, 0.17 * rnd(i, 16));
            let e = rnd(i, 17) * rnd(i, 18);
            let e2 = 1.0 - (1.0 - q).powf(1.5);
            self.drop(
                x - (3.0 + 34.0 * e) * e2,
                y - (2.0 + 10.0 * rnd(i, 19) * (1.0 - e)) * e2 + 8.0 * q * q * (0.4 + rnd(i, 20)),
                (0.98 - 0.65 * e) * (0.5 + 0.6 * rnd(i, 21)),
            );
        }
    }

    fn render(&mut self, dark: bool, t: f64) {
        self.field(t);
        let tip = self.whiten(t);
        self.spray(t, tip);
        let curves = &self.curves;
        let fg = mix(1.12, 1.0, t);
        let solid = mix(0.25, 1.0, sm(0.2, 0.6, t));
        let sx = mix(76.0, 96.0, sm(0.0, 1.0, t));
        let sy = mix(67.5, 51.0, sm(0.20, 1.03, t));
        let (sr, hz) = (12.3, 68.0);
        let (crest, crest_s) = (mix(1.6, 1.9, t), mix(0.17, 0.13, t));
        for y in 0..M {
            let yr = mid(y);
            let rw = ((yr - hz) / 2.2).floor();
            let row = rw as i32;
            let h3 = hash(row, 3) * 9.0 + t * 0.35 * if row % 2 != 0 { 1.0 } else { -1.0 };
            let gl = (sr * 0.95 - (yr - hz) * 0.35) * (0.55 + 0.45 * (yr * 2.4 + t * 5.0).sin());
            let gx = sx - 2.0 * (rw * 2.1 + t * 4.0).sin();
            let ay = (((yr - hz) / 2.2 - rw - 0.5) * 2.2).abs();
            for x in 0..N {
                let i = y * N + x;
                let xr = self.mids[x];
                let (k, s, g) = (self.fk[i] as f64, self.fs[i] as f64, self.fd[i] as f64);
                let f = self.foam[i];
                self.kind[i] = if f == LIGHT {
                    FOAM
                } else if f == SHADE || f == CARVED {
                    FOAM_PALE
                } else if k >= 0.0 {
                    if s < 0.48 * fg && strand(k, s, fg, g, solid, curves)
                        || (1.0 - k) * g < crest && s < crest_s
                        || k * g < 0.9
                    {
                        CREAM
                    } else if dark && (1.0 - k) * g < 1.5 {
                        BACK
                    } else {
                        // flat planes cut along the flow: lit water inside the hollow, then blue, then the deep back
                        let j = (s * 1024.0) as usize;
                        if k < self.b1[j] as f64 {
                            if stroke(k, s, g, t, curves) {
                                LIT_CUT
                            } else {
                                LIT
                            }
                        } else if k < self.b2[j] as f64 {
                            let cut = s < 0.86 && stroke(k, s, g * sm(0.70, 0.48, s), t, curves);
                            if cut { BLUE_CUT } else { BLUE }
                        } else {
                            band(k, s, g, t, curves)
                        }
                    }
                } else if yr > hz {
                    if yr < hz + 0.7 {
                        HORIZON
                    } else if ay >= 0.62 {
                        FAR
                    } else if (xr - gx).abs() < gl {
                        GLITTER
                    } else {
                        let cell = xr / 26.0 + h3;
                        let ci = floor(cell);
                        let u = (cell - ci) / (0.25 + 0.6 * hash(ci as i32, row));
                        let line = u < 1.0
                            && hash(ci as i32, row + 50) < 0.62
                            && ay < 0.6 * (PI * u).sin();
                        if line { FAR_LINE } else { FAR }
                    }
                } else if hypot(xr - sx, yr - sy) < sr {
                    CREAM
                } else {
                    NONE
                };
            }
        }
        self.gather(dark);
        let ink = &self.inks[dark as usize].inks;
        for j in 0..W * H {
            let sums = &self.cells[j];
            let p = (sums.dark + sums.cream) as usize;
            (self.cr[j], self.tone[j]) = ([0.0; 3], 0.0);
            let (x, y) = (j % W, j / W);
            if p * 2 > SS * SS {
                self.cr[j] = sums.ink.map(|c| (c as f64 / p as f64 / 255.0) as f32);
                if dark || p as f64 >= 9.0 * 0.8 {
                    let v = (B4[(y & 3) * 4 + (x & 3)] + 0.5) / 16.0 - 0.5;
                    self.tone[j] = (sums.light as f64 / 9.0 * 4.15 + v * 0.7) as f32;
                }
            } else if p * 7 <= SS * SS {
                let (top, tone) = sky(dark, x, y, sx, sy, hz);
                let c = if top { ink.top } else { ink.haze };
                self.cr[j] = c.map(|v| (v as f64 / 255.0) as f32);
                self.tone[j] = tone as f32;
            }
        }
    }

    /// Adds up the fine points of every cell.
    fn gather(&mut self, dark: bool) {
        let inks = &self.inks[dark as usize].inks;
        let kinds: [Kind; 16] = std::array::from_fn(|k| Kind::new(k as u8, inks));
        let sum = |of: [u8; SS * SS]| {
            let mut sums = Sums::default();
            for k in of {
                let k = &kinds[k as usize];
                for (sum, c) in sums.ink.iter_mut().zip(k.ink) {
                    *sum += c as u16;
                }
                sums.light = (sums.light as f64 + k.light) as f32;
                sums.dark += k.dark;
                sums.cream += k.cream;
                sums.rim += k.foam;
            }
            sums
        };
        // most cells are of one kind
        let whole: [Sums; 16] = std::array::from_fn(|k| sum([k as u8; SS * SS]));
        for (j, cell) in self.cells.iter_mut().enumerate() {
            let i = j / W * SS * N + j % W * SS;
            let mut of = [0; SS * SS];
            for (y, of) in of.as_chunks_mut::<SS>().0.iter_mut().enumerate() {
                of.copy_from_slice(&self.kind[i + y * N..i + y * N + SS]);
            }
            let first = of[0];
            *cell = if of == [first; SS * SS] {
                whole[first as usize]
            } else {
                sum(of)
            };
        }
    }
}

/// Whether the foam's outline passes through this cell of the sky.
fn contour(cells: &[Sums], tip_x: f64, j: usize) -> bool {
    let foam = |j: Option<usize>| j.and_then(|j| cells.get(j)).is_some_and(|c| c.rim > 4);
    ((j % W) as f64) < tip_x + 1.0
        && cells[j].dark + cells[j].cream < 5
        && (foam(Some(j + 1)) || foam(j.checked_sub(W)) || foam((j + 1).checked_sub(W)))
}

const B4: [f64; 16] = [
    0., 8., 2., 10., 12., 4., 14., 6., 3., 11., 1., 9., 15., 7., 13., 5.,
];

/// The sky is one ordered dither, worked out per dot: whether it is the colour of the top, and the tone from 0 to 4.
fn sky(dark: bool, x: usize, y: usize, sx: f64, sy: f64, hz: f64) -> (bool, f64) {
    let b = [-0.375, 0.125, 0.375, -0.125][(y & 1) * 2 + (x & 1)];
    let (x, y) = (x as f64, y as f64);
    let d = hypot(x + 0.5 - sx, y + 0.5 - sy);
    let near = |k: f64| (-(d - 12.0).max(0.0) / k).exp();
    if dark {
        let v = 0.55 + 2.0 * (y / hz).powf(1.5) + 1.5 * near(15.0);
        return (false, v + b * 0.98);
    }
    let up = 3.9 - 3.1 * (y / 21.0).powf(0.8);
    if y < 22.0 && (y < 18.0 || b < 0.5 - (y - 17.0) / 5.0) {
        return (true, (up + b * 0.98).max(1.0));
    }
    let v = 0.55 + 3.0 * ((y - 16.0) / (hz - 16.0)).clamp(0.0, 1.0).powf(1.15);
    let v = v.max(if y > 14.0 { 0.9 } else { 0.0 });
    (false, v + b * 0.98 - 0.5 * near(5.0))
}

impl Theme for Port {
    fn id(&self) -> &'static str {
        "wave"
    }

    fn name(&self) -> &'static str {
        "The Wave"
    }

    fn credit(&self) -> &'static str {
        "Our own drawing, in the manner of Hokusai. Lettering after Kaushan Script (OFL)."
    }

    fn length(&self) -> f64 {
        LOOP
    }

    fn prefers_dark(&self) -> bool {
        false
    }

    fn look(&self, dark: bool) -> Look {
        if dark {
            Look {
                page: hex(0x0a0f1a),
                field: hex(0x111827),
                text: hex(0xf1e8d2),
                dim: hex(0x8790a0),
                accent: hex(0x8fb6cc),
                cursor: hex(0xf1e8d2),
            }
        } else {
            Look {
                page: hex(0xf5f0e4),
                field: hex(0xeae3d2),
                text: hex(0x13233f),
                dim: hex(0x666150),
                accent: hex(0x1f5c94),
                cursor: hex(0x13233f),
            }
        }
    }

    /// The name writes itself in once, from left to right, and stays.
    fn logo(&self, dark: bool, t: f64) -> Logo {
        const PITCH: f64 = 2.6;
        let ink = self.look(dark).text;
        let mut dots = vec![];
        for (i, &size) in self.logo.iter().enumerate().filter(|(_, size)| **size > 0) {
            let (x, y) = ((i % LOGO_W) as f64, (i / LOGO_W) as f64);
            let e = (t / 0.9 * 2.0 - x / 85.0).clamp(0.0, 1.0);
            let r = [0.25, 0.36, 0.46, 0.54][size as usize - 1] * PITCH * e * e * (3.0 - 2.0 * e);
            if r > 0.1 {
                dots.push(LogoDot {
                    x: ((x - 42.5) * PITCH) as f32,
                    y: ((y - 24.5) * PITCH) as f32,
                    r: r as f32,
                    ink,
                    alpha: 1.0,
                });
            }
        }
        Logo(dots)
    }

    crate::kit::draw_quickly!();
}

impl Port {
    #[inline(always)]
    fn picture(&mut self, dark: bool, t: f64, plate: &mut Plate) {
        self.render(dark, clock(t));
        for (j, line) in self.line.iter_mut().enumerate() {
            *line = contour(&self.cells, self.tip_x, j);
        }
        let well = &mut self.inks[dark as usize];
        well.forget();
        let (cream, dark_plate, sky) = (well.inks.cream, well.inks.plate, well.inks.sky);
        plate.clear(well.inks.ground);
        // the cream plate, then the dark one with its full cells, then the outline of the foam
        let radius: [[f32; 10]; 2] = [0.575, 0.74]
            .map(|r| std::array::from_fn(|n| (r * ((n as f64 / 9.0) as f32 as f64).sqrt()) as f32));
        for (j, cell) in self.cells.iter().enumerate() {
            if cell.cream > 0 && !(cell.rim > 0 && self.line[j]) {
                plate.mark(
                    j % W,
                    j / W,
                    radius[0][cell.cream as usize],
                    cream,
                    Shape::Round,
                );
            }
        }
        for (j, cell) in self.cells.iter().enumerate() {
            if cell.dark == 9 {
                plate.mark(j % W, j / W, 0.54, dark_plate, Shape::Square);
            }
        }
        for (j, cell) in self.cells.iter().enumerate() {
            if cell.dark > 0 && cell.dark < 9 {
                plate.mark(
                    j % W,
                    j / W,
                    radius[1][cell.dark as usize],
                    dark_plate,
                    Shape::Round,
                );
            }
        }
        for y in 1..H - 1 {
            for x in 1..W - 1 {
                if self.line[y * W + x] {
                    plate.mark(x, y, self.tip_r as f32, sky, Shape::Round);
                }
            }
        }
        // the fine dots on top
        for j in 0..W * H {
            let (x, y) = (j % W, j / W);
            let st = round(self.tone[j] as f64).clamp(0.0, 4.0) as usize;
            let mut r: f32 = [0.0, 0.15, 0.25, 0.36, 0.47][st];
            let mut ink = well.all[0];
            if st > 0 {
                ink = well.pick(self.cr[j]);
            }
            let drop = self.drops[j];
            if drop as f64 > 0.14
                && self.cells[j].cream < 5
                && self.fk[(y * SS + 1) * N + x * SS + 1] < 0.0
            {
                let size = [0.18, 0.28, 0.40, 0.50][3.min((drop * 4.0) as usize)];
                r = if self.cells[j].dark > 4 {
                    r.max(size)
                } else {
                    size
                };
                ink = cream;
            }
            if self.cells[j].rim < 5 && j > W && j < (H - 1) * W && self.line[j] {
                r = 0.0;
            }
            plate.mark(x, y, r, ink, Shape::Soft);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn print(theme: &mut Port, dark: bool, t: f64) -> Plate {
        let mut plate = Plate::default();
        theme.draw(dark, t, &mut plate);
        plate
    }

    fn same(a: &Plate, b: &Plate) -> bool {
        a.ground == b.ground && a.marks == b.marks
    }

    /// Taken when every fine point, tone, radius and colour was equal to the page's at 20 times in both versions.
    #[test]
    fn plates_stay_as_approved() {
        let mut theme = Port::new();
        let mut hash = |dark, t| {
            let plate = print(&mut theme, dark, t);
            // FNV-1a
            let mut h = 0xcbf29ce484222325u64;
            let mut add = |v: u64| h = (h ^ v).wrapping_mul(0x100000001b3);
            for c in &plate.ground {
                c.iter().for_each(|&c| add(c as u64));
            }
            for m in &plate.marks {
                add(m.cell as u64);
                add((m.r * 1e4).round() as u64);
                m.ink.iter().for_each(|&c| add(c as u64));
                add(m.shape as u64);
            }
            (plate.marks.len(), h)
        };
        let got = [
            hash(true, 0.0),
            hash(false, 3.0),
            hash(true, 6.5),
            hash(false, 6.5),
            hash(true, 13.0),
            hash(false, 17.5),
        ];
        assert_eq!(got, APPROVED, "{got:#x?}");
    }

    #[rustfmt::skip]
    const APPROVED: [(usize, u64); 6] = [
        (30714, 6774621136964419629), (31638, 17835594182971845364), (29219, 6831516020818000306),
        (30291, 15900782179190881705), (27127, 10250719562882022224), (29960, 1800873709008245077),
    ];

    #[test]
    fn the_loop_closes() {
        let mut theme = Port::new();
        for dark in [true, false] {
            // eighths of a second stay exact when a whole loop is added
            for t in [0.0, 0.25, 5.5, 12.75] {
                let (a, b) = (
                    print(&mut theme, dark, t),
                    print(&mut theme, dark, t + LOOP),
                );
                assert!(same(&a, &b), "{dark} {t}");
            }
            // and no jump where the clock starts again
            let seam = LOOP - 9.4;
            let (a, b) = (
                print(&mut theme, dark, seam - 1e-4),
                print(&mut theme, dark, seam + 1e-4),
            );
            let (a, b) = (a.cells(), b.cells());
            let changed = a.iter().zip(&b).filter(|(a, b)| a != b).count();
            assert!(changed < 20, "{changed} cells jump");
        }
    }

    #[test]
    fn a_plate_does_not_depend_on_the_one_before() {
        let mut theme = Port::new();
        let a = print(&mut theme, true, 4.0);
        print(&mut theme, false, 11.0);
        print(&mut theme, true, 15.0);
        assert!(same(&a, &print(&mut theme, true, 4.0)));
        assert!(same(&a, &print(&mut Port::new(), true, 4.0)));
    }

    #[test]
    fn the_name_writes_itself_in() {
        let theme = Port::new();
        let dots = |t| theme.logo(false, t).0.len();
        assert_eq!((dots(0.0), dots(1.0)), (0, 863));
        assert!((1..863).contains(&dots(0.4)));
    }
}
