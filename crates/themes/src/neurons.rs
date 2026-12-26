//! The first neural network: a Purkinje neuron as Santiago Ramon y Cajal drew it. Signals run home along its branches until the
//! cell fires, the light runs out to every tip, and all of it runs back again. The original is docs/design/themes/neurons.html;
//! names and order of the drawing follow it.
//!
//! The drawing is understood as a tree once, when the theme is made: how wide every stroke is, the road home from every point,
//! which tip it leads to. A frame only asks how far the clock has come.

use crate::kit::{hex, unpack};
use crate::{H, Logo, LogoDot, Look, Plate, Rgb, Shape, Theme, W};
use std::collections::HashSet;

/// Pixels of the drawing a cell, each way.
const Z: usize = 4;
const MW: usize = W * Z;
const MH: usize = H * Z;
const NN: usize = MW * MH;
const N: usize = W * H;
const LOOP: f64 = 29.0;
/// Cells a signal runs in one whole T.
const SPEED: f64 = 290.0;
/// The moment the cell fires.
const FIRE: f64 = 0.29;
/// The two cell bodies, in pixels of the drawing.
const SOMA: (usize, usize) = (368, 342);
const NEXT: (usize, usize) = (650, 352);
/// The front needs this long to cross to the second cell.
const LAG: f64 = 104.0;
const NONE: u32 = u32::MAX;
const NBR: [(i32, i32, i32); 8] = [
    (1, 0, 10),
    (-1, 0, 10),
    (0, 1, 10),
    (0, -1, 10),
    (1, 1, 14),
    (1, -1, 14),
    (-1, 1, 14),
    (-1, -1, 14),
];
#[rustfmt::skip]
const BAY: [u8; 64] = [
    0,32,8,40,2,34,10,42, 48,16,56,24,50,18,58,26, 12,44,4,36,14,46,6,38, 60,28,52,20,62,30,54,22,
    3,35,11,43,1,33,9,41, 51,19,59,27,49,17,57,25, 15,47,7,39,13,45,5,37, 63,31,55,23,61,29,53,21,
];
const RS: [f32; 6] = [0.0, 0.15, 0.24, 0.33, 0.42, 0.50];
/// Pixels of the page between two dots of the name, and their four sizes in that unit.
const LP: f64 = 2.6;
const LR: [f64; 4] = [0.25, 0.34, 0.43, 0.51];

/// `bg`: the glass slide around the cell; `cold`: a branch at rest; `warm`: one that has been woken; `fire`: the signal itself.
struct Tones {
    ground: u32,
    bg: &'static [u32],
    cold: &'static [u32],
    warm: &'static [u32],
    fire: &'static [u32],
}

const DARK: Tones = Tones {
    ground: 0x0a0d16,
    bg: &[
        0x111726, 0x162034, 0x1c2941, 0x28304b, 0x393449, 0x4d3b43, 0x66483d, 0x7f5839,
    ],
    cold: &[0x2a3c64, 0x3d5988, 0x5a80ad, 0x88aecb, 0xc6dbe0],
    warm: &[0x643a30, 0x96573a, 0xc97c40, 0xeeb060, 0xfcdfa4],
    fire: &[0xffb984, 0xffe3bd, 0xfffaf0],
};
const LIGHT: Tones = Tones {
    ground: 0xf0e5cf,
    bg: &[0xeadec5, 0xe6d5b7, 0xe2cba8, 0xe0be9b, 0xdfb08c, 0xdca07b],
    cold: &[0xbfa681, 0xa38666, 0x866a50, 0x6a503d, 0x513b2f, 0x3a2a24],
    warm: &[0xa69c9c, 0x7d7480, 0x575466, 0x3c3c50, 0x282a3c, 0x191b2a],
    fire: &[0xdd7a52, 0xc4452a, 0x96201a],
};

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
    let (i, j) = (i as i32, j as i32);
    let (u, v) = (f * f * (3.0 - 2.0 * f), g * g * (3.0 - 2.0 * g));
    let (a, b, c, d) = (
        hash(i, j),
        hash(i + 1, j),
        hash(i, j + 1),
        hash(i + 1, j + 1),
    );
    a + (b - a) * u + (c - a) * v + (a - b - c + d) * u * v
}

/// The middle of the sheet lies a little out of focus: there the name and the words will stand.
fn quiet(x: f64, y: f64) -> f64 {
    1.0 - sm(0.50, 1.15, ((x - 100.0) / 47.0).hypot((y - 44.0) / 25.0))
}

/// Signals run for thirteen seconds, rest, and run back along the same branches.
fn clock(t: f64) -> f64 {
    let ramp = |x: f64| {
        let (x, e) = (cl(x), 0.16);
        let k = 1.0 / (1.0 - e);
        if x < e {
            k * x * x / (2.0 * e)
        } else if x > 1.0 - e {
            1.0 - k * (1.0 - x) * (1.0 - x) / (2.0 * e)
        } else {
            k * (x - e / 2.0)
        }
    };
    let t = t.rem_euclid(LOOP);
    if t < 0.5 {
        0.0
    } else if t < 13.5 {
        ramp((t - 0.5) / 13.0)
    } else if t < 15.5 {
        1.0
    } else if t < 28.5 {
        1.0 - ramp((t - 15.5) / 13.0)
    } else {
        0.0
    }
}

/// The cell of the picture that holds a pixel of the drawing.
fn cell(i: usize) -> usize {
    (i / MW / Z) * W + (i % MW) / Z
}

/// The neighbour of `i`, if it is still on the sheet.
fn beside(i: usize, a: i32, b: i32) -> Option<usize> {
    let (x, y) = ((i % MW) as i32 + a, (i / MW) as i32 + b);
    (x >= 0 && y >= 0 && x < MW as i32 && y < MH as i32).then(|| y as usize * MW + x as usize)
}

/// `i + d`, if the sheet has such a pixel; past the end of a row it goes on in the next, as in the page.
fn along(i: usize, d: i32) -> Option<usize> {
    let j = i as i32 + d;
    (0..NN as i32).contains(&j).then_some(j as usize)
}

/// A piece of a twig that is not there from the beginning.
struct Grow {
    cell: usize,
    /// How much branch still follows.
    end: f64,
    /// How much of the tip is missing at first, and when it comes.
    reach: f64,
    late: f64,
    /// How much of it is never drawn.
    calm: f64,
}

struct Pulse {
    /// Points on the road home: x and y in cells, length of the road up to here, half width.
    road: Vec<[f32; 4]>,
    /// All of the road.
    l: f64,
    /// When it comes home, and how fast it runs.
    a: f64,
    v: f64,
    w: f64,
    /// It belongs to the second cell, or sets out after the first has fired.
    two: bool,
}

/// What a frame needs to know of the drawing. The lists are per cell.
struct Tree {
    /// Ink that is always there.
    cover: Vec<f32>,
    /// Pixels of ink that count.
    n: Vec<f32>,
    /// Half width of the stroke, way to the body, share of the great limbs, how near the middle of the stroke.
    cr: Vec<f32>,
    cd: Vec<f32>,
    limb: Vec<f32>,
    ce: Vec<f32>,
    skip: Vec<bool>,
    road: Vec<bool>,
    grow: Vec<Grow>,
    pulse: Vec<Pulse>,
    /// The longest way to the body.
    dmax: f64,
}

/// Half width of every stroke, by a two-pass chamfer; then the width carried out to the edge of the stroke.
fn widths(mask: &[bool]) -> (Vec<f32>, Vec<f32>) {
    let mut d: Vec<f32> = mask.iter().map(|&m| if m { 1e6 } else { 0.0 }).collect();
    let pass = |d: &mut [f32], i: usize, near: [(i32, i32, f64); 4]| {
        if d[i] != 0.0 {
            d[i] = near.iter().fold(d[i] as f64, |m, &(a, b, far)| {
                m.min(beside(i, a, b).map_or(1e6, |j| d[j] as f64) + far)
            }) as f32;
        }
    };
    for i in 0..NN {
        pass(
            &mut d,
            i,
            [(-1, 0, 1.0), (0, -1, 1.0), (-1, -1, 1.41), (1, -1, 1.41)],
        );
    }
    for i in (0..NN).rev() {
        pass(
            &mut d,
            i,
            [(1, 0, 1.0), (0, 1, 1.0), (1, 1, 1.41), (-1, 1, 1.41)],
        );
    }
    let core = d.clone();
    for (i, &r) in core.iter().enumerate() {
        if r < 2.0 {
            continue;
        }
        let (reach, rr) = (r.ceil() as usize, r as f64 * r as f64);
        let (x, y) = (i % MW, i / MW);
        for v in y.saturating_sub(reach)..=(y + reach).min(MH - 1) {
            let b = v.abs_diff(y);
            let left = rr - (b * b) as f64;
            if left < 0.0 {
                continue;
            }
            let a = left.sqrt() as usize;
            let row = v * MW + x.saturating_sub(a)..=v * MW + (x + a).min(MW - 1);
            for d in &mut d[row] {
                // paper stays at 0
                *d = if *d > 0.0 && *d < r { r } else { *d };
            }
        }
    }
    (d, core)
}

/// One drawing, understood. The lists are per pixel.
struct Trace {
    mask: Vec<bool>,
    /// Half width of the stroke, the same up to its edge, and as measured.
    rad: Vec<f32>,
    core: Vec<f32>,
    /// The way to the body, and the next pixel on it.
    dist: Vec<i32>,
    par: Vec<u32>,
    /// Ink, nearest to the body first.
    order: Vec<usize>,
    /// How much branch still follows, and the tip it leads to.
    end: Vec<f32>,
    tip: Vec<u32>,
}

impl Trace {
    fn new(mask: Vec<bool>, soma: (usize, usize)) -> Self {
        let (rad, core) = widths(&mask);
        // the way home: the shortest road through the ink from every point to the cell body. Paper may be crossed, at a price,
        // so that every broken twig still belongs to the tree
        let (mut dist, mut par) = (vec![1i32 << 30; NN], vec![NONE; NN]);
        let start = soma.1 * MW + soma.0;
        dist[start] = 0;
        // a step costs less than there are buckets, so they can be used in turns
        const TURN: usize = 256;
        let mut at: Vec<Vec<u32>> = vec![vec![]; TURN];
        at[0].push(start as u32);
        let ink = mask.iter().filter(|&&m| m).count();
        let mut order = Vec::with_capacity(ink);
        // straight and slanting steps onto a pixel; 0 where there is no way
        let cost: Vec<[u8; 2]> = (0..NN)
            .map(|j| {
                if !mask[j] {
                    let (u, v) = ((j % MW).abs_diff(soma.0), (j / MW).abs_diff(soma.1));
                    let free = u * u + v * v >= 81;
                    return if free { [140, 196] } else { [0, 0] };
                }
                // a stout branch carries the signal faster than a thin one, as in life; so the road keeps to the great limbs
                let (r, k) = (rad[j] as f64, core[j] as f64);
                let slow = 1.9 - 0.9 * sm(1.8, 4.2, r);
                let aside = if k < r - 1.0 { (r - k) * 1.5 } else { 0.0 };
                [10.0, 14.0].map(|c| (c * slow + aside) as u8)
            })
            .collect();
        let mut now = 0;
        // the rest is paper that leads nowhere
        while order.len() < ink {
            let mut here = std::mem::take(&mut at[now as usize % TURN]);
            for i in here.drain(..) {
                let i = i as usize;
                if dist[i] != now {
                    continue;
                }
                if mask[i] {
                    order.push(i);
                }
                for (a, b, c) in NBR {
                    let Some(j) = beside(i, a, b) else { continue };
                    let w = cost[j][(c == 14) as usize] as i32;
                    if w > 0 && now + w < dist[j] {
                        dist[j] = now + w;
                        par[j] = i as u32;
                        at[(now + w) as usize % TURN].push(j as u32);
                    }
                }
            }
            at[now as usize % TURN] = here;
            now += 1;
        }

        // from the tips inward: how much branch still follows each point, and which tip it leads to
        let mut end = vec![0f32; NN];
        let mut tip: Vec<u32> = (0..NN as u32).collect();
        for &i in order.iter().rev() {
            if par[i] == NONE {
                continue;
            }
            let p = par[i] as usize;
            let step = i.abs_diff(p);
            let g = if !mask[p] || step == 1 || step == MW {
                1.0
            } else {
                1.41
            };
            if end[i] as f64 + g > end[p] as f64 {
                end[p] = (end[i] as f64 + g) as f32;
                tip[p] = tip[i];
            }
        }
        // the flanks of a stroke follow its middle
        let (mut end2, mut tip2) = (end.clone(), tip.clone());
        for &i in &order {
            let (mut e, mut t) = (end[i], tip[i]);
            let (x, y) = (i % MW, i / MW);
            for v in y.saturating_sub(2)..=(y + 2).min(MH - 1) {
                for j in v * MW + x.saturating_sub(2)..=v * MW + (x + 2).min(MW - 1) {
                    if end[j] > e && mask[j] && (dist[j] - dist[i]).abs() < 70 {
                        (e, t) = (end[j], tip[j]);
                    }
                }
            }
            (end2[i], tip2[i]) = (e, t);
        }
        Trace {
            mask,
            rad,
            core,
            dist,
            par,
            order,
            end: end2,
            tip: tip2,
        }
    }
}

impl Tree {
    fn new() -> Self {
        Tree {
            cover: vec![0.0; N],
            n: vec![0.0; N],
            cr: vec![0.0; N],
            cd: vec![0.0; N],
            limb: vec![0.0; N],
            ce: vec![0.0; N],
            skip: vec![false; N],
            road: vec![false; N],
            grow: vec![],
            pulse: vec![],
            dmax: 0.0,
        }
    }

    /// Adds a cell. `first` for the great one, the other is its neighbour.
    fn learn(&mut self, drawing: &Trace, first: bool) {
        let Trace {
            mask,
            rad,
            core,
            dist,
            par,
            order,
            end,
            tip,
        } = drawing;
        let home = |i: usize| (par[i] != NONE).then_some(par[i] as usize);
        // the great limbs, joined strokes of a good width, are always there; a mere knot on a twig comes and goes with its twig
        let wide = |i: usize| rad[i] as f64 >= 2.7;
        let mut limb = vec![0u8; NN];
        for &i in order {
            if limb[i] != 0 || !wide(i) {
                continue;
            }
            let mut q = vec![i];
            limb[i] = 1;
            let mut n = 0;
            while n < q.len() {
                for d in [1, -1, MW as i32, -(MW as i32)] {
                    if let Some(j) = along(q[n], d)
                        && mask[j]
                        && limb[j] == 0
                        && wide(j)
                    {
                        limb[j] = 1;
                        q.push(j);
                    }
                }
                n += 1;
            }
            if q.len() < 260 {
                for j in q {
                    limb[j] = 2;
                }
            }
        }
        let mut gone = vec![false; NN];
        if first {
            // every limb hangs together with the body: the road home from each piece of limb counts as limb too
            let mut way = vec![];
            for &i in order {
                if limb[i] != 1 {
                    continue;
                }
                let mut next = home(i);
                while let Some(j) = next
                    && limb[j] != 1
                {
                    if mask[j] {
                        limb[j] = 1;
                        way.push(j);
                    }
                    next = home(j);
                }
            }
            for &i in &way {
                self.road[cell(i)] = true;
                for (a, b, _) in NBR {
                    if let Some(j) = along(i, b * MW as i32 + a)
                        && mask[j]
                    {
                        limb[j] = 1;
                    }
                }
            }
            thin_out(order, tip, end, par, &limb, &mut gone);
        }

        let has: Vec<bool> = self.n.iter().map(|&n| !first && n != 0.0).collect();
        let lag = if first { 0.0 } else { LAG };
        let mut far = 0;
        for &i in order {
            let t = tip[i] as usize;
            if gone[t] && limb[i] != 1 {
                continue;
            }
            let c = cell(i);
            if !has[c] {
                self.n[c] += 1.0;
                self.cr[c] += rad[i];
                self.ce[c] = (self.ce[c] as f64 + core[i] as f64 / rad[i] as f64) as f32;
                if limb[i] == 1 || !first && rad[i] > 4.0 {
                    self.limb[c] += 1.0;
                }
                self.cd[c] = (self.cd[c] as f64 + (dist[i] as f64 / 10.0 + lag * Z as f64)) as f32;
            }
            far = far.max(dist[i]);
            if limb[i] == 1 || end[i] >= 75.0 {
                self.cover[c] += 1.0 / 16.0;
                continue;
            }
            // the last reach of each thin twig is not there yet when the story begins
            let key = t as i32;
            let (tx, ty) = ((t % MW) as f64 / Z as f64, (t / MW) as f64 / Z as f64);
            let late = if first && hash(key, 21) < 0.42 {
                -1.0
            } else {
                let nz = noise(tx * 0.07 + 5.0, ty * 0.07);
                0.06 + 0.44 * mix(nz, hash(key, 7), 0.35)
                    + 0.08 * sm(0.0, 1.0, dist[i] as f64 / 7000.0)
            };
            let (reach, calm) = if first {
                (
                    20.0 + 34.0 * noise(tx * 0.09, ty * 0.09 + 30.0) + 18.0 * hash(key, 3),
                    // and behind the name and the words the finest twigs are never quite drawn
                    quiet(tx, ty) * (26.0 + 34.0 * hash(key, 9)),
                )
            } else {
                (9.0, 0.0)
            };
            let kept = |v: f64| v as f32 as f64;
            self.grow.push(Grow {
                cell: c,
                end: end[i] as f64,
                reach: kept(reach),
                late: kept(late),
                calm: kept(calm),
            });
        }
        if first {
            self.dmax = far as f64 / 10.0;
        }

        // signals: some of the farthest tips, one here and one there, each with its road home
        let mut seen = vec![false; NN];
        let mut tips = vec![];
        for &i in order {
            let t = tip[i] as usize;
            if !gone[t] && !seen[t] {
                seen[t] = true;
                if home(t).is_some() && dist[t] > if first { 1500 } else { 600 } {
                    tips.push(t);
                }
            }
        }
        let mut taken = vec![];
        if first {
            // two of them come in at the left edge of the sheet, from a neighbour
            for y in [218, 238] {
                let mut x = 2;
                while !mask[y * MW + x] && x < 20 {
                    x += 1;
                }
                taken.push(y * MW + x);
            }
        }
        let (most, apart) = if first { (50 + 26, 54.0) } else { (5, 30.0) };
        for k in 0..4000 {
            if taken.len() >= most || tips.is_empty() {
                break;
            }
            let i = tips[(hash(k, 11) * tips.len() as f64) as usize];
            if taken.iter().all(|&j| gap(i, j) >= apart) {
                taken.push(i);
            }
        }
        for (k, i) in taken.into_iter().enumerate() {
            let at = |j: usize, l: f64| {
                let mid = |v: usize| ((v as f64 + 0.5) / Z as f64) as f32;
                [mid(j % MW), mid(j / MW), l as f32, rad[j]]
            };
            let (mut road, mut l, mut last, mut j) = (vec![at(i, 0.0)], 0.0, i, i);
            while let Some(p) = home(j) {
                j = p;
                let s = gap(j, last);
                if s >= 4.0 || home(j).is_none() {
                    l += s / Z as f64;
                    road.push(at(j, l));
                    last = j;
                }
            }
            // most of them come home before the cell fires; the last ones set out over the woken branches afterwards
            let late = first && k >= 50;
            let u = (k as f64 * 0.618034) % 1.0;
            self.pulse.push(Pulse {
                road,
                l,
                a: if !first {
                    mix(0.47, 0.51, k as f64 / 5.0)
                } else if late {
                    mix(0.60, 0.95, u) + l / SPEED
                } else {
                    mix(0.04, 0.28, u)
                },
                v: if first { SPEED } else { 330.0 },
                w: 0.80 + 0.35 * hash(k as i32, 5),
                two: !first || late,
            });
        }
    }

    /// Sums become means.
    fn finish(&mut self) {
        for c in 0..N {
            let n = self.n[c];
            if n != 0.0 {
                self.cr[c] /= n;
                let road = if self.road[c] { 0.7 } else { 0.0 };
                self.limb[c] = (self.limb[c] as f64 / n as f64).max(road) as f32;
                self.ce[c] /= n;
                self.cd[c] /= n;
            }
        }
        // a hairline that straddles two cells is printed in one
        for c in W..N - W {
            let n = self.n[c];
            if n != 0.0 && (self.limb[c] as f64) < 0.2 {
                let near = [c - 1, c + 1, c - W, c + W]
                    .iter()
                    .fold(0f32, |m, &j| m.max(self.n[j]));
                self.skip[c] = n < 3.0 || n < 7.0 && near as f64 > n as f64 * 1.45;
            }
        }
    }
}

/// Between two pixels of the drawing.
fn gap(i: usize, j: usize) -> f64 {
    let (a, b) = ((i % MW).abs_diff(j % MW), (i / MW).abs_diff(j / MW));
    ((a * a + b * b) as f64).sqrt()
}

/// Cajal's crown is finer than this grid. Two twigs side by side would print as a mesh, so a twig is drawn only where it finds
/// air around it; the longest choose first. Marks the tips of the others in `gone`.
fn thin_out(
    order: &[usize],
    tip: &[u32],
    end: &[f32],
    par: &[u32],
    limb: &[u8],
    gone: &mut [bool],
) {
    struct Twig {
        tip: usize,
        parts: Vec<usize>,
        long: f32,
        root: usize,
    }
    const FREE: i64 = -1;
    const LIMB: i64 = -2;
    let mut own = vec![FREE; N];
    let mut slot = vec![NONE; NN];
    let mut twigs: Vec<Twig> = vec![];
    for &i in order {
        if limb[i] == 1 {
            own[cell(i)] = LIMB;
            continue;
        }
        let t = tip[i] as usize;
        if slot[t] == NONE {
            slot[t] = twigs.len() as u32;
            twigs.push(Twig {
                tip: t,
                parts: vec![],
                long: 0.0,
                root: i,
            });
        }
        let twig = &mut twigs[slot[t] as usize];
        twig.parts.push(i);
        if end[i] > twig.long {
            (twig.long, twig.root) = (end[i], i);
        }
    }
    twigs.sort_by(|a, b| b.long.total_cmp(&a.long).then(a.tip.cmp(&b.tip)));
    let mut cells = HashSet::new();
    for Twig {
        tip: t,
        parts,
        long,
        root,
    } in twigs
    {
        let (mut near, mut all) = (0.0, 0.0);
        cells.clear();
        for i in parts {
            let c = cell(i);
            cells.insert(c);
            if end[i] as f64 > long as f64 - 9.0 {
                continue;
            }
            all += 1.0;
            for d in [0, -1, 1, -(W as i32), W as i32] {
                let o = usize::try_from(c as i32 + d).ok().and_then(|j| own.get(j));
                if o.is_some_and(|&o| o != FREE && o != t as i64) {
                    near += if d != 0 { 0.5 } else { 1.0 };
                    break;
                }
            }
        }
        let up = par[root];
        let orphan = up != NONE && gone[tip[up as usize] as usize] && limb[up as usize] != 1;
        let y = (t / MW) as f64 / Z as f64;
        if orphan || all > 0.0 && near / all > mix(0.21, 0.42, sm(20.0, 60.0, y)) {
            gone[t] = true;
            continue;
        }
        for &c in &cells {
            if own[c] != LIMB {
                own[c] = t as i64;
            }
        }
    }
}

/// Twice a mean over `2 * r + 1` cells, along the rows and then down the columns.
fn blur(a: &mut [f32], tmp: &mut [f32], r: usize) {
    let n = 1.0 / (2 * r + 1) as f64;
    for _ in 0..2 {
        for (a, out) in a.as_chunks::<W>().0.iter().zip(tmp.as_chunks_mut::<W>().0) {
            let mut s = 0.0;
            for d in 0..=2 * r {
                s += a[d.saturating_sub(r)] as f64;
            }
            for x in 0..W {
                out[x] = (s * n) as f32;
                s += a[(x + r + 1).min(W - 1)] as f64 - a[x.saturating_sub(r)] as f64;
            }
        }
        let mut s = [0f64; W];
        for d in 0..=2 * r {
            let o = d.saturating_sub(r) * W;
            for (s, &v) in s.iter_mut().zip(&tmp[o..o + W]) {
                *s += v as f64;
            }
        }
        for (y, out) in a.as_chunks_mut::<W>().0.iter_mut().enumerate() {
            let (more, less) = ((y + r + 1).min(H - 1) * W, y.saturating_sub(r) * W);
            let (more, less) = (&tmp[more..more + W], &tmp[less..less + W]);
            for x in 0..W {
                out[x] = (s[x] * n) as f32;
                s[x] += more[x] as f64 - less[x] as f64;
            }
        }
    }
}

/// The state of one moment, per cell.
struct Now {
    cov: Vec<f32>,
    lit: Vec<f32>,
    wake: Vec<f32>,
    glow: Vec<f32>,
    far: Vec<f32>,
    tmp: Vec<f32>,
}

impl Now {
    fn stamp(&mut self, x: f64, y: f64, r: f64, k: f64) {
        let (reach, i) = (r * 2.4, 1.0 / (r * r));
        let span = |c: f64, n: usize| {
            let from = (c - reach - 0.5).ceil().max(0.0) as usize;
            let to = (c + reach - 0.5).min(n as f64 - 1.0);
            from..if to < 0.0 { 0 } else { to as usize + 1 }
        };
        for b in span(y, H) {
            for a in span(x, W) {
                let (u, v) = (a as f64 + 0.5 - x, b as f64 + 0.5 - y);
                let e = k * (-(u * u + v * v) * i).exp();
                let lit = &mut self.lit[b * W + a];
                if e > *lit as f64 {
                    *lit = e as f32;
                }
            }
        }
    }

    fn render(&mut self, tree: &Tree, light: bool, t: f64) {
        self.cov.copy_from_slice(&tree.cover);
        for g in &tree.grow {
            let miss = g
                .calm
                .max(g.reach * (1.0 - sm(g.late - 0.10, g.late + 0.32, t)));
            let c = &mut self.cov[g.cell];
            *c = (*c as f64 + cl(g.end - miss + 1.0) / 16.0) as f32;
        }
        self.lit.fill(0.0);
        for s in &tree.pulse {
            let head = s.l - (s.a - t) * s.v;
            if head <= 0.0 || head > s.l + 16.0 {
                continue;
            }
            for k in 0..9 {
                let k = k as f64;
                let h = head - k * 1.35;
                if h < 0.0 || h > s.l {
                    continue;
                }
                let (mut a, mut b) = (0, s.road.len() - 1);
                while b - a > 1 {
                    let m = (a + b) >> 1;
                    if s.road[m][2] as f64 <= h {
                        a = m;
                    } else {
                        b = m;
                    }
                }
                let (a, b) = (s.road[a].map(f64::from), s.road[b].map(f64::from));
                let long = b[2] - a[2];
                let u = (h - a[2]) / if long == 0.0 { 1.0 } else { long };
                self.stamp(
                    mix(a[0], b[0], u),
                    mix(a[1], b[1], u),
                    mix(1.35, 0.8, k / 8.0) + 0.10 * a[3],
                    s.w * (1.0 - k / 9.0).powf(1.4) * sm(0.0, 5.0, head),
                );
            }
        }
        // the cell fires: a front of light leaves the body and runs out to every tip; behind it the branches stay awake
        let front = (t - FIRE) / 0.49 * (tree.dmax / Z as f64 + 24.0);
        let (mut charge, mut n) = (0.0, 0.0);
        for s in tree.pulse.iter().filter(|s| !s.two) {
            charge += sm(s.a - 0.01, s.a + 0.03, t);
            n += 1.0;
        }
        charge /= n;
        let set = sm(0.0, 14.0, front);
        for j in 0..N {
            self.wake[j] = 0.0;
            if self.cov[j] == 0.0 {
                continue;
            }
            let e = front - tree.cd[j] as f64 / Z as f64;
            if e > -4.0 {
                let v = 1.05 * sm(-4.0, 1.0, e) * (-e.max(0.0) / 15.0).exp() * set;
                self.lit[j] = (self.lit[j] as f64).max(v) as f32;
                self.wake[j] = sm(-4.0, 10.0, e) as f32;
            }
        }
        let k = 0.85 * charge * charge * (1.0 - sm(FIRE, FIRE + 0.09, t));
        if k > 0.02 {
            let (sx, sy) = (SOMA.0 as f64 / Z as f64, SOMA.1 as f64 / Z as f64);
            for b in 70..H {
                for a in 70..112 {
                    let j = b * W + a;
                    if self.cov[j] != 0.0 {
                        let (u, v) = (a as f64 + 0.5 - sx, b as f64 + 0.5 - sy);
                        let e = k * (-(u * u + v * v) / 70.0).exp();
                        self.lit[j] = (self.lit[j] as f64).max(e) as f32;
                    }
                }
            }
        }
        let woken = if light { 0.08 } else { 0.55 };
        for j in 0..N {
            let cov = self.cov[j] as f64;
            let own = 0.10 + 0.05 * tree.cr[j] as f64 + woken * self.wake[j] as f64;
            let spread = if cov != 0.0 { 1.0 } else { 0.35 };
            self.glow[j] = (cov.min(1.0) * own + 1.5 * self.lit[j] as f64 * spread) as f32;
        }
        self.far.copy_from_slice(&self.glow);
        blur(&mut self.glow, &mut self.tmp, 1);
        blur(&mut self.far, &mut self.tmp, 6);
    }
}

struct Inks {
    ground: Rgb,
    bg: Vec<Rgb>,
    cold: Vec<Rgb>,
    warm: Vec<Rgb>,
    fire: Vec<Rgb>,
}

impl Inks {
    fn new(t: &Tones) -> Self {
        let all = |c: &[u32]| c.iter().map(|&c| hex(c)).collect();
        Inks {
            ground: hex(t.ground),
            bg: all(t.bg),
            cold: all(t.cold),
            warm: all(t.warm),
            fire: all(t.fire),
        }
    }
}

pub struct Port {
    tree: Tree,
    now: Now,
    /// Light, dark.
    inks: [Inks; 2],
    /// Where the sheet is out of focus.
    calm: Vec<f32>,
    grain: Vec<f32>,
    /// Column, row, size.
    logo: Vec<[u8; 3]>,
}

impl Default for Port {
    fn default() -> Self {
        Self::new()
    }
}

impl Port {
    pub fn new() -> Self {
        let raw = unpack(include_bytes!("../assets/neurons.z"));
        let (ink, name) = raw.split_at(2 * NN / 8);
        let mask = |o: usize| -> Vec<bool> {
            (0..NN)
                .map(|i| ink[o + i / 8] >> (7 - i % 8) & 1 != 0)
                .collect()
        };
        let mut tree = Tree::new();
        std::thread::scope(|s| {
            let next = s.spawn(|| Trace::new(mask(NN / 8), NEXT));
            tree.learn(&Trace::new(mask(0), SOMA), true);
            tree.learn(
                &next.join().expect("the drawing is part of the program"),
                false,
            );
        });
        tree.finish();
        let field = |f: &dyn Fn(f64, f64) -> f64| -> Vec<f32> {
            (0..N)
                .map(|i| f((i % W) as f64, (i / W) as f64) as f32)
                .collect()
        };
        let n = name.len() / 3;
        let none = || vec![0f32; N];
        Port {
            tree,
            now: Now {
                cov: none(),
                lit: none(),
                wake: none(),
                glow: none(),
                far: none(),
                tmp: none(),
            },
            inks: [Inks::new(&LIGHT), Inks::new(&DARK)],
            calm: field(&quiet),
            grain: field(&|x, y| {
                0.55 * noise(x * 0.045 + 3.0, y * 0.06 + 8.0)
                    + 0.30 * noise(x * 0.13 + 40.0, y * 0.15)
                    + 0.15 * noise(x * 0.5, y * 0.5 + 90.0)
            }),
            logo: (0..n)
                .map(|i| [name[i], name[n + i], name[2 * n + i]])
                .collect(),
        }
    }
}

impl Theme for Port {
    fn id(&self) -> &'static str {
        "neurons"
    }

    fn name(&self) -> &'static str {
        "The First Neural Network"
    }

    fn credit(&self) -> &'static str {
        "The first neural network. A Purkinje neuron from the human cerebellum, drawn in ink by Santiago Ramon y Cajal (1852-1934). \
         Cajal Institute (CSIC), Madrid. Source: Wikimedia Commons, \
         https://commons.wikimedia.org/wiki/File:Cajal_-_a_purkinje_neuron_from_the_human_cerebellum.jpg \
         Licence given on that page: \"Public domain\" (author \"Santiago Ramon y Cajal\"). The lower half of the crown, the cell body \
         and the root of the axon; his letter d and its pointer are left out. The small neighbour at the lower right is the cell he \
         marked J in a drawing of the auditory cortex, from \"Textura del sistema nervioso del hombre y de los vertebrados\" \
         (1899-1904). Source: Wikimedia Commons, https://commons.wikimedia.org/wiki/File:Cajal_actx_inter.jpg \
         Licence given on that page: \"Public domain\". The idea of printing a picture as halftone dots on a 200 by 100 grid was \
         learned from ascii.rest (MIT). Lettering: Homemade Apple, Font Diner (Apache License 2.0)."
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
                page: hex(0x090b12),
                field: hex(0x131724),
                text: hex(0xf0e6d2),
                dim: hex(0x838799),
                accent: hex(0xf2a65a),
                cursor: hex(0xf2a65a),
            }
        } else {
            Look {
                page: hex(0xf4ecdb),
                field: hex(0xe9dec6),
                text: hex(0x2b241e),
                dim: hex(0x75674f),
                accent: hex(0xa5331f),
                cursor: hex(0xa5331f),
            }
        }
    }

    fn logo(&self, dark: bool, t: f64) -> Logo {
        let e = if t < 0.0 { 1.0 } else { cl(t / 1.3) };
        let ink = hex(if dark { 0xf3e2c4 } else { 0x26283a });
        let mut out = Vec::with_capacity(self.logo.len());
        // the dot of the i is a spark, and is written last; strokes under the pen are fainter and lie below the finished ones
        for spark in [false, true] {
            for wet in [true, false] {
                for &[col, row, size] in &self.logo {
                    let x = (col as f64 + 0.5 - 75.0) * LP;
                    let y = (row as f64 + 0.5 - 36.0) * LP;
                    if (x > 27.0 && x < 48.0 && y < -34.0) != spark {
                        continue;
                    }
                    let v = cl((e * 1.25 - col as f64 / 150.0) * 6.0);
                    if if wet { v <= 0.0 || v >= 1.0 } else { v < 1.0 } {
                        continue;
                    }
                    out.push(LogoDot {
                        x: x as f32,
                        y: y as f32,
                        r: (LP * LR[size as usize]) as f32,
                        ink: if spark && !dark { hex(0xa5331f) } else { ink },
                        alpha: if wet { 0.35 } else { 1.0 },
                    });
                }
            }
        }
        Logo(out)
    }

    crate::kit::draw_quickly!();
}

impl Port {
    #[inline(always)]
    fn picture(&mut self, dark: bool, t: f64, plate: &mut Plate) {
        let light = !dark;
        self.now.render(&self.tree, light, clock(t));
        let (now, tree, ink) = (&self.now, &self.tree, &self.inks[dark as usize]);
        plate.clear(ink.ground);
        let pick = |n: usize, v: f64| v.clamp(0.0, (n - 1) as f64) as usize;
        for j in 0..N {
            let (x, y) = (j % W, j / W);
            let b = (BAY[(y & 7) * 8 + (x & 7)] as f64 + 0.5) / 64.0 - 0.5;
            let c = if tree.skip[j] {
                0.0
            } else {
                (now.cov[j] as f64).min(1.0)
            };
            let calm = self.calm[j] as f64;
            // the slide: a faint grain, lifted where the light of a branch falls on it
            let q = now.glow[j] as f64 * 0.45 + now.far[j] as f64 * if light { 0.9 } else { 1.25 };
            let grain = self.grain[j] as f64 - 0.5;
            let bl = 1.0 - (-1.5 * q).exp() + grain * 0.20;
            if c < 0.75 {
                let nb = ink.bg.len();
                let n = pick(nb, round(bl * (nb - 1) as f64 + b * 0.9));
                let s = round(1.7 + bl * 3.2 + b).clamp(1.0, 5.0) as usize;
                plate.mark(x, y, RS[s], ink.bg[n], Shape::Soft);
            }
            let share = tree.limb[j] as f64;
            if c < if share > 0.2 { 0.10 } else { 0.17 } {
                continue;
            }
            let l = (now.lit[j] as f64).min(1.2) * (1.0 - 0.35 * calm);
            let a = (c * 1.55).min(1.0);
            let (cr, wk) = (tree.cr[j] as f64, now.wake[j] as f64);
            let m = sm(1.6, 8.0, cr);
            let road = if tree.road[j] { 0.55 } else { 0.0 };
            let limb = sm(0.25, 0.7, share) * sm(1.8, 2.8, cr).max(road);
            let deep = (1.0 - limb) * (0.55 + 0.45 * sm(60.0, 25.0, y as f64));
            let v = 0.16
                + (0.10 + 0.18 * wk) * limb
                + 0.42 * m * (0.4 + 0.6 * limb)
                + 0.20 * c
                + 0.10 * (1.0 - tree.cd[j] as f64 / tree.dmax)
                + grain * 0.25 * (1.0 - limb)
                - 0.20 * deep * wk
                - if light { 0.15 } else { 0.45 }
                    * sm(5.0, 10.0, cr)
                    * (1.0 - sm(0.0, 0.62, tree.ce[j] as f64))
                - if light { 0.72 } else { 0.64 } * calm * (0.25 + 0.75 * m);
            let size = round(
                1.0 + a * 4.0 * (1.0 - 0.22 * calm)
                    - 0.9 * deep * sm(0.2, 0.5, c) * (1.0 - sm(0.05, 0.4, l))
                    + 0.7 * (1.0 - limb) * sm(0.2, 0.6, l)
                    + b * (0.2 + 0.3 * limb),
            )
            .clamp(2.0, 5.0) as usize;
            let tone = |n: usize| pick(n, round(v * (n - 1) as f64 + b * (0.3 + 0.3 * limb)));
            // the colour, and the one a shade below for the rim of a full cell
            let (top, rim) = if l > 0.34 + b * if light { 0.05 } else { 0.16 } {
                let least = (dark && wk > 0.5 && limb > 0.5) as usize;
                let n = pick(ink.fire.len(), round((l - 0.34) * 3.2 + b * 0.5)).max(least);
                (ink.fire[n], ink.fire[n])
            } else {
                let warm = wk + if light { 0.0 } else { l * 0.9 } > 0.5 + b * 0.7;
                let set = if warm { &ink.warm } else { &ink.cold };
                let n = tone(set.len());
                (set[n], set[n.saturating_sub(1)])
            };
            if c > 0.8 && calm < 0.75 {
                plate.mark(x, y, 0.60, rim, Shape::Soft);
            }
            plate.mark(x, y, RS[size], top, Shape::Soft);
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

    /// These plates were compared with the original.
    #[test]
    fn plates_stay_as_approved() {
        let mut port = Port::new();
        for (dark, t, want) in [
            (true, 0.3, 0xcf3a_4447_5ee9_e5cc),
            (true, 6.5, 0xf842_ea83_9e51_e281),
            (true, 12.0, 0xf02a_56f9_cbd2_8afe),
            (false, 5.0, 0x066e_4972_82fc_02ba),
            (false, 21.0, 0x83db_7a17_8d49_e26b),
        ] {
            let got = of_plate(&plate(&mut port, dark, t));
            assert_eq!(got, want, "dark {dark}, t {t}: {got:#x}");
        }
    }

    #[test]
    fn loop_closes() {
        let mut port = Port::new();
        for dark in [true, false] {
            let first = plate(&mut port, dark, 0.0).marks;
            // it rests before the seam
            for t in [28.6, 28.999, 29.0, 58.0] {
                assert!(plate(&mut port, dark, t).marks == first, "{t}");
            }
            for t in [3.25, 14.5, 20.0] {
                let there = plate(&mut port, dark, t).marks;
                assert!(there != first, "{t}");
                assert!(plate(&mut port, dark, t + LOOP).marks == there, "{t}");
            }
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
        let count = |t: f64| {
            port.logo(true, t)
                .0
                .iter()
                .filter(|d| d.alpha == 1.0)
                .count()
        };
        let (half, done) = (count(0.5), port.logo(true, 1.3).0);
        assert!(count(0.0) == 0 && half > 0 && half < done.len());
        assert!(done.len() == port.logo.len() && done == port.logo(true, 9.0).0);
    }
}
