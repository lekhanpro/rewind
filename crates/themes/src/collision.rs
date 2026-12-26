//! Milky Way and Andromeda: two spirals pass, swing round each other and part, joined by a bridge of stars. The original is
//! docs/design/themes/collision.html; names and order of the drawing follow it.
//!
//! Every star is a test particle that feels two rigid halos on a decaying orbit. All cores run the passage once, when the theme
//! is made, and keep each star's place at `KEYS` moments; a frame sums the light of the stars between two of them.

use crate::kit::{hex, unpack};
use crate::{H, Logo, LogoDot, Look, Plate, Rgb, Shape, Theme, W};
use std::f64::consts::{PI, TAU};
use std::ops::Range;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

const N: usize = W * H;

fn cl(v: f64) -> f64 {
    v.clamp(0.0, 1.0)
}

fn mix(a: f64, b: f64, k: f64) -> f64 {
    a + (b - a) * k
}

/// Also falls, when `a` is above `b`.
fn sm(a: f64, b: f64, v: f64) -> f64 {
    let k = cl((v - a) / (b - a));
    k * k * (3.0 - 2.0 * k)
}

/// `Math.round`
fn round(v: f64) -> f64 {
    (v + 0.5).floor()
}

fn sq(v: f64) -> f64 {
    v * v
}

fn hash(x: f64, y: f64) -> f64 {
    let h = (x as i32)
        .wrapping_mul(374_761_393)
        .wrapping_add((y as i32).wrapping_mul(668_265_263)) as u32;
    let h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    (h ^ (h >> 16)) as f64 / 4_294_967_296.0
}

fn noise(x: f64, y: f64) -> f64 {
    let (i, j) = (x.floor(), y.floor());
    let (f, g) = (x - i, y - j);
    let (u, v) = (f * f * (3.0 - 2.0 * f), g * g * (3.0 - 2.0 * g));
    let (a, b) = (hash(i, j), hash(i + 1.0, j));
    let (c, d) = (hash(i, j + 1.0), hash(i + 1.0, j + 1.0));
    a + (b - a) * u + (c - a) * v + (a - b - c + d) * u * v
}

/// Does `n` pieces of work on all cores and returns the results in order.
fn spread<T: Send>(n: usize, work: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let cores = std::thread::available_parallelism().map_or(1, |c| c.get());
    let next = AtomicUsize::new(0);
    let run = || {
        let mut done = vec![];
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            if i >= n {
                return done;
            }
            done.push((i, work(i)));
        }
    };
    let mut all = std::thread::scope(|s| {
        // a machine that gives no more threads still gets its picture
        let others: Vec<_> = (1..cores.min(16).min(n))
            .filter_map(|_| std::thread::Builder::new().spawn_scoped(s, run).ok())
            .collect();
        let mut all = run();
        for o in others {
            match o.join() {
                Ok(part) => all.extend(part),
                Err(e) => std::panic::resume_unwind(e),
            }
        }
        all
    });
    all.sort_unstable_by_key(|&(i, _)| i);
    all.into_iter().map(|(_, t)| t).collect()
}

/// Does `work` with twice as many numbers at once where the processor can. The results are the same to the last bit.
fn wide<T>(work: impl FnOnce() -> T) -> T {
    #[cfg(target_arch = "x86_64")]
    {
        #[target_feature(enable = "avx2")]
        fn run<T>(work: impl FnOnce() -> T) -> T {
            work()
        }
        if is_x86_feature_detected!("avx2") {
            // SAFETY: the processor has just said that it knows AVX2.
            return unsafe { run(work) };
        }
    }
    work()
}

// ---------------------------------------------------------------- palette

/// Printed tones, faint to bright: colour and dot size, an index into `R5`.
type Ramp = &'static [(u32, u8)];

struct Inks {
    ground: u32,
    logo: u32,
    dot: u32,
    sky: Ramp,
    cool: Ramp,
    mid: Ramp,
    warm: Ramp,
    rose: Ramp,
}

const LIGHT: Inks = Inks {
    ground: 0xefe8d6,
    logo: 0x232a5c,
    dot: 0xc04a26,
    sky: &[(0xd9d0c0, 1), (0xd9d0c0, 2), (0xc4bdbb, 2)],
    cool: &[
        (0xbdbfce, 2),
        (0xa3aecd, 3),
        (0x8b9ac6, 3),
        (0x7187bd, 3),
        (0x5069ad, 4),
        (0x2f4291, 4),
        (0x1a2158, 4),
    ],
    mid: &[
        (0xccbdb8, 2),
        (0xbda9b0, 3),
        (0xa78fa8, 3),
        (0x8f759b, 3),
        (0x745684, 4),
        (0x533766, 4),
        (0x2e1c44, 4),
    ],
    warm: &[
        (0xd8bf9f, 2),
        (0xd4ab7c, 3),
        (0xcb8f58, 3),
        (0xc1743a, 3),
        (0xa95222, 4),
        (0x81331a, 4),
        (0x481711, 4),
    ],
    rose: &[(0xdd8f92, 3), (0xcf5b6c, 4), (0xa92c4a, 4)],
};

const DARK: Inks = Inks {
    ground: 0x0a0c1b,
    logo: 0xe9ecff,
    dot: 0xffb45e,
    sky: &[(0x181c38, 1), (0x181c38, 2), (0x222850, 2)],
    cool: &[
        (0x263063, 2),
        (0x304182, 3),
        (0x3f5cae, 3),
        (0x5a82d2, 3),
        (0x83abec, 4),
        (0xb4d2fb, 4),
        (0xe8f4ff, 4),
    ],
    mid: &[
        (0x332c55, 2),
        (0x4d4175, 3),
        (0x71609a, 3),
        (0x9a87bb, 3),
        (0xc3b2d6, 4),
        (0xe6daea, 4),
        (0xfdf6f6, 4),
    ],
    warm: &[
        (0x3f2a3a, 2),
        (0x6b4243, 3),
        (0x9c6246, 3),
        (0xcf8a4e, 4),
        (0xf2b563, 4),
        (0xffd891, 4),
        (0xfff3d2, 4),
    ],
    rose: &[(0x9c3f68, 3), (0xe0638c, 4), (0xffa9bd, 4)],
};

const R5: [f32; 5] = [0.0, 0.15, 0.25, 0.36, 0.47];

#[rustfmt::skip]
const BAY: [u8; 64] = [
    0, 32, 8, 40, 2, 34, 10, 42, 48, 16, 56, 24, 50, 18, 58, 26, 12, 44, 4, 36, 14, 46, 6, 38, 60, 28, 52, 20, 62, 30, 54, 22,
    3, 35, 11, 43, 1, 33, 9, 41, 51, 19, 59, 27, 49, 17, 57, 25, 15, 47, 7, 39, 13, 45, 5, 37, 63, 31, 55, 23, 61, 29, 53, 21,
];

fn bay(x: usize, y: usize) -> f64 {
    (BAY[(y & 7) * 8 + (x & 7)] as f64 + 0.5) / 64.0 - 0.5
}

// ---------------------------------------------------------------- time

const LOOP: f64 = 30.0;
/// The phase runs from 0, both spirals whole, to here: joined by a bridge, each with its great tail.
const PEND: f64 = 0.64;
/// How much the picture changes per unit of phase. The clock divides by it, so the passage flows at one even speed.
const PACE: [f64; 9] = [
    935.0, 1050.0, 1170.0, 1030.0, 950.0, 890.0, 820.0, 740.0, 645.0,
];

fn glide(u: f64) -> f64 {
    const R: f64 = 0.24;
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

/// Camera: phase, shift x, shift y, zoom.
const CAM: [[f64; 4]; 4] = [
    [0.0, 0.0, 0.0, 1.0],
    [0.33, 0.0, 1.0, 0.95],
    [0.50, -4.0, 4.0, 0.89],
    [0.64, -8.0, 1.0, 0.85],
];

/// Shift x, shift y and zoom at phase `p`.
fn cam(p: f64) -> [f64; 3] {
    let last = CAM.len() - 1;
    let mut i = 1;
    while i < last && p > CAM[i][0] {
        i += 1;
    }
    let (a, b) = (CAM[i - 1], CAM[i]);
    let h = b[0] - a[0];
    let u = cl((p - a[0]) / h);
    let (u2, u3) = (u * u, u * u * u);
    [1, 2, 3].map(|k| {
        let m = |j: usize| {
            if j == 0 || j == last {
                0.0
            } else {
                (CAM[j + 1][k] - CAM[j - 1][k]) / (CAM[j + 1][0] - CAM[j - 1][0])
            }
        };
        a[k] * (2.0 * u3 - 3.0 * u2 + 1.0)
            + m(i - 1) * h * (u3 - 2.0 * u2 + u)
            + b[k] * (3.0 * u2 - 2.0 * u3)
            + m(i) * h * (u3 - u2)
    })
}

/// The camera swings round the pair while they pass: seen from one side the folded sheet of stars between them would print as a
/// straight cut edge.
fn turn(p: f64) -> f64 {
    let z = |v: f64| {
        let v = cl(v);
        v * v * v * (v * (6.0 * v - 15.0) + 10.0)
    };
    z((p - 0.14) / 0.195) * z((0.585 - p) / 0.165)
}

/// The dim outer discs light up in the tide and fade once the great tails are drawn.
fn tide(p: f64) -> f64 {
    sm(0.17, 0.34, p) * sm(0.565, 0.45, p)
}

// ---------------------------------------------------------------- the opening portrait

/// One arm: where it starts, its strength, its width.
type Arm = [f64; 3];

struct Galaxy {
    /// Length and angle of the bar; no bar if 0.
    bar: f64,
    bar_a: f64,
    pitch: f64,
    r0: f64,
    arms: &'static [Arm],
    h: f64,
    radius: f64,
    inc: f64,
    pa: f64,
    gm: f64,
}

const GM1: f64 = 40.0;
const GM2: f64 = 46.0;

/// The Milky Way: a bar and two great arms with two lighter ones between. Andromeda: tight arms that almost close into rings.
const GAL: [Galaxy; 2] = [
    Galaxy {
        bar: 0.17,
        bar_a: 0.5,
        pitch: 0.27,
        r0: 0.17,
        arms: &[
            [0.0, 1.0, 0.055],
            [PI, 1.0, 0.055],
            [PI * 0.5 + 0.25, 0.55, 0.045],
            [PI * 1.5 + 0.1, 0.5, 0.045],
        ],
        h: 0.30,
        radius: 47.0,
        inc: 0.60,
        pa: -0.35,
        gm: GM1,
    },
    Galaxy {
        bar: 0.0,
        bar_a: 0.0,
        pitch: 0.30,
        r0: 0.13,
        arms: &[
            [0.2, 1.0, 0.052],
            [PI + 0.45, 0.80, 0.044],
            [PI * 1.5 + 0.3, 0.42, 0.034],
        ],
        h: 0.32,
        radius: 48.0,
        inc: 1.17,
        pa: -0.72,
        gm: GM2,
    },
];

/// A knot of young stars: place, radius, strength.
type Knot = [f64; 4];

fn knots(g: usize) -> Vec<Knot> {
    let (a, e) = (&GAL[g], g as f64);
    let mut out = vec![];
    for &[o, w, _] in a.arms {
        for k in (0..26).map(f64::from) {
            let r = 0.24 + 0.70 * hash(k, e * 50.0 + o * 9.0).powf(0.8);
            if hash(k * 3.0 + 1.0, e * 7.0 + o * 5.0) > w {
                continue;
            }
            let th = o + (r / a.r0).ln() / a.pitch.tan() + (hash(k, e + 90.0 + o) - 0.5) * 0.10;
            out.push([
                r * th.cos(),
                r * th.sin(),
                0.016 + 0.016 * hash(k + 5.0, o * 8.0),
                0.6 + 0.6 * hash(k, o + 3.0),
            ]);
        }
    }
    out
}

fn wrap(d: f64) -> f64 {
    d - 2.0 * PI * round(d / (2.0 * PI))
}

/// Light of the disc at radius `r`, 0 to 1, and angle `th`: old stars, young stars, glowing gas, dust.
fn paint(g: usize, knots: &[Knot], r: f64, th: f64) -> [f64; 4] {
    let (a, e) = (&GAL[g], g as f64);
    let lr = (r.max(0.02) / a.r0).ln() / a.pitch.tan();
    let (y, x) = th.sin_cos();
    let (x, y) = (r * x, r * y);
    // flocculent texture, stretched along the arms
    let ph = th - lr;
    let (wy, wx) = ph.sin_cos();
    let f1 = noise(wx * 3.2 + r * 9.0 + e * 30.0, wy * 3.2 + 20.0);
    let f2 = noise(wx * 7.0 + r * 22.0 + 40.0, wy * 7.0 + r * 3.0 + e * 9.0);
    let f3 = noise(x * 26.0 + 90.0, y * 26.0 + e * 50.0);
    let fl = 0.45 * f1 + 0.33 * f2 + 0.22 * f3;
    let (mut arm, mut ridge, mut dust) = (0.0, 0.0, 0.0);
    for &[o, w, wd] in a.arms {
        // distance across the arm; positive is the trailing, outer side
        let d = wrap(ph - o + (f1 - 0.5) * 0.35) * r * a.pitch.sin();
        let ww = wd * (0.7 + 0.9 * r);
        let fade = w * sm(a.r0 * 0.75, a.r0 * 1.35, r);
        arm += fade * (-(d * d) / (ww * ww * 3.2)).exp();
        ridge += fade
            * (-(d * d) / (ww * ww * if d > 0.0 { 1.1 } else { 0.34 })).exp()
            * (0.45 + 1.1 * sm(0.25, 0.7, noise(lr * 1.6 + o * 3.0 + e * 7.0, o + 5.0)));
        dust += fade * (-sq((d + ww * 1.25) / (ww * 0.55))).exp();
    }
    let edge = sm(1.03, 0.62, r + (fl - 0.5) * 0.26).powf(1.3);
    let old =
        (0.95 * (-r / a.h).exp() + 0.10 + 0.5 * (-sq(r / 0.2)).exp()) * edge * (0.55 + 0.65 * arm);
    let mut bar = 0.0;
    if a.bar > 0.0 {
        let (s, c) = a.bar_a.sin_cos();
        let (u, v) = (x * c + y * s, -x * s + y * c);
        bar = 0.9 * (-(u.abs() / a.bar).powi(3) - (v * v) / (0.045 * 0.045)).exp();
    }
    let young = edge
        * (1.15 * ridge * (0.10 + 1.9 * sm(0.28, 0.72, fl))
            + 0.42 * arm * fl
            + 0.10 * sm(0.55, 0.75, f3) * sm(0.2, 0.5, r))
        * (0.25 + 0.9 * sm(0.08, 0.42, r));
    let mut hii = 0.0;
    for k in knots {
        let q = (sq(x - k[0]) + sq(y - k[1])) / (k[2] * k[2]);
        if q < 6.0 {
            hii += k[3] * (-q).exp();
        }
    }
    if g == 1 && y > 0.0 {
        dust *= 1.0 + 0.9 * sm(0.0, 0.5, y);
    }
    let dust = (dust * (0.55 + 0.9 * f2) * sm(0.04, 0.14, r)
        + 0.35 * sm(0.60, 0.8, f2) * sm(0.9, 0.3, r) * sm(0.1, 0.25, r))
        * edge;
    [old + bar, young, hii * edge, dust]
}

/// The faint disc beyond the portrait: two broad arms that carry on the bright ones, and a thin mist between them.
fn outer(g: usize, r: f64, th: f64) -> [f64; 4] {
    let (a, e) = (&GAL[g], g as f64);
    let ph = th - (r / a.r0).ln() / a.pitch.tan();
    let (wy, wx) = ph.sin_cos();
    let fl = 0.6 * noise(wx * 3.2 + r * 9.0 + e * 30.0, wy * 3.2 + 20.0)
        + 0.4 * noise(wx * 7.0 + r * 22.0 + 40.0, wy * 7.0 + r * 3.0 + e * 9.0);
    let mut arm = 0.0;
    for &[o, ..] in &a.arms[..2] {
        let x = wrap(ph - o + (fl - 0.5) * 0.5) * r * a.pitch.sin();
        let ww = 0.085 * r;
        arm += (-x * x / (ww * ww * 2.0)).exp();
    }
    let arm = arm.min(1.0);
    let far = (r - 0.95).max(0.0);
    let e1 = sm(0.78, 1.0, r) * (-(far / 0.30).powf(1.6)).exp();
    let f = e1 * (-sq(far / 0.17)).exp();
    let grain = noise(r * th.cos() * 7.0 + e * 9.0, r * th.sin() * 7.0);
    [
        f * 0.10 * (0.6 + 0.8 * fl) + e1 * 0.10 * arm,
        (f * 0.08 + e1 * 0.66 * arm) * (0.35 + 1.3 * fl),
        e1 * arm * sm(0.62, 0.80, grain) * 0.9,
        0.0,
    ]
}

// ---------------------------------------------------------------- the passage

// two halos whose rotation curves rise inside A and stay flat to B
const A2: f64 = 12.0 * 12.0;
/// The other galaxy is felt a little more softly, so the near edges bridge instead of tearing.
const XA2: f64 = 18.0 * 18.0;
const B2: f64 = 40.0 * 40.0;
const AA2: f64 = 20.0 * 20.0;
const RC2: f64 = 45.0 * 45.0;
const ETA: f64 = 0.01;

const KEYS: usize = 84;
const SUB: usize = 3;
const STEPS: usize = (KEYS - 1) * SUB;
const DT: f64 = 284.0 * PEND / STEPS as f64;
const START: [[f64; 2]; 2] = [[46.0, 58.0], [156.0, 36.0]];
/// The share of the way between them that each centre moves.
const F1: f64 = GM2 / (GM1 + GM2);
const F2: f64 = GM1 / (GM1 + GM2);

/// Stars in each bright disc, and in each faint one round it.
const INNER: usize = 38_000;
const OUTER: usize = 16_000;

/// The centre of the picture, seen from the middle of the page.
fn middle() -> [f32; 2] {
    [0, 1].map(|i| (START[0][i] * F2 + START[1][i] * F1 - [100.0, 50.0][i]) as f32)
}

fn v0() -> [f64; 3] {
    let a = 170.0 * PI / 180.0;
    [1.05 * a.cos(), -1.05 * a.sin(), -0.45]
}

/// Both centres, x y z x y z, at every step.
fn orbit() -> Vec<[f32; 6]> {
    let mut d = [START[1][0] - START[0][0], START[1][1] - START[0][1], -35.0];
    let mut v = v0();
    let acc = |d: &[f64; 3], v: &[f64; 3]| {
        let r2 = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
        let f = (GM1 + GM2) / ((r2 + AA2) * (r2 + B2).sqrt());
        let k = ETA / (1.0 + r2 / RC2).powf(1.5);
        [0, 1, 2].map(|i| -f * d[i] - k * v[i])
    };
    let mut a = acc(&d, &v);
    let mut out = Vec::with_capacity(STEPS + 1);
    for _ in 0..=STEPS {
        out.push([
            (-F1 * d[0]) as f32,
            (-F1 * d[1]) as f32,
            (-F1 * d[2]) as f32,
            (F2 * d[0]) as f32,
            (F2 * d[1]) as f32,
            (F2 * d[2]) as f32,
        ]);
        for i in 0..3 {
            v[i] += a[i] * DT / 2.0;
            d[i] += v[i] * DT;
        }
        a = acc(&d, &v);
        for i in 0..3 {
            v[i] += a[i] * DT / 2.0;
        }
    }
    out
}

/// A star at the start.
struct Star {
    light: [f32; 4],
    x: [f64; 3],
    v: [f64; 3],
}

/// Star `i` of a disc, unless it is too faint to count.
fn star(g: usize, faint: bool, i: usize, knots: &[Knot], centre: &[f32; 6]) -> Option<Star> {
    let (a, k, e) = (&GAL[g], i as f64, g as f64);
    let r = if faint {
        (0.6 + 1.8 * (k + 0.5) / OUTER as f64).sqrt()
    } else {
        ((k + 0.5) / INNER as f64).sqrt()
    };
    let th = (k * (PI * (3.0 - 5f64.sqrt()))) % (2.0 * PI);
    let o = if faint {
        outer(g, r, th)
    } else {
        paint(g, knots, r, th)
    };
    if o[0] + o[1] + o[2] < 0.02 {
        return None;
    }
    let ((si, ci), (sp, cp), (s, c)) = (a.inc.sin_cos(), a.pa.sin_cos(), th.sin_cos());
    let c0 = [0, 1, 2].map(|i| centre[g * 3 + i] as f64);
    let (vs, v0) = (if g == 1 { F2 } else { -F1 }, v0());
    let rr = r * a.radius + 0.01;
    let (u, w) = (rr * c, rr * s);
    let zz = (hash(k, e + 4.0) - 0.5) * 2.2;
    let vc = (a.gm * rr * rr / ((rr * rr + A2) * (rr * rr + B2).sqrt())).sqrt();
    let vu = vc * s + (hash(k, e + 7.0) - 0.5) * 0.05;
    let vw = -vc * c + (hash(k, e + 8.0) - 0.5) * 0.05;
    Some(Star {
        light: o.map(|v| v as f32),
        x: [
            u * cp - w * ci * sp + zz * si * sp + c0[0],
            u * sp + w * ci * cp - zz * si * cp + c0[1],
            w * si + zz * ci + c0[2],
        ],
        v: [
            vu * cp - vw * ci * sp + vs * v0[0],
            vu * sp + vw * ci * cp + vs * v0[1],
            vw * si + vs * v0[2],
        ],
    })
}

/// Stars that share a piece of the store, and stars that are moved together.
const BLOCK: usize = 1024;
const LANES: usize = 16;

/// `v.clamp(-32000.0, 32000.0) as i16`, in a way that is done for several numbers at once: added to a number so large, the whole
/// part ends up in the lowest bits.
fn cut(v: f64) -> i16 {
    const BIG: f64 = (1u64 << 52) as f64;
    let size = v.abs().min(32000.0);
    let near = size + BIG;
    let whole = near.to_bits() as i16 - (near - BIG > size) as i16;
    let sign = -((v < 0.0) as i16);
    (whole ^ sign) - sign
}

/// Moves up to `LANES` stars through the whole passage and writes their places from `at` on into a block: for each key all x, then
/// all y, then all z, in 1/64 of a cell. Stars before `second` belong to the first galaxy.
#[inline(always)]
fn fly(stars: &[Star], of: &[u8], orbit: &[[f32; 6]], shift: [f64; 2], at: usize, out: &mut [i16]) {
    let mut x = [[0.0f64; LANES]; 3];
    let mut v = [[0.0f64; LANES]; 3];
    let mut soft = [[A2 as f32; LANES]; 2];
    for (l, (s, &g)) in stars.iter().zip(of).enumerate() {
        for i in 0..3 {
            x[i][l] = s.x[i];
            v[i][l] = s.v[i];
        }
        soft[1 - g as usize][l] = XA2 as f32;
    }
    for (s, o) in orbit.iter().enumerate() {
        let o = o.map(f64::from);
        // the pull is worked out in halves of the width, four stars at a time; places and speeds stay whole
        let mut to = [[0.0f32; LANES]; 6];
        for (i, to) in to.iter_mut().enumerate() {
            for (to, x) in to.iter_mut().zip(&x[i % 3]) {
                *to = (x - o[i]) as f32;
            }
        }
        let mut pull = [[0.0f32; LANES]; 3];
        for l in 0..LANES {
            let (p, q, e) = (to[0][l], to[1][l], to[2][l]);
            let (u, v, w) = (to[3][l], to[4][l], to[5][l]);
            let (r1, r2) = (p * p + q * q + e * e, u * u + v * v + w * w);
            let h1 = GM1 as f32 / ((r1 + soft[0][l]) * (r1 + B2 as f32).sqrt());
            let h2 = GM2 as f32 / ((r2 + soft[1][l]) * (r2 + B2 as f32).sqrt());
            pull[0][l] = -h1 * p - h2 * u;
            pull[1][l] = -h1 * q - h2 * v;
            pull[2][l] = -h1 * e - h2 * w;
        }
        let a = pull.map(|a| a.map(f64::from));
        if s > 0 {
            for i in 0..3 {
                for l in 0..LANES {
                    v[i][l] += a[i][l] * DT / 2.0;
                }
            }
        }
        if s % SUB == 0 {
            for i in 0..3 {
                let from = (s / SUB * 3 + i) * BLOCK + at;
                let add = if i < 2 { shift[i] } else { 0.0 };
                for (d, x) in out[from..from + LANES].iter_mut().zip(&x[i]) {
                    *d = cut((x + add) * 64.0);
                }
            }
        }
        for i in 0..3 {
            for l in 0..LANES {
                v[i][l] += a[i][l] * DT / 2.0;
                x[i][l] += v[i][l] * DT;
            }
        }
    }
}

/// Every star that counts, with its light and its places.
struct Stars {
    light: Vec<[f32; 4]>,
    /// Stars of the first galaxy's bright disc, then of the second's, then of their faint discs.
    discs: [Range<usize>; 4],
    /// Block after block; `fly` says how one is laid out.
    places: Vec<i16>,
    /// The two centres at each key.
    cores: Vec<[f32; 6]>,
}

fn simulate() -> Stars {
    let orbit = orbit();
    let shift = middle().map(f64::from);
    let knots = [knots(0), knots(1)];
    const PIECE: usize = 1000;
    let discs = [(0, false), (1, false), (0, true), (1, true)];
    let pieces: Vec<_> = (0..4)
        .flat_map(|d| {
            let n = if discs[d].1 { OUTER } else { INNER };
            (0..n).step_by(PIECE).map(move |i| (d, i))
        })
        .collect();
    let lit = spread(pieces.len(), |i| {
        let (d, from) = pieces[i];
        let (g, faint) = discs[d];
        let made = (from..from + PIECE).filter_map(|i| star(g, faint, i, &knots[g], &orbit[0]));
        made.collect::<Vec<_>>()
    });
    let (mut stars, mut of) = (vec![], vec![]);
    let mut ranges = [0..0, 0..0, 0..0, 0..0];
    for ((d, from), piece) in pieces.into_iter().zip(lit) {
        if from == 0 {
            ranges[d].start = stars.len();
        }
        stars.extend(piece);
        ranges[d].end = stars.len();
        of.resize(stars.len(), discs[d].0 as u8);
    }
    // one piece of memory, which goes back whole when the theme is dropped
    let mut places = vec![0; stars.len().div_ceil(BLOCK) * KEYS * 3 * BLOCK];
    let blocks: Vec<_> = places
        .chunks_mut(KEYS * 3 * BLOCK)
        .map(Mutex::new)
        .collect();
    spread(blocks.len(), |b| {
        let mut out = blocks[b].lock().unwrap_or_else(|e| e.into_inner());
        let all = b * BLOCK..stars.len().min((b + 1) * BLOCK);
        for from in all.clone().step_by(LANES) {
            let part = from..all.end.min(from + LANES);
            wide(
                #[inline(always)]
                || {
                    fly(
                        &stars[part.clone()],
                        &of[part],
                        &orbit,
                        shift,
                        from - all.start,
                        &mut out,
                    )
                },
            );
        }
    });
    Stars {
        light: stars.iter().map(|s| s.light).collect(),
        discs: ranges,
        places,
        cores: orbit.into_iter().step_by(SUB).collect(),
    }
}

// ---------------------------------------------------------------- the deep sky behind

/// A cell of a star or a far galaxy: how bright, how warm, and how it twinkles, 0 for not at all.
struct Far {
    cell: usize,
    l: f64,
    w: f64,
    e: f64,
}

fn far() -> Vec<Far> {
    let mut out = vec![];
    let mut put = |x: f64, y: f64, l: f64, w: f64, e: f64| {
        let (x, y) = (round(x), round(y));
        if x >= 0.0 && y >= 0.0 && x < W as f64 && y < H as f64 {
            let cell = y as usize * W + x as usize;
            out.push(Far { cell, l, w, e });
        }
    };
    // small stars, most of them one dot
    for i in (0..150).map(f64::from) {
        let (x, y) = (hash(i, 11.0) * W as f64, hash(i, 12.0) * H as f64);
        let m = hash(i, 13.0);
        if x > 62.0 && x < 138.0 && y > 26.0 && y < 70.0 && m > 0.55 {
            continue;
        }
        let w = if hash(i, 14.0) > 0.62 { 0.9 } else { 0.1 };
        put(x, y, 0.16 + 0.42 * m * m, w, i);
    }
    // a few near stars with the four spikes of a telescope mirror
    for [x, y, b, w] in [
        [104.0, 10.0, 1.0, 0.1],
        [17.0, 13.0, 0.62, 0.9],
        [186.0, 85.0, 0.8, 0.1],
        [120.0, 89.0, 0.62, 0.9],
        [77.0, 94.0, 0.45, 0.1],
    ] {
        let n = if b > 0.9 {
            4
        } else if b > 0.7 {
            3
        } else {
            2
        };
        put(x, y, 0.5 + 0.5 * b, w, 0.0);
        for d in 1..=n {
            let d = d as f64;
            let l = (0.42 + 0.30 * b) * (1.0 - (d - 1.0) / n as f64).powf(1.4) + 0.02;
            for (u, v) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
                put(x + u * d, y + v * d, l, w, 0.0);
            }
        }
    }
    // faint far galaxies: slim ellipses, amber or blue
    for [cx, cy, a, an, w, b] in [
        [92.0, 20.0, 3.4, 0.5, 0.95, 0.42],
        [133.0, 82.0, 3.6, -0.6, 0.95, 0.40],
        [108.0, 94.0, 2.4, 1.2, 0.1, 0.34],
        [26.0, 6.0, 2.6, -0.3, 0.6, 0.36],
        [72.0, 8.0, 2.2, 1.0, 0.1, 0.32],
        [193.0, 66.0, 2.8, 1.9, 0.95, 0.36],
        [150.0, 92.0, 2.2, 0.2, 0.6, 0.34],
        [8.0, 90.0, 2.4, 0.8, 0.95, 0.34],
        [120.0, 14.0, 1.8, 2.2, 0.95, 0.3],
    ] {
        let (s, c) = f64::sin_cos(an);
        for y in (-5..6).map(f64::from) {
            for x in (-5..6).map(f64::from) {
                let (u, v) = ((x * c + y * s) / a, (-x * s + y * c) / (a * 0.36));
                let q = u * u + v * v;
                if q < 1.4 {
                    put(cx + x, cy + y, 0.12 + b * (-q * 2.2).exp(), w, 0.0);
                }
            }
        }
    }
    out
}

/// How bright the empty sky is, in the end which of the three tones it takes.
fn sky() -> Vec<u8> {
    let at = |j: usize| {
        let (x, y) = ((j % W) as f64, (j / W) as f64);
        let s = 0.18
            + 0.75
                * noise(x * 0.022 + 3.0, y * 0.030 + 8.0)
                * noise(x * 0.05 + 30.0, y * 0.06 + 1.0)
            + 0.16 * (noise(x * 0.12, y * 0.12 + 60.0) - 0.5);
        round(s as f32 as f64 * 2.4 - 0.5 + bay(j % W, j / W)).clamp(0.0, 2.0) as u8
    };
    (0..N).map(at).collect()
}

// ---------------------------------------------------------------- picture

/// One star to a cell of a disc seen from above is 1.
const G0: f64 = 1.0 / ((INNER + INNER) as f64 / (PI * 48.0 * 48.0 * 2.0));

fn blur(a: &mut [f32], tmp: &mut [f32], r: usize) {
    let n = (2 * r + 1) as f64;
    let rows = a.as_chunks::<W>().0;
    for (a, tmp) in rows.iter().zip(tmp.as_chunks_mut::<W>().0) {
        let mut s = a[0] as f64 * r as f64;
        s += a[..=r].iter().map(|&v| v as f64).sum::<f64>();
        for x in 0..W {
            tmp[x] = (s / n) as f32;
            s += a[(x + r + 1).min(W - 1)] as f64 - a[x.saturating_sub(r)] as f64;
        }
    }
    // all columns at once
    let row = |y: usize| y * W..(y + 1) * W;
    let mut s = [0.0f64; W];
    for d in 0..=2 * r {
        for (s, &v) in s.iter_mut().zip(&tmp[row(d.saturating_sub(r))]) {
            *s += v as f64;
        }
    }
    for y in 0..H {
        let (next, last) = (
            &tmp[row((y + r + 1).min(H - 1))],
            &tmp[row(y.saturating_sub(r))],
        );
        for (((a, s), &next), &last) in a[row(y)].iter_mut().zip(&mut s).zip(next).zip(last) {
            *a = (*s / n) as f32;
            *s += next as f64 - last as f64;
        }
    }
}

/// What a cell shows: brightness, warmth, glowing gas, and the share of it.
type Out = [f64; 4];

pub struct Port {
    stars: Stars,
    way: [f32; 257],
    far: Vec<Far>,
    sky: Vec<u8>,
    /// Column, row, radius and whether it belongs to the golden body.
    logo: Vec<([f32; 3], bool)>,
    /// Old stars, young stars, glowing gas, dust.
    ch: Vec<[f32; 4]>,
    /// The light of each galaxy alone: where both are present, gas meets gas.
    ov: [Vec<f32>; 2],
    old: Vec<f32>,
    yng: Vec<f32>,
    halo: Vec<f32>,
    tmp: Vec<f32>,
    out: Vec<Out>,
}

impl Default for Port {
    fn default() -> Self {
        Self::new()
    }
}

impl Port {
    pub fn new() -> Self {
        let mut way = [0f32; 257];
        for i in 1..257 {
            let u = (i as f64 - 0.5) / 32.0;
            let k = (u as usize).min(7);
            way[i] = (way[i - 1] as f64 + mix(PACE[k], PACE[k + 1], u - k as f64)) as f32;
        }
        let raw = unpack(include_bytes!("../assets/collision-logo.z"));
        let n = raw.len() / 4;
        let logo = (0..n).map(|i| {
            let at = |v: u8, from: f64| ((v as f64 - from + 0.5) * 2.6) as f32;
            let size = u16::from_le_bytes([raw[2 * n + i], raw[3 * n + i]]);
            let r = (0.6 + size as f64 / 90_000.0) as f32;
            let row = raw[n + i];
            ([at(raw[i], 3.0) - 129.0, at(row & 127, 29.0), r], row > 127)
        });
        let blank = || vec![0f32; N];
        Port {
            stars: simulate(),
            way,
            far: far(),
            sky: sky(),
            logo: logo.collect(),
            ch: vec![[0.0; 4]; N],
            ov: [blank(), blank()],
            old: blank(),
            yng: blank(),
            halo: blank(),
            tmp: blank(),
            out: vec![[0.0; 4]; N],
        }
    }

    /// The phase at time `t`: there at one even speed, and back exactly as it came.
    fn clock(&self, t: f64) -> f64 {
        let u = glide(if t < 15.0 {
            (t - 0.6) / 13.6
        } else {
            (29.4 - t) / 13.6
        });
        let way = |i: usize| self.way[i] as f64;
        let a = cl(u) * way(256);
        let mut i = 1;
        while i < 256 && way(i) < a {
            i += 1;
        }
        PEND * (i as f64 - 1.0 + (a - way(i - 1)) / (way(i) - way(i - 1))) / 256.0
    }

    /// Sums the light of all stars at phase `p`, each spread over the four cells round it.
    fn splat(&mut self, p: f64, cm: [f64; 3]) {
        self.ch.fill([0.0; 4]);
        for o in &mut self.ov {
            o.fill(0.0);
        }
        let zx = cm[2] / 64.0;
        let (zs, zc) = (0.62 * turn(p)).sin_cos();
        let (zs, zc) = (zs * zx, zc * zx);
        let (k, f) = key(p);
        let g = 1.0 - f;
        let bx = middle()[0] as f64;
        let (ox, oy) = (100.0 + cm[0] - 0.5 + bx * cm[2], 50.0 + cm[1] - 0.5);
        let bx = bx * 64.0;
        let faint = 1.5 * tide(p);
        let (mut px, mut py) = ([0f64; BLOCK], [0f64; BLOCK]);
        for (d, range) in self.stars.discs.iter().enumerate() {
            let (much, ov) = (if d < 2 { 1.0 } else { faint }, &mut self.ov[d % 2]);
            if much == 0.0 {
                continue;
            }
            let mut from = range.start;
            while from < range.end {
                let (block, at) = (from / BLOCK, from % BLOCK);
                let n = (BLOCK - at).min(range.end - from);
                let run = |k: usize, i: usize| {
                    let o = ((block * KEYS + k) * 3 + i) * BLOCK + at;
                    &self.stars.places[o..o + n]
                };
                let (x0, x1, z0, z1) = (run(k, 0), run(k + 1, 0), run(k, 2), run(k + 1, 2));
                for i in 0..n {
                    px[i] = (x0[i] as f64 * g + x1[i] as f64 * f - bx) * zc
                        + (z0[i] as f64 * g + z1[i] as f64 * f) * zs
                        + ox;
                }
                let (y0, y1) = (run(k, 1), run(k + 1, 1));
                for i in 0..n {
                    py[i] = (y0[i] as f64 * g + y1[i] as f64 * f) * zx + oy;
                }
                for ((&x, &y), light) in px[..n].iter().zip(&py[..n]).zip(&self.stars.light[from..])
                {
                    if x < 0.0 || y < 0.0 || x >= (W - 1) as f64 || y >= (H - 1) as f64 {
                        continue;
                    }
                    let (cx, cy) = (x as i32, y as i32);
                    let (u, v) = (x - cx as f64, y - cy as f64);
                    let j = cy as usize * W + cx as usize;
                    ov[j] += ((light[0] + light[1]) as f64 * much) as f32;
                    let [a, b, c, d] = [
                        (1.0 - u) * (1.0 - v) * much,
                        u * (1.0 - v) * much,
                        (1.0 - u) * v * much,
                        u * v * much,
                    ]
                    .map(|v| v as f32);
                    let (top, low) = self.ch[j..j + W + 2].split_at_mut(W);
                    for l in 0..4 {
                        top[0][l] += light[l] * a;
                        top[1][l] += light[l] * b;
                        low[0][l] += light[l] * c;
                        low[1][l] += light[l] * d;
                    }
                }
                from += n;
            }
        }
    }

    fn render(&mut self, t: f64) {
        let p = self.clock(t);
        let ((k, f), cm) = (key(p), cam(p));
        let zi = 1.0 / cm[2];
        let (es, ec) = (-0.72f64).sin_cos();
        self.splat(p, cm);
        let (tn, td) = (turn(p), tide(p) * (1.0 - sm(0.34, 0.64, p)));
        // the cores as the turned camera sees them
        let (s, c) = (0.62 * tn).sin_cos();
        let mid = middle().map(f64::from);
        let core = |i: usize| {
            let (a, b) = (&self.stars.cores[k], &self.stars.cores[k + 1]);
            let at = |j: usize| mix(a[i * 3 + j] as f64, b[i * 3 + j] as f64, f);
            [
                (at(0) * c + at(2) * s + mid[0]) * cm[2] + 100.0 + cm[0],
                (at(1) + mid[1]) * cm[2] + 50.0 + cm[1],
            ]
        };
        let (c1, c2) = (core(0), core(1));
        for (j, ch) in self.ch.iter().enumerate() {
            self.old[j] = (ch[0] as f64 * G0) as f32;
            self.yng[j] = (ch[1] as f64 * G0) as f32;
            self.halo[j] = self.old[j] + self.yng[j];
        }
        blur(&mut self.old, &mut self.tmp, 1);
        blur(&mut self.yng, &mut self.tmp, 1);
        blur(&mut self.halo, &mut self.tmp, 3);
        blur(&mut self.halo, &mut self.tmp, 3);
        let lit = sm(0.12, 0.33, p) * sm(0.575, 0.44, p);
        if lit > 0.0 {
            for o in &mut self.ov {
                for v in o.iter_mut() {
                    *v = (*v as f64 * G0) as f32;
                }
                blur(o, &mut self.tmp, 1);
                blur(o, &mut self.tmp, 2);
            }
        }
        let (far, gold) = (sm(0.34, 0.64, p), sm(0.12, 0.36, p));
        let burst = 1.0 + 0.9 * (-sq((p - 0.46) / 0.16)).exp();
        let expo = 1.7 * far;
        // the eye opens a little as the arms thin out, and closes while the discs overlap
        let open = 7.0 + (6.0 - 2.8 * tn) * (-sq((p - 0.31) / 0.085)).exp() + 1.5 * far;
        let top = (1.0 + 4.2 * open).ln();
        for (j, o) in self.out.iter_mut().enumerate() {
            let (x, y) = ((j % W) as f64 + 0.5, (j / W) as f64 + 0.5);
            let (x1, y1) = ((x - c1[0]) * zi, (y - c1[1]) * zi);
            let (ux, uy) = ((x - c2[0]) * zi, (y - c2[1]) * zi);
            let (u, v) = (ux * ec + uy * es, -ux * es + uy * ec);
            let r1 = (x1 * x1 + y1 * y1 * 1.2).sqrt();
            let r2 = (u * u + v * v * (2.6 - 1.1 * tn)).sqrt();
            let g2 = (-r2 * r2 / 70.0).exp() * gold;
            let g1 = (-r1 * r1 / 45.0).exp() * far;
            let core = 5.5 * (-r1 / 1.8).exp()
                + 0.62 * (-r1 / 5.0).exp()
                + (5.5 + 4.0 * tn) * (-r2 / 1.9).exp()
                + (0.62 + 0.5 * tn) * (-r2 / 5.4).exp();
            let ch = self.ch[j].map(|v| v as f64 * G0);
            let (old, yng, halo) = (self.old[j] as f64, self.yng[j] as f64, self.halo[j] as f64);
            // sparse light far from home is smoothed, so tails read as mist and not as grit
            let mist = mix(
                0.18 + 0.42 * far + 0.42 * td,
                0.0,
                sm(0.25, 1.4, yng + old * 0.6),
            );
            let yo = mix(ch[1], yng, mist) * (1.0 - 0.80 * g2) * (1.0 - 0.55 * g1);
            let (mut mt, mut kn) = (0.0, 0.0);
            if lit > 0.0 {
                let both = (self.ov[0][j] as f64 * self.ov[1][j] as f64).sqrt();
                mt = lit * sm(0.12, 1.1, both) * (1.0 - g2) * (1.0 - (-r1 * r1 / 60.0).exp());
                kn = 0.75 * mt * sm(0.95, 1.5, ch[1] / (yng + 0.12)) * sm(0.35, 1.0, yng);
            }
            let hi = (ch[2] * (burst + 0.9 * mt) + 1.5 * kn) * (1.0 - g2) * (1.0 - 0.7 * g1);
            let tau = (-1.25 * ch[3] / (1.0 + 0.35 * ch[3])).exp();
            let warm = old * tau * (1.0 - 0.3 * g2) + core * (0.35 + 0.65 * tau) + halo * 0.12;
            let cool = yo * (0.35 + 0.65 * tau) * (1.2 + 0.4 * mt) * (1.0 - 0.6 * kn)
                + halo * (0.15 * (1.0 - g2) + 0.12 * mt);
            let ro = hi * 1.3;
            let sum = warm + cool + ro * 0.7;
            let l0 = sum * (1.0 - (0.45 - 0.25 * tn) * g2) * (1.0 - 0.2 * g1);
            let ex = 1.0 + expo / (1.0 + l0 * l0 * 2.5);
            let dim = td * (1.0 - sm(0.05, 0.17, l0 * ex) * sm(0.02, 0.17, halo));
            let l = l0 * ex * (1.0 - dim);
            *o = [
                (1.0 + l * 4.2).ln() / top,
                mix(warm / (sum + 1e-4), 1.0, 0.35 * g2 + 0.25 * g1),
                ro,
                ro * ex / (l + 1e-4),
            ];
        }
        for s in &self.far {
            let turns = t / LOOP * (2.0 + s.e % 4.0) + s.e * 0.37;
            let k = if s.e > 0.0 {
                s.l * (1.0 + 0.16 * (TAU * turns).sin())
            } else {
                s.l
            };
            let o = &mut self.out[s.cell];
            if k > o[0] + 0.06 {
                *o = [k, s.w, 0.0, o[3]];
            }
        }
    }
}

/// The last key before phase `p`, and how far it is on the way to the next.
fn key(p: f64) -> (usize, f64) {
    let s = p / PEND * (KEYS - 1) as f64;
    let k = (s as usize).min(KEYS - 2);
    (k, s - k as f64)
}

/// The ink and the size of a cell.
fn pick(inks: &Inks, o: &Out, sky: u8, x: usize, y: usize) -> (u32, u8) {
    let (b, b2, l) = (bay(x, y), bay(y + 5, x + 3), o[0]);
    if l < 0.075 + 0.05 * b {
        return inks.sky[sky as usize];
    }
    if o[2] > 0.40 + 0.3 * b2 && o[3] > 0.27 + 0.16 * b2 && l > 0.2 {
        return inks.rose[round((l - 0.36) * 4.2 + b * 0.7).clamp(0.0, 2.0) as usize];
    }
    let w = o[1] + b2 * 0.36;
    let ramp = if w > 0.78 {
        inks.warm
    } else if w > 0.46 {
        inks.mid
    } else {
        inks.cool
    };
    ramp[round((l - 0.08) * 7.2 - 0.3 + b).clamp(0.0, 6.0) as usize]
}

fn inks(dark: bool) -> &'static Inks {
    if dark { &DARK } else { &LIGHT }
}

impl Theme for Port {
    fn id(&self) -> &'static str {
        "collision"
    }

    fn name(&self) -> &'static str {
        "Milky Way and Andromeda"
    }

    fn credit(&self) -> &'static str {
        "An original scene: a restricted N-body simulation, computed. No picture is embedded and none was traced. Looked at while \
         drawing, nothing copied: M31 (NASA/JPL-Caltech, WISE and GALEX), M51, M81, Arp 273, NGC 4676, the Antennae, NGC 2207, \
         UGC 10214 (NASA, ESA, STScI), and the simulation of our own future (NASA, ESA, G. Besla, R. van der Marel, F. Summers). \
         The idea of printing a scene as dots was learned from ascii.rest (MIT). Logo: drawn here, no font."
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
                page: hex(0x070812),
                field: hex(0x10132a),
                text: hex(0xebeaf4),
                dim: hex(0x7f819c),
                accent: hex(0xffb765),
                cursor: hex(0xffb45e),
            }
        } else {
            Look {
                page: hex(0xf3eee1),
                field: hex(0xe7dfcc),
                text: hex(0x1b2140),
                dim: hex(0x6c6878),
                accent: hex(0xa8341f),
                cursor: hex(0xc04a26),
            }
        }
    }

    /// It stands from the first moment, as on the page.
    fn logo(&self, dark: bool, _: f64) -> Logo {
        let (pen, body): (Rgb, Rgb) = (hex(inks(dark).logo), hex(inks(dark).dot));
        let dots = self.logo.iter().map(|&([x, y, r], gold)| LogoDot {
            x,
            y,
            r,
            ink: if gold { body } else { pen },
            alpha: 1.0,
        });
        Logo(dots.collect())
    }

    crate::kit::draw_quickly!();
}

impl Port {
    #[inline(always)]
    fn picture(&mut self, dark: bool, t: f64, plate: &mut Plate) {
        self.render(t.rem_euclid(LOOP));
        let inks = inks(dark);
        plate.clear(hex(inks.ground));
        for (j, (o, &sky)) in self.out.iter().zip(&self.sky).enumerate() {
            let (x, y) = (j % W, j / W);
            let (ink, size) = pick(inks, o, sky, x, y);
            plate.mark(x, y, R5[size as usize], hex(ink), Shape::Soft);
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

    /// These plates were compared with the original pixel by pixel: none was more than one step of 255 off.
    #[test]
    fn plates_stay_as_approved() {
        let mut port = Port::new();
        assert_eq!(port.stars.light.len(), 85_881);
        assert_eq!(port.stars.discs[1].end, 66_558);
        for (dark, t, want) in [
            (true, 0.3, 0x9d6b_3788_1db9_18aa),
            (true, 6.5, 0xb30e_b3b8_81f0_9ac1),
            (true, 10.0, 0x0213_5edf_5231_57d9),
            (false, 8.0, 0x7cec_5dc6_5cbe_6ba9),
            (false, 15.0, 0xbdac_4a72_11f2_9963),
        ] {
            let got = of_plate(&plate(&mut port, dark, t));
            assert_eq!(got, want, "dark {dark}, t {t}: {got:#x}");
        }
    }

    #[test]
    fn cut_is_a_cast() {
        for i in -400_000..400_000 {
            let v = i as f64 / 9.0;
            assert_eq!(cut(v), v.clamp(-32000.0, 32000.0) as i16, "{v}");
            assert_eq!(
                cut(i as f64 / 2.0),
                (i as f64 / 2.0).clamp(-32000.0, 32000.0) as i16
            );
        }
    }

    /// The galaxies rest at both ends of the loop, and nothing depends on what was drawn before.
    #[test]
    fn loop_closes() {
        let mut port = Port::new();
        let first = plate(&mut port, true, 0.0).marks;
        assert!(plate(&mut port, true, LOOP).marks == first);
        let off =
            |a: &[crate::Mark], b: &[crate::Mark]| a.iter().zip(b).filter(|(a, b)| a != b).count();
        let last = plate(&mut port, true, LOOP - 0.04).marks;
        // only the twinkling stars may have moved
        assert!(off(&last, &first) < 20, "{}", off(&last, &first));
        for t in [3.25, 7.5, 20.0] {
            let there = plate(&mut port, true, t).marks;
            assert!(off(&there, &first) > 1000, "{t}");
            assert!(plate(&mut port, true, t + LOOP).marks == there, "{t}");
        }
    }

    #[test]
    fn name_stands_from_the_start() {
        let port = Port::new();
        let name = port.logo(true, 0.0).0;
        assert_eq!(name.len(), 902);
        assert_eq!(name, port.logo(true, 9.0).0);
        assert!(
            name.iter()
                .all(|d| d.x.abs() < 131.0 && (0.6..1.3).contains(&d.r))
        );
        assert!(name.iter().any(|d| d.ink == hex(DARK.dot)));
    }
}
