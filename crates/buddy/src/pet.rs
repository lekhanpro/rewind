//! The companions on a grid of flat pixels, as a function of the act and the time in it. The design is `docs/design/buddy/pet.js`; every shape and
//! colour of Hue is from there; what the others have of their own is in `kind`. Only the motion has more frames: things ease in, lean, lag behind and settle, always by whole pixels.

use crate::{Act, Pet};

pub const W: usize = 30;
/// The feet stand on the last row.
pub const H: usize = 22;
pub const FLOOR: i32 = H as i32;

/// 0 is empty; the letters are those of the design.
pub const COLOURS: [[u8; 3]; SHADES] = [
    [0, 0, 0], // nothing
    [0x5e, 0xcf, 0xa0],
    [0x3f, 0xa6, 0x7d],
    [0x8f, 0xe6, 0xc0],
    [0x17, 0x24, 0x1f],
    [0xff, 0x7f, 0x7a],
    [0xff, 0xd1, 0x66],
    [0xff, 0xff, 0xff],
    [0x4a, 0x51, 0x66],
    [0x2f, 0x35, 0x46],
    [0x8f, 0xd0, 0xff],
    [0xb9, 0xa5, 0xf0],
    [0xc9, 0x8d, 0x4f],
    [0xb9, 0xc0, 0xcc], // print in the book
    [0xc9, 0xf0, 0xff], // glass
    [0xc9, 0xce, 0xd9], // steam
    [0xff, 0xe2, 0x9a], // light on the helmet
    [0xff, 0x7f, 0x7a], // the mark: a colour only one of them has
    // Two more coats for the one who can change: violet and sunset, each like the first three.
    [0xa9, 0x8b, 0xf2],
    [0x7d, 0x61, 0xc9],
    [0xcb, 0xb8, 0xff],
    [0xff, 0x9f, 0x5c],
    [0xd6, 0x73, 0x36],
    [0xff, 0xc7, 0x95],
];
pub const SHADES: usize = 24;
pub const HUE: [[u8; 3]; 3] = [COLOURS[1], COLOURS[2], COLOURS[3]];
/// The same for a light terminal, where white things would vanish: paper, bubbles and steam get a little darker.
pub fn colours(who: Pet, light: bool) -> [[u8; 3]; SHADES] {
    let mut c = COLOURS;
    [c[1], c[2], c[3], c[MARK as usize]] = who.coat(light);
    if light {
        c[WHITE as usize] = [0xc6, 0xcb, 0xda];
        c[STEAM as usize] = [0xb0, 0xb6, 0xc6];
    }
    c
}
pub const BODY: u8 = 1;
pub const DARK: u8 = 2;
pub const LIGHT: u8 = 3;
pub const INK: u8 = 4;
pub const RED: u8 = 5;
pub const YELLOW: u8 = 6;
pub const WHITE: u8 = 7;
const GREY: u8 = 8;
pub const SLATE: u8 = 9;
pub const SKY: u8 = 10;
pub const LILAC: u8 = 11;
pub const WOOD: u8 = 12;
pub const PRINT: u8 = 13;
pub const GLASS: u8 = 14;
const STEAM: u8 = 15;
const SHINE: u8 = 16;
pub const MARK: u8 = 17;

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Pixels(pub [u8; W * H]);

impl Pixels {
    pub fn at(&self, x: usize, y: usize) -> u8 {
        self.0[y * W + x]
    }
    pub fn px(&mut self, x: i32, y: i32, c: u8) {
        if (0..W as i32).contains(&x) && (0..FLOOR).contains(&y) {
            self.0[y as usize * W + x as usize] = c;
        }
    }
    pub fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: u8) {
        for j in 0..h {
            for i in 0..w {
                self.px(x + i, y + j, c);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Eyes {
    Open,
    Half,
    Shut,
    Happy,
    Sad,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Legs {
    Stand,
    /// A four-phase step; two legs are half a cycle behind the other two.
    Step(i32),
    /// Off the ground.
    Tucked,
    /// One foot up.
    Tap,
}

/// The curled tail, relative to the left end and the underside of the body. The odd ones are between the four of the design.
const TAILS: [&[(i32, i32)]; 8] = [
    &[
        (7, -1),
        (6, -1),
        (5, -2),
        (4, -3),
        (4, -4),
        (5, -5),
        (6, -5),
        (6, -4),
    ],
    &[
        (7, -1),
        (6, -1),
        (5, -1),
        (4, -2),
        (4, -3),
        (4, -4),
        (5, -5),
        (6, -4),
    ],
    &[
        (7, -1),
        (6, -1),
        (5, -1),
        (4, -2),
        (3, -3),
        (3, -4),
        (4, -5),
        (5, -5),
        (5, -4),
    ],
    &[
        (7, -1),
        (6, 0),
        (5, -1),
        (4, -1),
        (3, -2),
        (3, -3),
        (4, -4),
        (5, -4),
    ],
    &[
        (7, -1),
        (6, 0),
        (5, 0),
        (4, -1),
        (3, -2),
        (3, -3),
        (4, -4),
        (5, -3),
    ],
    &[(7, -1), (6, -1), (5, 0), (4, -1), (3, -2), (4, -3), (5, -3)],
    &[
        (7, -1),
        (6, -1),
        (5, -1),
        (4, -1),
        (4, -2),
        (4, -3),
        (5, -3),
    ],
    &[
        (7, -1),
        (6, -1),
        (5, -1),
        (4, -2),
        (4, -3),
        (5, -4),
        (6, -4),
    ],
];

pub fn round(x: f64) -> i32 {
    (x + 0.5).floor() as i32
}

/// Which of `n`, `f` times a second.
pub fn step(t: f64, f: f64, n: i32) -> i32 {
    ((t * f).floor() as i64).rem_euclid(n as i64) as i32
}

pub fn seq<T: Copy>(t: f64, f: f64, of: &[T]) -> T {
    of[step(t, f, of.len() as i32) as usize]
}

/// 0 to 1 in the time from `a` to `b`, slowing down.
pub fn ease(t: f64, a: f64, b: f64) -> f64 {
    let u = ((t - a) / (b - a)).clamp(0.0, 1.0);
    1.0 - (1.0 - u).powi(3)
}

/// How far a prop still is from its place while it comes in, with one pixel too far on the way.
fn arrive(t: f64, from: i32) -> i32 {
    match t {
        t if t < 0.25 => round(from as f64 * (1.0 - ease(t, 0.0, 0.25))),
        t if t < 0.33 => -from.signum(),
        _ => 0,
    }
}

fn chance(seed: u64, n: i64, salt: u64) -> f64 {
    let mut x = seed
        ^ (n as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ salt.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((x ^ (x >> 31)) >> 11) as f64 / (1u64 << 53) as f64
}

/// A lid going down and up, `u` seconds after it began.
fn lid(u: f64) -> Option<Eyes> {
    match u {
        u if !(0.0..0.17).contains(&u) => None,
        u if (0.042..0.125).contains(&u) => Some(Eyes::Shut),
        _ => Some(Eyes::Half),
    }
}

fn blink(t: f64) -> Option<Eyes> {
    lid(t % 3.25 - 1.3)
        .or_else(|| lid(t % 7.4 - 5.2))
        .or_else(|| lid(t % 7.4 - 5.5))
}

pub struct Pose {
    pub x: i32,
    pub y: i32,
    pub h: i32,
    pub look: i32,
    pub up: i32,
    pub eyes: Eyes,
    pub legs: Legs,
    /// 0 rests, 1 lifted a little, 2 up, 3 half up, 4 up and out, 9 hidden behind a prop.
    pub arms: [i32; 2],
    pub tail: usize,
    /// The body gives way by this much.
    pub squash: i32,
    /// The crest follows late: 1 longer, -1 flat.
    pub crest: i32,
}

pub fn pet(who: Pet, act: Act, t: f64, seed: u64) -> Pixels {
    let mut p = Pixels([0; W * H]);
    let mut q = Pose {
        x: 8,
        y: 11,
        h: 8,
        look: 0,
        up: 0,
        eyes: blink(t).unwrap_or(Eyes::Open),
        legs: Legs::Stand,
        arms: [0, 0],
        tail: 0,
        squash: 0,
        crest: 0,
    };
    let shut = |q: &mut Pose, eyes| q.eyes = if q.eyes == Eyes::Open { eyes } else { q.eyes };
    match act {
        Act::Idle => idle(&mut q, t, seed),
        Act::Walk => {
            let k = step(t, 9.0, 4);
            q.legs = Legs::Step(k);
            bounce(&mut q, k);
            q.look = 1;
            q.tail = seq(t, 6.0, &[0, 1, 2, 1]);
            q.arms = [[1, 0, 0, 0][k as usize], [0, 0, 1, 0][k as usize]];
        }
        Act::Rewind => {
            let k = 3 - step(t, 12.0, 4);
            q.legs = Legs::Step(k);
            bounce(&mut q, k);
            q.look = -1;
            q.tail = step(t, 14.0, 8) as usize;
        }
        Act::Wave => {
            match t {
                t if t < 0.09 => q.squash = 1,
                t if t < 0.26 => (q.y, q.legs, q.crest) = (9, Legs::Tucked, 0),
                t if t < 0.34 => (q.y, q.legs, q.crest) = (10, Legs::Tucked, 1),
                t if t < 0.42 => (q.squash, q.crest) = (1, 1),
                _ => {}
            }
            q.arms[1] = match t {
                t if t < 0.09 => 0,
                t if t < 0.17 => 1,
                t if t < 0.25 => 3,
                t if t > 2.45 => 1,
                t if t > 2.35 => 3,
                _ => seq(t, 13.0, &[2, 4, 3, 4]),
            };
            if (0.42..2.0).contains(&t) {
                q.eyes = Eyes::Happy;
            }
            q.tail = seq(t, 7.0, &[0, 1, 2, 1]);
        }
        Act::Think => {
            (q.look, q.up) = if (2.6..3.3).contains(&(t % 8.0)) {
                (0, 1)
            } else {
                (1, 1)
            };
            q.tail = seq(t, 8.0, &[0, 0, 0, 0, 1, 2, 2, 2, 2, 1]);
        }
        Act::Read => {
            q.look = seq(t, 5.0, &[-1, -1, 0, 0, 1, 1, 1, 0]);
            q.up = -1;
            q.arms = [9, 9];
        }
        Act::Type => {
            q.look = seq(t, 1.2, &[0, 0, 1, 0, -1, 0]);
            q.up = -1;
            q.arms = [9, 9];
            // The return key gets the whole body.
            (q.squash, q.crest) = match t % 3.0 {
                u if (2.62..2.70).contains(&u) => (0, 1),
                u if (2.70..2.84).contains(&u) => (1, 0),
                _ => (0, 0),
            };
        }
        Act::Run => {
            let k = step(t, 10.0, 4);
            (q.y, q.crest) = [(11, 0), (10, -1), (10, 0), (11, 1)][k as usize];
            q.x += seq(t, 2.5, &[0, 1, 0, -1]);
            q.legs = Legs::Step(k);
            q.eyes = Eyes::Happy;
            q.tail = seq(t, 10.0, &[0, 1, 2, 1]);
            if t < 0.2 {
                q.eyes = Eyes::Open;
            }
        }
        Act::Test => {
            let s = (t * 2.4).sin();
            q.look = if s < -0.55 { 0 } else { 1 };
            q.tail = seq(t, 5.0, &[0, 0, 0, 1, 2, 2, 2, 1]);
        }
        Act::Pass => {
            // Three jumps, each lower, then it stands there and beams.
            let (u, high) = match t {
                t if t < 0.66 => (t / 0.66, 5.0),
                t if t < 1.26 => ((t - 0.66) / 0.6, 4.0),
                t if t < 1.76 => ((t - 1.26) / 0.5, 2.0),
                _ => (0.0, 0.0),
            };
            if high > 0.0 {
                let v = ((u - 0.14) / 0.74).clamp(0.0, 1.0);
                let up = round((v * std::f64::consts::PI).sin() * high);
                q.y -= up;
                q.squash = i32::from(!(0.14..0.9).contains(&u));
                q.legs = if up > 1 { Legs::Tucked } else { Legs::Stand };
                q.crest = if (0.14..0.3).contains(&u) {
                    -1
                } else {
                    i32::from((0.62..0.95).contains(&u))
                };
            }
            q.arms = match t {
                t if t < 0.09 => [1, 1],
                t if t > 3.5 => [1, 1],
                _ => [
                    seq(t, 12.0, &[2, 4, 3, 4]),
                    seq(t + 0.08, 12.0, &[2, 4, 3, 4]),
                ],
            };
            q.eyes = Eyes::Happy;
            q.tail = seq(t, 12.0, &[0, 1, 2, 1]);
        }
        Act::Fail => {
            q.eyes = Eyes::Sad;
            (q.squash, q.crest) = match t {
                t if t < 0.1 => (0, 0),
                t if t < 0.3 => (1, 1),
                t if t < 0.8 => (2, 0),
                _ => (1, 0),
            };
            q.look = match t % 3.4 {
                u if (1.0..1.4).contains(&u) || (1.9..2.2).contains(&u) => -1,
                u if (1.5..1.8).contains(&u) => 1,
                _ => 0,
            };
            q.tail = if t < 0.2 { 7 } else { 6 };
        }
        Act::Sleep => {
            q.eyes = Eyes::Shut;
            q.squash = seq(t, 2.4, &[1, 1, 2, 2, 2, 1]);
            q.arms = [9, 9];
        }
        Act::Ask => {
            q.arms[1] = 9;
            // Three taps with the foot, then patience.
            let u = t % 3.0;
            if t < 18.0 && (0.6..1.6).contains(&u) && step(u, 6.0, 2) == 0 {
                q.legs = Legs::Tap;
            }
            q.look = if (2.0..2.7).contains(&u) && t < 18.0 {
                1
            } else {
                0
            };
        }
        Act::Trick => {}
        Act::Love => {
            // Leans into the hand, and hops once.
            q.eyes = Eyes::Happy;
            (q.y, q.legs, q.crest) = match t {
                t if (0.9..1.08).contains(&t) => (9, Legs::Tucked, 0),
                t if (1.08..1.16).contains(&t) => (10, Legs::Tucked, 1),
                _ => (11, Legs::Stand, 0),
            };
            q.squash = match t {
                t if t < 0.8 => seq(t, 5.0, &[1, 1, 0, 0]),
                t if (1.16..1.26).contains(&t) => 1,
                _ => 0,
            };
            q.tail = seq(t, 11.0, &[0, 1, 2, 1, 0, 5, 4, 5]);
        }
        Act::Bug => {
            q.look = 1;
            match t {
                t if t < 0.95 => q.up = 1,
                t if t < 1.12 => (q.squash, q.crest) = (1, 1),
                t if t < 1.42 => q.crest = -1,
                t if t < 1.55 => (q.squash, q.eyes) = (1, Eyes::Shut),
                _ => {
                    q.look = 0;
                    q.eyes = Eyes::Happy;
                    q.squash = i32::from((1.75..1.88).contains(&t));
                }
            }
            q.tail = if t > 1.55 {
                seq(t, 9.0, &[0, 1, 2, 1])
            } else {
                0
            };
        }
        Act::Block => {
            q.eyes = Eyes::Sad;
            q.look = match t {
                t if (0.7..0.9).contains(&t) || (1.1..1.3).contains(&t) => -1,
                t if (0.9..1.1).contains(&t) || (1.3..1.5).contains(&t) => 1,
                _ => 0,
            };
            q.squash = i32::from((0.25..0.36).contains(&t));
            q.arms[1] = 9;
        }
        Act::Coffee => {
            q.arms[1] = 9;
            let u = t % 2.6;
            if (1.15..2.0).contains(&u) {
                shut(&mut q, Eyes::Shut);
            } else if (2.1..2.6).contains(&u) {
                q.eyes = Eyes::Happy;
            }
            q.crest = i32::from((1.15..1.25).contains(&u));
            q.tail = seq(t, 5.0, &[0, 0, 0, 0, 0, 0, 1, 2, 2, 1]);
        }
    }
    if t < 0.085
        && !matches!(
            act,
            Act::Idle | Act::Sleep | Act::Fail | Act::Wave | Act::Pass | Act::Love | Act::Trick
        )
    {
        q.squash = q.squash.max(1);
        shut(&mut q, Eyes::Half);
    }
    if act == Act::Trick {
        who.moves(t, &mut q);
        who.before(&mut p, t);
    }
    body(&mut p, who, &mut q);
    props(&mut p, who, act, t, &q);
    if act == Act::Trick {
        who.after(&mut p, t, &q);
    }
    p
}

/// Up when the legs pass each other. The crest arrives a moment later.
fn bounce(q: &mut Pose, k: i32) {
    q.y -= k % 2;
    q.crest = if k % 2 == 1 { -1 } else { 0 };
}

/// Nearly always still. Every few seconds one small thing, so that it is alive and costs nothing.
fn idle(q: &mut Pose, t: f64, seed: u64) {
    const SLOT: f64 = 3.6;
    let n = (t / SLOT).floor() as i64;
    let u = t - n as f64 * SLOT - 0.4 - chance(seed, n, 1) * 1.7;
    q.eyes = Eyes::Open;
    if u < 0.0 {
        return;
    }
    let breath = |u: f64| {
        (
            i32::from((0.0..0.5).contains(&u)),
            i32::from((0.0..0.08).contains(&u)) - i32::from((0.5..0.58).contains(&u)),
        )
    };
    let what = (chance(seed, n, 2) * 10.0) as i32;
    match what {
        0..=2 => {
            q.eyes = lid(u).unwrap_or(Eyes::Open);
            (q.squash, q.crest) = breath(u - 0.1);
        }
        3 => q.eyes = lid(u).or_else(|| lid(u - 0.25)).unwrap_or(Eyes::Open),
        4 | 5 => {
            // A glance, with a blink on the way there.
            let side = if what == 4 { 1 } else { -1 };
            q.eyes = lid(u).unwrap_or(Eyes::Open);
            q.look = if (0.085..1.1).contains(&u) { side } else { 0 };
        }
        6 | 7 => {
            q.tail = if u < 1.0 {
                seq(u, 12.0, &[0, 1, 2, 3, 4, 3, 2, 1, 2, 3, 2, 1])
            } else {
                0
            };
            q.eyes = lid(u - 0.4).unwrap_or(Eyes::Open);
        }
        _ => {
            (q.squash, q.crest) = breath(u);
            q.eyes = lid(u - 0.75).unwrap_or(Eyes::Open);
        }
    }
}

/// The curled tail of a chameleon.
pub fn tail(p: &mut Pixels, q: &Pose) {
    for &(a, b) in TAILS[q.tail % TAILS.len()] {
        p.px(a + q.x - 8, q.y + q.h + b, DARK);
    }
}

pub fn legs(p: &mut Pixels, q: &Pose, colour: u8, paw: u8) {
    let (x, under) = (q.x, q.y + q.h);
    for (i, lx) in [1, 4, 9, 12].into_iter().enumerate() {
        let (mut dx, mut lift) = (0, 0);
        match q.legs {
            Legs::Step(k) => {
                (dx, lift) =
                    [(1, 0), (0, 0), (-1, 0), (0, 1)][((k + 2 * (i as i32 % 2)) % 4) as usize]
            }
            Legs::Tap if i == 3 => lift = 1,
            _ => {}
        }
        let len = if q.legs == Legs::Tucked {
            1
        } else {
            (FLOOR - under - lift).max(1)
        };
        p.rect(x + lx + dx, under, 2, len, colour);
        p.rect(x + lx + dx, under + len - 1, 2, 1, paw);
    }
}

fn body(p: &mut Pixels, who: Pet, q: &mut Pose) {
    q.y += q.squash;
    q.h -= q.squash;
    let (x, y) = (q.x, q.y);
    who.behind(p, q);
    who.trunk(p, q);
    for (side, arm) in [(-1, q.arms[0]), (1, q.arms[1])] {
        let ax = if side < 0 { x - 2 } else { x + 15 };
        let hand = |p: &mut Pixels, up, dx, dy| {
            p.rect(ax, y + up, 2, 2, BODY);
            p.rect(ax + side * dx, y + dy, 2, 2, BODY);
        };
        match arm {
            0 => p.rect(ax, y + 4, 2, 2, BODY),
            1 => p.rect(ax, y + 3, 2, 2, BODY),
            2 => hand(p, 2, 1, 0),
            3 => hand(p, 3, 1, 1),
            4 => hand(p, 2, 2, 1),
            _ => {}
        }
    }
    who.face(p, q);
    let ey = y + 2 - q.up;
    for (i, ex) in [x + 3 + q.look, x + 10 + q.look].into_iter().enumerate() {
        match q.eyes {
            Eyes::Open => p.rect(ex, ey, 2, 3, INK),
            Eyes::Half => p.rect(ex, ey + 1, 2, 2, INK),
            Eyes::Shut => p.rect(ex, ey + 1, 2, 1, INK),
            Eyes::Happy => {
                p.rect(ex, ey, 2, 1, INK);
                p.px(ex - 1, ey + 1, INK);
                p.px(ex + 2, ey + 1, INK);
            }
            Eyes::Sad => {
                p.rect(ex, ey + 1, 2, 2, INK);
                let (outer, inner) = if i == 0 { (ex, ex + 1) } else { (ex + 1, ex) };
                p.px(outer, ey - 1, INK);
                p.px(inner, ey - 2, INK);
            }
        }
    }
}

fn props(p: &mut Pixels, who: Pet, act: Act, t: f64, q: &Pose) {
    let (x, y) = (q.x, q.y);
    // Where the top would be if it stood still: things it does not wear do not jump with it.
    let still = 11;
    match act {
        Act::Type => {
            let d = arrive(t, 11);
            let top = still + 5 + d;
            p.rect(9, top, 13, 6, SLATE);
            p.rect(9, top, 13, 1, GREY);
            p.rect(15, top + 2, 1, 2, LIGHT);
            p.px(14, top + 3, LIGHT);
            p.px(16, top + 2, LIGHT);
            p.rect(8, FLOOR - 1 + d, 15, 1, GREY);
            // Not a metronome: short runs, both hands, a breath, then return.
            const LEFT: &[u8] = b"010100101000101001001010010100001100";
            const RIGHT: &[u8] = b"001010010100010100100101001010000110";
            let k = step(t, 12.0, 36) as usize;
            let up = |s: &[u8]| i32::from(s[k] - b'0') * 2;
            p.rect(7, FLOOR - 3 - up(LEFT) / 2 + d.max(0), 3, 2, BODY);
            p.rect(21, FLOOR - 3 - up(RIGHT) / 2 + d.max(0), 3, 2, BODY);
        }
        Act::Read => {
            let d = arrive(t, 11);
            let top = still + 5 + d;
            p.rect(8, top, 7, 6, WHITE);
            p.rect(16, top, 7, 6, WHITE);
            p.rect(15, top, 1, 6, WOOD);
            p.rect(8, FLOOR - 1 + d, 15, 1, RED);
            let page = step(t, 1.0 / 3.2, 2);
            for row in [1, 3] {
                for lx in [9, 17] {
                    let short = (lx == 9) == (row == 1 + 2 * page);
                    p.rect(lx, top + row, if short { 4 } else { 5 }, 1, PRINT);
                }
            }
            let turn = t % 3.2 - 2.95;
            if turn >= 0.0 {
                let k = (turn * 20.0) as usize;
                let (lx, w) = [(20, 3), (17, 3), (14, 2), (11, 3), (8, 3)][k.min(4)];
                p.rect(lx, top - 1, w, 6, WHITE);
                p.rect(if k < 3 { lx } else { lx + w - 1 }, top - 1, 1, 6, PRINT);
            }
            // The glasses drop onto the nose.
            let ey = y + 2 - q.up - (6 - (t * 30.0) as i32).max(0);
            let ex = [x + 3 + q.look, x + 10 + q.look];
            for e in ex {
                p.rect(e, ey - 1, 2, 1, YELLOW);
                p.rect(e, ey + 3, 2, 1, YELLOW);
                p.rect(e - 1, ey, 1, 3, YELLOW);
                p.rect(e + 2, ey, 1, 3, YELLOW);
            }
            p.rect(ex[0] + 3, ey + 1, ex[1] - ex[0] - 4, 1, YELLOW);
            p.rect(6, FLOOR - 4 + d.max(0), 2, 2, BODY);
            p.rect(23, FLOOR - 4 + d.max(0), 2, 2, BODY);
        }
        Act::Think => {
            let u = t % 2.4;
            for (i, (bx, by, size)) in [(24, still - 3, 1), (25, still - 6, 2), (27, still - 10, 3)]
                .into_iter()
                .enumerate()
            {
                let born = 0.4 * (i + 1) as f64;
                if (born..2.25).contains(&u) {
                    // It swells: one pixel, then the next size, from its lower left.
                    let s = size.min(1 + ((u - born) * 14.0) as i32);
                    p.rect(bx, by + size - s, s, s, WHITE);
                }
            }
            if u >= 2.25 {
                for (a, b) in [
                    (27, still - 10),
                    (29, still - 10),
                    (27, still - 8),
                    (29, still - 8),
                ] {
                    p.px(a, b, WHITE);
                }
            }
        }
        Act::Test => {
            let gx = 22 + round((t * 2.4).sin() * 2.0);
            let gy = still + 1 + arrive(t, 10) + i32::from((t * 4.8).sin() > 0.8);
            p.rect(gx, gy, 5, 1, YELLOW);
            p.rect(gx, gy + 6, 5, 1, YELLOW);
            p.rect(gx - 1, gy + 1, 1, 5, YELLOW);
            p.rect(gx + 5, gy + 1, 1, 5, YELLOW);
            p.rect(gx, gy + 1, 5, 5, GLASS);
            p.rect(gx + 1, gy + 2, 2, 1, WHITE);
            p.px(gx + 1, gy + 3, WHITE);
            p.rect(gx + 2, gy + 7, 1, 3, WOOD);
            p.rect(gx + 1, gy + 8, 2, 2, BODY);
        }
        Act::Run => {
            let y = y + arrive(t, -9);
            p.rect(x + 1, y - 1, 13, 1, GREY);
            p.rect(x - 1, y, 2, 1, GREY);
            p.rect(x + 14, y, 2, 1, GREY);
            p.rect(x - 2, y + 1, 2, 4, RED);
            p.rect(x + 15, y + 1, 2, 4, RED);
            for i in 0..2 {
                let age = t - 0.3 - i as f64 * 0.62;
                if age >= 0.0 {
                    let u = age * 0.8 % 1.0;
                    let nx = 25 + i * 2 + round((u * 6.0).sin());
                    let ny = round(8.0 - u * 8.0);
                    p.rect(nx, ny, 1, 3, YELLOW);
                    p.px(nx - 1, ny + 2, YELLOW);
                    p.px(nx + 1, ny, YELLOW);
                }
            }
        }
        Act::Coffee => {
            let u = t % 2.6;
            let lift = round(3.0 * (ease(u, 0.95, 1.2) - ease(u, 2.0, 2.25)));
            let cy = still + 4 - lift + arrive(t, 8);
            if lift == 0 {
                let s = step(t, 4.0, 3);
                for i in 0..2 {
                    p.px(22 + i * 2 + step(t, 2.0, 2), still + 1 - s + i, STEAM);
                }
            }
            p.rect(22, cy, 4, 4, WHITE);
            p.rect(26, cy + 1, 1, 2, WHITE);
            p.rect(22, cy, 4, 1, WOOD);
            p.rect(21, cy + 1, 2, 2, BODY);
        }
        Act::Pass => {
            for i in 0..22 {
                let age = t - 0.2 - i as f64 * 0.075;
                let x0 = (i as f64 * 7.3 + 3.0) % W as f64;
                let y0 = age * (9.0 + (i % 3) as f64 * 1.5);
                if age < 0.0 {
                    continue;
                }
                let (cx, cy) = (round(x0 + (age * 4.0 + i as f64).sin()), round(y0) - 1);
                if (0..W as i32).contains(&cx)
                    && (0..FLOOR).contains(&cy)
                    && p.at(cx as usize, cy as usize) == 0
                {
                    p.px(cx, cy, [YELLOW, RED, SKY, LILAC][i % 4]);
                }
            }
        }
        Act::Fail => {
            let u = (t - 0.7) % 1.5;
            if t > 0.7 && u < 0.75 {
                let ty = y - 1 + round(u * u * 14.0);
                p.rect(24, ty, 1, 2, SKY);
                p.px(24, ty - 1, WHITE);
            } else if t > 0.7 && u < 0.92 {
                p.px(23, FLOOR - 2, SKY);
                p.px(25, FLOOR - 2, SKY);
            }
        }
        Act::Sleep => {
            // The hat comes down over it; the bobble breathes a little late.
            let y = y + arrive(t, -10);
            let late = seq(t - 0.2, 2.4, &[1, 1, 2, 2, 2, 1]) - q.squash;
            p.rect(x + 2, y - 1, 11, 1, WHITE);
            p.rect(x + 4, y - 3, 8, 2, LILAC);
            p.rect(x + 7, y - 4, 7, 2, LILAC);
            p.rect(x + 13, y - 4 + late, 2, 2, WHITE);
            for i in 0..2 {
                let age = t - 0.8 - i as f64 * 1.45;
                if age >= 0.0 {
                    let u = age * 0.35 % 1.0;
                    let (zx, zy, z) = (
                        round(24.0 + u * 4.0),
                        round(9.0 - u * 9.0),
                        if u > 0.5 { 3 } else { 2 },
                    );
                    for k in 0..=z {
                        p.px(zx + k, zy, WHITE);
                        p.px(zx + z - k, zy + k, WHITE);
                        p.px(zx + k, zy + z, WHITE);
                    }
                }
            }
        }
        Act::Ask => {
            let d = arrive(t, 16);
            let y = still + d;
            p.rect(22, y - 5, 8, 7, WHITE);
            p.rect(25, y + 2, 1, 7, WOOD);
            p.rect(24, y + 5, 2, 2, BODY);
            p.rect(25, y - 4, 2, 1, RED);
            p.px(27, y - 3, RED);
            p.px(26, y - 2, RED);
            p.px(26, y, RED);
        }
        Act::Love => {
            for i in 0..4 {
                let age = t - 0.15 - f64::from(i) * 0.42;
                if (0.0..1.15).contains(&age) {
                    let hx = [23, 2, 25, 5][i as usize] + round((age * 5.0).sin());
                    let hy = round(9.0 - age * 9.0);
                    p.px(hx, hy, RED);
                    p.px(hx + 2, hy, RED);
                    p.rect(hx, hy + 1, 3, 1, RED);
                    p.px(hx + 1, hy + 2, RED);
                }
            }
        }
        Act::Bug => {
            // Only a chameleon has such a tongue. The others stretch out a paw.
            let reaching = if who == Pet::Hue { RED } else { BODY };
            let mouth = (x + 14, still + 5);
            // Comes in from the right, loops, and dips once too low.
            let in_ = ease(t, 0.0, 0.5);
            let (mut bx, mut by) = (
                round(32.0 - 5.0 * in_ + (t * 9.0).sin() * (1.0 - ease(t, 0.7, 1.0))),
                round(5.0 + (t * 7.0).sin() * 1.6 + 3.0 * ease(t, 0.75, 1.05)),
            );
            let reach = match t {
                t if t < 1.12 => 0.0,
                t if t < 1.22 => (t - 1.08) / 0.14,
                t if t < 1.27 => 1.0,
                t => (1.0 - (t - 1.27) / 0.14).max(0.0),
            };
            let (tx, ty) = (27 - mouth.0, 9 - mouth.1);
            if reach > 0.0 {
                let n = 8;
                let far = (reach * n as f64).ceil() as i32;
                for i in 0..=far {
                    p.px(
                        mouth.0 + round((tx * i) as f64 / n as f64),
                        mouth.1 + round((ty * i) as f64 / n as f64),
                        reaching,
                    );
                }
                if t >= 1.22 {
                    bx = mouth.0 + round(tx as f64 * reach);
                    by = mouth.1 - 1 + round(ty as f64 * reach);
                }
            }
            if t < 1.38 {
                p.rect(bx, by, 2, 2, YELLOW);
                let flap = if t < 1.22 { step(t, 14.0, 2) } else { 1 };
                p.px(bx - 1, by - 1 + flap, WHITE);
                p.px(bx + 2, by - 1 + flap, WHITE);
            }
        }
        Act::Block => {
            let hat = y + arrive(t, -10);
            p.rect(x + 2, hat - 3, 11, 3, YELLOW);
            p.rect(x, hat - 1, 15, 1, YELLOW);
            p.rect(x + 6, hat - 4, 3, 4, SHINE);
            // Held up twice.
            let y = still + arrive(t, 12)
                - 2 * i32::from((0.75..1.05).contains(&t) || (1.25..1.55).contains(&t));
            p.rect(26, y + 6, 1, FLOOR - y - 6, WOOD);
            p.rect(24, y + 1, 5, 5, RED);
            p.rect(25, y + 3, 3, 1, WHITE);
            p.rect(24, y + 5, 2, 2, BODY);
        }
        Act::Idle | Act::Walk | Act::Wave | Act::Rewind | Act::Trick => {}
    }
}
