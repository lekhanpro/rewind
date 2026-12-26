//! Black hole: every ray of light is followed backwards from the eye through a Schwarzschild field, to the hot disk, to the sky
//! behind, or into the hole. The original is docs/design/themes/blackhole.html; names and order of the drawing follow it.
//!
//! The rays never change, so they are traced once, by all cores; a frame turns the gas along them. The page also has a palette
//! for cooler gas, but a shadowed name keeps it from ever being used: the approved picture has one fire.

use crate::kit::{hex, unpack};
use crate::{H, Logo, LogoDot, Look, Plate, Rgb, Shape, Theme, W};
use std::f64::consts::{PI, TAU};
use std::sync::atomic::{AtomicUsize, Ordering};

const N: usize = W * H;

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

/// `Math.floor` for numbers of ordinary size. Without SSE4 `floor` is a call.
fn down(v: f64) -> i64 {
    let i = v as i64;
    i - (v < i as f64) as i64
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
        let others: Vec<_> = (1..cores.min(8).min(n))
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

fn hash(x: i32, y: i32) -> f64 {
    let h = x
        .wrapping_mul(374_761_393)
        .wrapping_add(y.wrapping_mul(668_265_263)) as u32;
    let h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    (h ^ (h >> 16)) as f64 / 4_294_967_296.0
}

/// Smooth noise along rows of `n` cells, `freq` lattice cells to a row, which is also its period.
struct Weave {
    freq: usize,
    /// For each cell the lattice cell and the way through it, smoothed.
    at: Vec<(usize, f64)>,
}

impl Weave {
    fn new(freq: usize, n: usize) -> Self {
        let at = |k| {
            let x = k as f64 / n as f64 * freq as f64;
            let f = x - x.floor();
            (x as usize, f * f * (3.0 - 2.0 * f))
        };
        Weave {
            freq,
            at: (0..n).map(at).collect(),
        }
    }

    /// The row at height `y`.
    fn row(&self, y: f64) -> impl Fn(usize) -> f64 + '_ {
        let (j, g) = (y.floor(), y - y.floor());
        let v = g * g * (3.0 - 2.0 * g);
        let mut knots = [0.0; 81];
        for (i, k) in knots[..=self.freq].iter_mut().enumerate() {
            let x = (i % self.freq) as i32;
            *k = mix(hash(x, j as i32), hash(x, j as i32 + 1), v);
        }
        move |k| {
            let (i, u) = self.at[k];
            mix(knots[i], knots[i + 1], u)
        }
    }
}

const LOOP: f64 = 24.0;

fn glide(u: f64) -> f64 {
    const R: f64 = 0.32;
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

/// How far time has run, 0 to 1: forward, rest, back along the same path.
fn clock(t: f64) -> f64 {
    let t = t.rem_euclid(LOOP);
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

// The camera and the field; the mass of the hole is 1. The size and place of the hole are chosen so that the ring of light meets
// the grid squarely at its four ends.
const D: f64 = 70.0;
const EL: f64 = 5.0 * PI / 180.0;
const ROLL: f64 = -6.0 * PI / 180.0;
const CX: f64 = 100.0;
const CY: f64 = 51.0;
/// Cells to a mass.
const M: f64 = 5.12;
const RIN: f64 = 6.0;
const ROUT: f64 = 32.0;
const DOP: f64 = 1.7;

fn flux(r: f64) -> f64 {
    1.06 * (6.0 / r).powf(0.86) * sm(RIN * 0.985, RIN * 1.10, r) * sm(ROUT, ROUT * 0.52, r)
}

/// Impact parameter of the ray that leaves the eye `rho` beside the hole.
fn impact(rho: f64) -> f64 {
    D * (rho / D).atan().sin() / (1.0 - 2.0 / D).sqrt()
}

/// Rays that are followed side by side.
const L: usize = 8;

/// Follows rays by their impact parameters: `u = 1 / r` as a function of the angle swept around the hole, `u'' = 3 u^2 - u`.
/// Leaves in `path` where they are after each step of `h`, first the eye. Returns for each the step in which it ended, or `max`.
fn follow(b: &[f64; L], h: f64, max: usize, path: &mut Vec<[f64; L]>) -> [usize; L] {
    let mut u = [1.0 / D; L];
    let mut v = b.map(|b| {
        (1.0 / (b * b) - 1.0 / D * (1.0 / D) * (1.0 - 2.0 * (1.0 / D)))
            .max(0.0)
            .sqrt()
    });
    path.clear();
    path.push(u);
    let mut end = [max; L];
    for k in 0..max {
        for i in 0..L {
            let (u0, v0) = (u[i], v[i]);
            let a1 = 3.0 * u0 * u0 - u0;
            let (u2, v2) = (u0 + h / 2.0 * v0, v0 + h / 2.0 * a1);
            let a2 = 3.0 * u2 * u2 - u2;
            let (u3, v3) = (u0 + h / 2.0 * v2, v0 + h / 2.0 * a2);
            let a3 = 3.0 * u3 * u3 - u3;
            let (u4, v4) = (u0 + h * v3, v0 + h * a3);
            let a4 = 3.0 * u4 * u4 - u4;
            u[i] = u0 + h / 6.0 * (v0 + 2.0 * v2 + 2.0 * v3 + v4);
            v[i] = v0 + h / 6.0 * (a1 + 2.0 * a2 + 2.0 * a3 + a4);
        }
        path.push(u);
        let mut going = false;
        for i in 0..L {
            // out into the sky, or in through the horizon
            if end[i] == max && (u[i] <= 0.0 || u[i] > 0.5) {
                end[i] = k;
            }
            going |= end[i] == max;
        }
        if !going {
            break;
        }
    }
    end
}

/// Streaks of gas: columns around the hole, rows outwards, evenly in the logarithm of the distance.
const TW: usize = 1024;
const TR: usize = 512;
/// Logarithms of 5 and 48.
const L0: f64 = 1.609_437_912_434_100_3;
const L1: f64 = 3.871_201_010_907_891;

/// A place where a ray goes through the disk.
#[derive(Clone, Copy)]
struct Hit {
    /// Logarithm of the distance, angle, speed around the hole, and how much of this light reaches the eye.
    lr: f32,
    ph: f32,
    om: f32,
    w: f32,
    /// How soft the gas is seen.
    soft: u32,
}

/// Parts of the ring of light, by angle.
const NA: usize = 180;

/// What the rays of one cell meet.
#[derive(Default)]
struct Cell {
    /// Rays to a side.
    side: usize,
    hits: Vec<Hit>,
    /// Light that went around the hole more than once: angle on the screen, light, light by its shift.
    ring: Vec<(usize, f64, f64)>,
    /// Shares that end in the hole, that end in the sky, and what is left of the latter behind the gas.
    body: f32,
    open: f32,
    veil: f32,
    /// Where in the sky.
    sky: [f32; 3],
}

/// A ray before it sets off.
struct Ray {
    cell: usize,
    /// Which of its cell, row by row.
    q: usize,
    /// Place on the screen in masses, and the direction from the hole, in the plane of the disk.
    x: f64,
    y: f64,
    ex: f64,
    ey: f64,
    /// Impact parameter.
    b: f64,
}

const STEP: f64 = 0.06;
const STEPS: usize = 420;

/// Radius of the shadow, in masses.
fn shadow() -> f64 {
    D * ((27.0 * (1.0 - 2.0 / D)).sqrt() / D).asin().tan()
}

/// One row of cells. `swept` is the angle after each step.
fn trace_row(y: usize, swept: &[f64]) -> Vec<Cell> {
    let ((sr, cr), dark) = (ROLL.sin_cos(), shadow());
    let mut cells: Vec<Cell> = vec![];
    let mut rays: Vec<Ray> = Vec::with_capacity(W * 16);
    for x in 0..W {
        let (x, y) = (x as f64, y as f64);
        // 3 by 3 rays; on the thin ring of light around the shadow 9 by 9
        let ds = (x + 0.5 - CX).hypot(y + 0.5 - CY) / M - dark;
        let side = if ds.abs() < 0.35 { 9 } else { 3 };
        for q in 0..side * side {
            let part = |k: usize| (k as f64 + 0.5) / side as f64;
            let (x, y) = (
                (x + part(q % side) - CX) / M,
                -(y + part(q / side) - CY) / M,
            );
            let (rx, ry) = (x * cr + y * sr, -x * sr + y * cr);
            let rho = rx.hypot(ry) + 1e-6;
            rays.push(Ray {
                cell: cells.len(),
                q,
                x,
                y,
                ex: rx / rho,
                ey: ry / rho,
                b: impact(rho),
            });
        }
        cells.push(Cell {
            side,
            ..Default::default()
        });
    }
    // where each ray of a cell first meets the disk
    let mut first = [0.0f32; 81];
    let mut hits = vec![];
    let mut path = vec![];
    for rays in rays.chunks(L) {
        let end = follow(
            &std::array::from_fn(|i| rays[i.min(rays.len() - 1)].b),
            STEP,
            STEPS,
            &mut path,
        );
        for (i, ray) in rays.iter().enumerate() {
            let cell = &mut cells[ray.cell];
            if ray.q == 0 {
                first = [0.0; 81];
            }
            cell.meet(ray, end[i], |k| path[k][i], swept, &mut first, &mut hits);
            if ray.q + 1 == cell.side * cell.side {
                cell.close(&first, &mut hits);
            }
        }
    }
    cells
}

/// Distance, which ray if it had not met the disk before, angle, light.
type Met = (f64, Option<usize>, f64, f64);

impl Cell {
    /// Follows one ray along its way `u` until the step `end`.
    fn meet(
        &mut self,
        ray: &Ray,
        end: usize,
        u: impl Fn(usize) -> f64,
        swept: &[f64],
        first: &mut [f32; 81],
        hits: &mut Vec<Met>,
    ) {
        let share = (self.side * self.side) as f64;
        let (cz, cx) = EL.sin_cos();
        // the direction across the line of sight; the camera looks from (cx, 0, cz)
        let (ez, exx, eyy) = (ray.ey * cx, -ray.ey * cz, ray.ex);
        // the turning of the light about the axis of the disk
        let lz = ray.b * cx * eyy;
        let away = end < STEPS && u(end + 1) <= 0.0;
        let last = if away {
            swept[end] + STEP * u(end) / (u(end) - u(end + 1))
        } else {
            swept[(end + 1).min(STEPS)]
        };
        let mut fc = (-cz).atan2(ez);
        if fc <= 0.0 {
            fc += PI;
        }
        let (mut left, mut before) = (1.0, false);
        while fc <= last {
            let mut k = ((fc / STEP) as usize).saturating_sub(1);
            while k < end && fc > swept[k + 1] {
                k += 1;
            }
            let r = 1.0 / (u(k) + (u(k + 1) - u(k)) * (fc - swept[k]) / STEP);
            if r > RIN * 0.98 && r < ROUT {
                let om = r.powf(-1.5);
                let g = (1.0 - 3.0 / r).sqrt() / (1.0 + om * lz);
                let w = flux(r) * g.powf(DOP) * left / share;
                if fc > 4.3 {
                    let a = ((ray.y.atan2(ray.x) / TAU + 1.0) * NA as f64) as usize % NA;
                    self.ring.push((a, w, w * g));
                } else {
                    if !before {
                        first[ray.q] = r as f32;
                    }
                    let (s, c) = fc.sin_cos();
                    let ph = (r * eyy * s).atan2(r * (cx * c + exx * s));
                    hits.push((r, (!before).then_some(ray.q), ph, w));
                    left *= 1.0 - 0.93 * sm(ROUT, ROUT * 0.6, r) * sm(RIN * 0.98, RIN * 1.08, r);
                }
            }
            fc += PI;
            before = true;
        }
        let add = |a: &mut f32, v: f64| *a = (*a as f64 + v) as f32;
        if away {
            let (s, c) = last.sin_cos();
            add(&mut self.sky[0], cx * c + exx * s);
            add(&mut self.sky[1], eyy * s);
            add(&mut self.sky[2], cz * c + ez * s);
            add(&mut self.open, 1.0 / share);
            add(&mut self.veil, left / share);
        } else {
            add(&mut self.body, left / share);
        }
    }

    /// Finds out how soft the gas is seen: a dot that covers many streaks shows their average. Compares with the ray below, or above.
    fn close(&mut self, first: &[f32; 81], hits: &mut Vec<Met>) {
        let side = self.side;
        self.hits.extend(hits.drain(..).map(|(r, q, ph, w)| {
            let soft = q.map_or(0, |q| {
                let o = first[if q + side < side * side {
                    q + side
                } else {
                    q - side
                }] as f64;
                let b = if o == 0.0 {
                    0.0
                } else {
                    (o / r).ln().abs() * TR as f64 / (L1 - L0) / 2.0
                };
                [3.0, 6.0, 12.0].iter().filter(|&&to| b >= to).count() as u32
            });
            Hit {
                lr: r.ln() as f32,
                ph: ph as f32,
                om: r.powf(-1.5) as f32,
                w: w as f32,
                soft,
            }
        }));
    }
}

/// Everything the rays bring that does not change with time.
struct Trace {
    hits: Vec<Hit>,
    /// Where in `hits` each cell ends.
    ends: Vec<u32>,
    body: Vec<f32>,
    open: Vec<f32>,
    veil: Vec<f32>,
    /// Unit vectors.
    sky: Vec<[f64; 3]>,
    ring: Ring,
}

/// Light on the ring and its shift, by angle.
struct Ring {
    light: Vec<f32>,
    shift: Vec<f32>,
    r: f64,
}

fn trace() -> Trace {
    let mut swept = vec![0.0];
    for k in 0..STEPS {
        swept.push(swept[k] + STEP);
    }
    let rows = spread(H, |y| trace_row(y, &swept));
    let mut t = Trace {
        hits: Vec::with_capacity(130_000),
        ends: Vec::with_capacity(N),
        body: Vec::with_capacity(N),
        open: Vec::with_capacity(N),
        veil: Vec::with_capacity(N),
        sky: Vec::with_capacity(N),
        ring: Ring {
            light: vec![0.0; NA],
            shift: vec![0.0; NA],
            r: shadow() * M,
        },
    };
    for c in rows.into_iter().flatten() {
        t.hits.extend(c.hits);
        t.ends.push(t.hits.len() as u32);
        for (a, w, g) in c.ring {
            t.ring.light[a] = (t.ring.light[a] as f64 + w) as f32;
            t.ring.shift[a] = (t.ring.shift[a] as f64 + g) as f32;
        }
        t.body.push(c.body);
        t.open.push(c.open);
        t.veil.push(c.veil);
        let s = c.sky.map(f64::from);
        let l = s[0].hypot(s[1]).hypot(s[2]);
        t.sky
            .push(s.map(|v| if l > 0.0 { (v / l) as f32 as f64 } else { 0.0 }));
    }
    for a in [&mut t.ring.light, &mut t.ring.shift] {
        for _ in 0..3 {
            let b = a.clone();
            for (i, a) in a.iter_mut().enumerate() {
                let s: f64 = (0..9).map(|d| b[(i + NA + d - 4) % NA] as f64).sum();
                *a = (s / 9.0) as f32;
            }
        }
    }
    t
}

impl Trace {
    /// The ring of light: brightness by angle from the traced rays, drawn as one even circle whose light is shared between
    /// neighbouring cells. Returns its light, and which cells it holds inside.
    fn ring(&self, dark: bool, tmp: &mut [f32]) -> (Vec<f32>, Vec<bool>) {
        let mut near: Vec<f32> = self
            .body
            .iter()
            .zip(&self.veil)
            .map(|(b, v)| (*b as f64 + *v as f64) as f32)
            .collect();
        blur(&mut near, tmp, 2);
        let top = self.ring.light.iter().fold(0.0f32, |m, &v| m.max(v)) as f64;
        let (mut heat, mut disc) = (vec![0.0; N], vec![false; N]);
        for j in 0..N {
            let (x, y) = ((j % W) as f64 + 0.5 - CX, CY - (j / W) as f64 - 0.5);
            let far = x.hypot(y) - self.ring.r - 0.25;
            let d = far.abs();
            disc[j] = far < 0.3;
            let c = cl(1.16 - d);
            if d > 1.3 || c < 0.25 {
                continue;
            }
            let a = (y.atan2(x) / TAU + 1.0) * NA as f64 - 0.5;
            let (i, f) = (a as usize, a - a.floor());
            let at = |v: &[f32]| v[i % NA] as f64 * (1.0 - f) + v[(i + 1) % NA] as f64 * f;
            let w = at(&self.ring.light);
            let g = at(&self.ring.shift) / if w == 0.0 { 1.0 } else { w };
            let (low, dim) = (
                if dark { 0.0 } else { 0.45 },
                if !dark && y < -6.0 { 0.55 } else { 0.0 },
            );
            let clear = self.body[j] as f64 + self.veil[j] as f64;
            heat[j] = (1.15
                * g.powf(1.3)
                * sm(0.05, 0.42, w / top).max(low)
                * c.powf(1.25)
                * (sm(0.25, 0.85, clear) * sm(0.30, 0.92, near[j] as f64)).max(dim))
                as f32;
        }
        (heat, disc)
    }
}

/// Four copies of the gas, each softer across the orbits: where the disk is seen nearly edge on, one dot covers many streaks and
/// must show their average.
fn gas() -> Vec<f32> {
    let [w2, w3, w4, w8, w18, w26, w52] = [2, 3, 4, 8, 18, 26, 52].map(|f| Weave::new(f, TW));
    let mut out = spread(TR, |i| {
        let r = i as f64 / TR as f64;
        let (a, b, c, d) = (
            w2.row(r * 30.0),
            w4.row(r * 74.0 + 40.0),
            w8.row(r * 132.0 + 90.0),
            w18.row(r * 210.0 + 200.0),
        );
        let (big, bright) = (w3.row(r * 8.0 + 7.0), w3.row(r * 96.0 + 400.0));
        let gaps = w2.row(r * 60.0 + 600.0);
        let (e, f) = (w26.row(r * 44.0 + 700.0), w52.row(r * 90.0 + 800.0));
        let at = |k| {
            let streaks = 0.18 * a(k) + 0.28 * b(k) + 0.30 * c(k) + 0.24 * d(k);
            let big = big(k);
            let thread = |v: f64| 1.0 - (v * 2.0 - 1.0).abs();
            let v = (0.20
                + 1.15 * sm(0.33, 0.70, streaks)
                + 1.1 * thread(bright(k)).powi(10) * sm(0.3, 0.7, big))
                * (1.0 - 0.72 * thread(gaps(k)).powi(7))
                * (0.55 + 0.85 * sm(0.2, 0.8, big))
                * (0.52 + 0.96 * sm(0.22, 0.78, 0.6 * e(k) + 0.4 * f(k)));
            v as f32
        };
        (0..TW).map(at).collect::<Vec<f32>>()
    })
    .concat();
    let soft = spread(3, |m| {
        let reach = [4usize, 9, 16][m];
        let row = |i: usize| &out[i.min(TR - 1) * TW..][..TW];
        let mut sum = vec![0.0f64; TW];
        // rows above the first count as the first
        for i in 0..=2 * reach {
            for (s, v) in sum.iter_mut().zip(row(i.saturating_sub(reach))) {
                *s += *v as f64;
            }
        }
        let mut to = Vec::with_capacity(TW * TR);
        for i in 0..TR {
            to.extend(sum.iter().map(|s| (s / (2 * reach + 1) as f64) as f32));
            let (new, old) = (row(i + reach + 1), row(i.saturating_sub(reach)));
            for ((s, a), b) in sum.iter_mut().zip(new).zip(old) {
                *s += *a as f64 - *b as f64;
            }
        }
        to
    });
    out.extend(soft.into_iter().flatten());
    out
}

fn gas_at(gas: &[f32], lr: f64, ph: f64, soft: usize) -> f64 {
    let y = ((lr - L0) * (TR as f64 / (L1 - L0))).clamp(0.0, (TR - 2) as f64);
    let x = ph * (TW as f64 / TAU);
    let left = down(x);
    let (i, k) = (y as usize, left as usize & (TW - 1));
    let (f, g, next) = (y - i as f64, x - left as f64, (k + 1) & (TW - 1));
    let rows = &gas[(soft * TR + i) * TW..][..2 * TW];
    let at = |o: usize| rows[o + k] as f64 * (1.0 - g) + rows[o + next] as f64 * g;
    at(0) * (1.0 - f) + at(TW) * f
}

/// Twice the average over a square, `r` cells to each side.
fn blur(a: &mut [f32], tmp: &mut [f32], r: usize) {
    let n = (2 * r + 1) as f64;
    for _ in 0..2 {
        for (a, to) in a.as_chunks::<W>().0.iter().zip(tmp.as_chunks_mut::<W>().0) {
            let mut s: f64 = (0..=2 * r).map(|d| a[d.saturating_sub(r)] as f64).sum();
            for x in 0..W {
                to[x] = (s / n) as f32;
                s += a[(x + r + 1).min(W - 1)] as f64 - a[x.saturating_sub(r)] as f64;
            }
        }
        let mut sum = [0.0f64; W];
        for d in 0..=2 * r {
            for (s, v) in sum.iter_mut().zip(&tmp[d.saturating_sub(r) * W..]) {
                *s += *v as f64;
            }
        }
        for y in 0..H {
            let (new, old) = ((y + r + 1).min(H - 1) * W, y.saturating_sub(r) * W);
            for x in 0..W {
                a[y * W + x] = (sum[x] / n) as f32;
                sum[x] += tmp[new + x] as f64 - tmp[old + x] as f64;
            }
        }
    }
}

/// The sky: a band of far starlight and dust, seen through the lens.
const SKW: usize = 512;
const SKH: usize = 256;

fn far_sky() -> Vec<f32> {
    let [w8, w14, w20, w30, w34, w80] = [8, 14, 20, 30, 34, 80].map(|f| Weave::new(f, SKW));
    let (bend, edge) = (w8.row(3.0), w30.row(9.0));
    let mut out = Vec::with_capacity(SKW * SKH);
    for y in 0..SKH {
        let y = y as f64;
        let lat = (y / SKH as f64 - 0.5) * PI;
        let (a, b, c) = (
            w14.row(y * 0.055),
            w34.row(y * 0.12 + 50.0),
            w80.row(y * 0.28 + 90.0),
        );
        let dark = w20.row(y * 0.14 + 20.0);
        out.extend((0..SKW).map(|x| {
            let w = lat + 0.16 * (bend(x) - 0.5);
            let f = 0.55 * a(x) + 0.30 * b(x) + 0.15 * c(x);
            let band = (-(w / 0.30).powi(2)).exp();
            let rift = sm(0.10, 0.0, (w + 0.05 * (edge(x) - 0.5)).abs()) * sm(0.35, 0.65, dark(x));
            (band * (0.35 + 0.75 * sm(0.25, 0.8, f)) * (1.0 - 0.6 * rift) + 0.12 * f) as f32
        }));
    }
    out
}

fn sky_at(sky: &[f32], [x, y, z]: [f64; 3], (sw, cw): (f64, f64)) -> f64 {
    let flat = x.hypot(y);
    let k = if flat > 0.0 {
        (1.0 - z * z).max(0.0).sqrt() / flat
    } else {
        0.0
    };
    let (x, y) = ((x * cw + y * sw) * k, (y * cw - x * sw) * k);
    // the band lies aslant
    let (z2, y2) = (z * 0.80 + y * 0.60, -z * 0.60 + y * 0.80);
    let u = (y2.atan2(x) / TAU + 1.0) * SKW as f64;
    let v = (z2.clamp(-1.0, 1.0).asin() / PI + 0.5) * (SKH - 1) as f64;
    let (i, k) = (u as usize, v as usize);
    let (f, g) = (u - i as f64, v - k as f64);
    let at = |a: usize, b: usize| sky[b.min(SKH - 1) * SKW + a % SKW] as f64;
    let dust = mix(
        mix(at(i, k), at(i + 1, k), f),
        mix(at(i, k + 1), at(i + 1, k + 1), f),
        g,
    );
    dust as f32 as f64
}

/// How far the sky has turned.
fn yaw(p: f64) -> f64 {
    0.10 - 0.24 * p
}

const LN: usize = 1400;

/// For a star at an angle from the point behind the eye the place on the screen, in masses, whose ray, bent by the hole, ends there.
struct Lens {
    at: Vec<f32>,
    first: f64,
    scale: f64,
}

impl Lens {
    fn new() -> Self {
        // angle swept by the ray, and where it leaves
        let rays: Vec<(f64, f64)> = spread(800 / L, |part| {
            let rho: [f64; L] = std::array::from_fn(|i| {
                5.05 + (((part * L + i) * 2) as f64 / 1599.0).powf(2.2) * 24.0
            });
            let mut path = vec![];
            let end = follow(&rho.map(impact), 0.02, 900, &mut path);
            let mut out = vec![];
            for i in 0..L {
                if end[i] < 900 && path[end[i] + 1][i] <= 0.0 {
                    let (u, nu) = (path[end[i]][i], path[end[i] + 1][i]);
                    let f = (0..end[i]).fold(0.0, |f, _| f + 0.02);
                    out.push((f + 0.02 * u / (u - nu), rho[i]));
                }
            }
            out
        })
        .concat();
        let mut b = rays.len() - 1;
        let first = rays[b].0;
        let scale = LN as f64 / (rays[0].0 - first);
        let mut at: Vec<f32> = (0..=LN)
            .map(|i| {
                let f = first + i as f64 / scale;
                while b > 1 && rays[b - 1].0 < f {
                    b -= 1;
                }
                let (from, to) = (rays[b - 1], rays[b]);
                let way = to.0 - from.0;
                (from.1 + (to.1 - from.1) * cl((f - from.0) / if way == 0.0 { 1.0 } else { way }))
                    as f32
            })
            .collect();
        at.push(at[LN]);
        Lens { at, first, scale }
    }

    fn on_screen(&self, f: f64) -> Option<f64> {
        let q = (f - self.first) * self.scale;
        if !(0.0..LN as f64).contains(&q) {
            return None;
        }
        let i = q as usize;
        let (a, b) = (self.at[i] as f64, self.at[i + 1] as f64);
        Some(a + (b - a) * (q - i as f64))
    }
}

/// Direction and strength.
type Star = [f64; 4];

/// An image of a star.
struct Spot {
    /// Direction from the middle of the hole, and distance.
    x: f64,
    y: f64,
    rho: f64,
    light: f64,
    /// How far it is drawn out around the hole.
    len: f64,
}

/// `second` is the image on the other side of the hole.
fn spot(
    lens: &Lens,
    st: &Star,
    (sw, cw): (f64, f64),
    (cz, cx): (f64, f64),
    second: bool,
) -> Option<Spot> {
    let (x, y, z) = (st[0] * cw - st[1] * sw, st[0] * sw + st[1] * cw, st[2]);
    let (co, ey) = (x * cx + z * cz, -x * cz + z * cx);
    let si = (y * y + ey * ey).sqrt() + 1e-9;
    let th = si.atan2(co);
    let (f, sg) = if second { (TAU - th, -1.0) } else { (th, 1.0) };
    let rho = lens.on_screen(f)?;
    let (a, b) = (lens.on_screen(f - 0.006)?, lens.on_screen(f + 0.006)?);
    let s = f.sin().abs();
    let light = st[3]
        * (rho / D * (a - b).abs() / D / 0.012 / s.max(0.004))
            .min(3.0)
            .powf(0.55);
    (light >= 0.36).then(|| Spot {
        x: sg * y / si,
        y: sg * ey / si,
        rho,
        light,
        len: (rho / D / s.max(0.02) * 0.62).min(3.0),
    })
}

/// The stars that are seen at some time.
fn stars(lens: &Lens) -> Vec<Star> {
    let views: [_; 7] = std::array::from_fn(|q| yaw(q as f64 / 6.0).sin_cos());
    spread(60, |part| {
        let star = |i: i32| {
            let (z, a) = (hash(i, 11) * 2.0 - 1.0, hash(i, 23) * TAU);
            let s = (1.0 - z * z).sqrt();
            [
                s * a.cos(),
                s * a.sin(),
                z,
                (hash(i, 37) + 0.003).powf(-0.55),
            ]
        };
        let seen = |st: &Star| {
            [false, true].into_iter().any(|second| {
                views.iter().any(|&view| {
                    spot(lens, st, view, EL.sin_cos(), second).is_some_and(|o| {
                        (o.x * o.rho * M).abs() < 112.0 && (o.y * o.rho * M).abs() < 75.0
                    })
                })
            })
        };
        (0..500)
            .map(|i| star(part as i32 * 500 + i))
            .filter(seen)
            .collect::<Vec<_>>()
    })
    .concat()
}

fn draw_stars(stars: &[Star], lens: &Lens, p: f64, to: &mut [f32]) {
    to.fill(0.0);
    let (view, tilt, (sr, cr)) = (yaw(p).sin_cos(), EL.sin_cos(), ROLL.sin_cos());
    for st in stars {
        for second in [false, true] {
            let Some(o) = spot(lens, st, view, tilt, second) else {
                continue;
            };
            let n = if o.len > 1.8 { 3 } else { 1 };
            let whole = ((o.light - 0.36).powf(1.25) * 0.62 + 0.10).min(1.5)
                / if n > 1 { 1.25 } else { 1.0 };
            for q in 0..n {
                let m = q as f64 - (n - 1) as f64 / 2.0;
                let a = if m != 0.0 { whole * 0.42 } else { whole };
                let d = m * 0.9 / M;
                let (x, y) = (o.x * o.rho - o.y * d, o.y * o.rho + o.x * d);
                let sx = (x * cr - y * sr) * M + CX - 0.5;
                let sy = -(x * sr + y * cr) * M + CY - 0.5;
                let (i, j) = (down(sx), down(sy));
                if i < 0 || j < 0 || i > W as i64 - 2 || j > H as i64 - 2 {
                    continue;
                }
                let (u, v) = (sm(0.30, 0.70, sx - i as f64), sm(0.30, 0.70, sy - j as f64));
                let c = j as usize * W + i as usize;
                for (c, part) in [
                    (c, a * (1.0 - u) * (1.0 - v)),
                    (c + 1, a * u * (1.0 - v)),
                    (c + W, a * (1.0 - u) * v),
                    (c + W + 1, a * u * v),
                ] {
                    to[c] = (to[c] as f64 + part) as f32;
                }
            }
        }
    }
}

/// The threshold of the dither for each cell of a 4 by 4 square, -0.5 to 0.5.
const BAYER: [u8; 16] = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];
/// Dot sizes in cells.
const R5: [f32; 5] = [0.0, 0.17, 0.27, 0.37, 0.485];

/// A colour and its size of dot.
type Ink = (u32, u8);

struct Inks {
    ground: u32,
    /// What fills the shadow of the hole.
    body: Option<u32>,
    sky: &'static [Ink],
    star: &'static [Ink],
    fire: &'static [Ink],
}

const DARK: Inks = Inks {
    ground: 0x050508,
    body: None,
    sky: &[
        (0x10131f, 1),
        (0x151a2a, 1),
        (0x1a2136, 2),
        (0x242d47, 2),
        (0x323d5b, 2),
    ],
    star: &[
        (0x4a5470, 1),
        (0x7c87a3, 2),
        (0xb9c1d2, 2),
        (0xfff6e4, 3),
        (0xffffff, 4),
    ],
    fire: &[
        (0x26130f, 1),
        (0x321810, 2),
        (0x4a2412, 2),
        (0x653415, 2),
        (0x824818, 3),
        (0xa05f1f, 3),
        (0xbd7829, 3),
        (0xd69238, 3),
        (0xe8ac4e, 4),
        (0xf3c46c, 4),
        (0xf9d791, 4),
        (0xfde7b8, 4),
        (0xfff3dc, 4),
        (0xfffcf6, 4),
    ],
};

const LIGHT: Inks = Inks {
    ground: 0xefe6d3,
    body: Some(0xd3b58b),
    sky: &[(0xe2d5bc, 1), (0xd6c6a8, 1), (0xc9b592, 2)],
    star: &[(0xb9a586, 2), (0x8d795f, 3), (0x4d3d2e, 4)],
    fire: &[
        (0xe0cda8, 1),
        (0xdcc49a, 2),
        (0xd2b07c, 2),
        (0xc89a5c, 3),
        (0xb98040, 3),
        (0xa4662c, 4),
        (0x8b4e20, 4),
        (0x6f3a19, 4),
        (0x532a15, 4),
        (0x392013, 4),
        (0x24150e, 4),
    ],
};

/// How far time runs, and how fast the gas falls in.
const TURN: f64 = 62.0;
const FALL: f64 = 0.0032;

/// Dots of the lettering; `assets/blackhole.py` says how they are packed.
const LOGO: &[u8] = include_bytes!("../assets/blackhole-logo.z");
/// Page pixels to a dot, and the width of the whole name.
const PITCH: f64 = 2.6;
const WIDTH: f64 = 124.0 * PITCH;

pub struct Port {
    trace: Trace,
    gas: Vec<f32>,
    sky: Vec<f32>,
    lens: Lens,
    stars: Vec<Star>,
    /// Light on the ring and the cells inside it, in the light and in the dark version.
    rings: [(Vec<f32>, Vec<bool>); 2],
    /// From the middle and from the baseline, and the radius, in page pixels.
    logo: Vec<[f64; 3]>,
    heat: Vec<f32>,
    glow: Vec<f32>,
    star: Vec<f32>,
    tmp: Vec<f32>,
}

impl Port {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        let mut tmp = vec![0.0; N];
        let (trace, lens) = (trace(), Lens::new());
        let logo = unpack(LOGO);
        let n = logo.len() / 4;
        Port {
            rings: [false, true].map(|dark| trace.ring(dark, &mut tmp)),
            trace,
            gas: gas(),
            sky: far_sky(),
            stars: stars(&lens),
            lens,
            logo: (0..n)
                .map(|i| {
                    let [x, y, low, high] = [0, 1, 2, 3].map(|k| logo[k * n + i] as f64);
                    [
                        (x + 0.5) * PITCH - WIDTH / 2.0,
                        (y - 21.5) * PITCH,
                        1.1 + (low + high * 256.0) / 300_000.0,
                    ]
                })
                .collect(),
            heat: vec![0.0; N],
            glow: vec![0.0; N],
            star: vec![0.0; N],
            tmp,
        }
    }

    /// The light in every cell when time has run to `p`.
    fn render(&mut self, dark: bool, p: f64) {
        let tau = TURN * p;
        let turned = (1.0 - (-1.5 * FALL * tau).exp()) / (1.5 * FALL) + 95.0;
        let fallen = FALL * tau;
        let mut from = 0;
        for (j, &to) in self.trace.ends.iter().enumerate() {
            let mut heat = self.rings[dark as usize].0[j];
            for h in &self.trace.hits[from..to as usize] {
                let gas = gas_at(
                    &self.gas,
                    h.lr as f64 + fallen,
                    h.ph as f64 - h.om as f64 * turned,
                    h.soft as usize,
                );
                heat = (heat as f64 + h.w as f64 * gas) as f32;
            }
            // the arch never touches the frame
            if let Some(k) = [0.30, 0.55, 0.85].get(j / W) {
                heat = (heat as f64 * k) as f32;
            }
            self.heat[j] = heat;
            self.glow[j] = heat.min(1.6);
            from = to as usize;
        }
        blur(&mut self.glow, &mut self.tmp, 4);
        draw_stars(&self.stars, &self.lens, p, &mut self.star);
    }
}

impl Theme for Port {
    fn id(&self) -> &'static str {
        "blackhole"
    }

    fn name(&self) -> &'static str {
        "Black hole"
    }

    fn credit(&self) -> &'static str {
        "An original picture, computed. Studied, not copied: J.-P. Luminet's ink-dot plate of 1979, J. Schnittman's NASA visualisation \
         (SVS 13326), James et al. 2015 (arXiv 1502.03808), Hubble's Einstein rings. The idea of printing a scene as dots was learned \
         from ascii.rest (MIT); scene and code are our own. Logo: Julius Sans One, Luciano Vergara (OFL)."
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
                page: hex(0x050507),
                field: hex(0x100f12),
                text: hex(0xf2e8d5),
                dim: hex(0x857c70),
                accent: hex(0xf0b45a),
                cursor: hex(0xf0b45a),
            }
        } else {
            Look {
                page: hex(0xf1e9d8),
                field: hex(0xe7dcc5),
                text: hex(0x2a2018),
                dim: hex(0x7a6a55),
                accent: hex(0xa3531a),
                cursor: hex(0xa3531a),
            }
        }
    }

    fn logo(&self, dark: bool, t: f64) -> Logo {
        let ink: Rgb = hex(if dark { 0xf6e6c4 } else { 0x3a2a1c });
        let dots = self.logo.iter().filter_map(|&[x, y, r]| {
            let alpha = cl((t - 0.55 * (x + WIDTH / 2.0) / WIDTH) / 0.4);
            (alpha > 0.0).then_some(LogoDot {
                x: x as f32,
                y: y as f32,
                r: r as f32,
                ink,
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
        let p = clock(t);
        self.render(dark, p);
        let ink = if dark { &DARK } else { &LIGHT };
        let (disc, view) = (&self.rings[dark as usize].1, yaw(p).sin_cos());
        plate.clear(hex(ink.ground));
        for j in 0..N {
            let (x, y) = (j % W, j / W);
            let b = (BAYER[(y & 3) * 4 + (x & 3)] as f64 + 0.5) / 16.0 - 0.5;
            let mut put = |(c, r): Ink| plate.mark(x, y, R5[r as usize], hex(c), Shape::Soft);
            let body = ink.body.filter(|_| disc[j]).map(|c| (c, 4));
            let veil = self.trace.veil[j] as f64;
            let h = self.heat[j] as f64 + 0.16 * self.glow[j] as f64 * self.trace.open[j] as f64;
            let f = 1.0 - (-1.75 * h).exp();
            let (inks, l) = if f > 0.055 + 0.03 * b {
                (ink.fire, (f - 0.05) * 1.08)
            } else if veil > 0.4 {
                let s = self.star[j] as f64 * veil;
                if s > 0.16 {
                    let last = (ink.star.len() - 1) as f64;
                    let l = ((s - 0.16) * 0.86).min(1.0);
                    put(ink.star[round(l * last).clamp(0.0, last) as usize]);
                    continue;
                }
                (
                    ink.sky,
                    sky_at(&self.sky, self.trace.sky[j], view) * 0.75 * veil,
                )
            } else {
                if let Some(body) = body {
                    put(body);
                }
                continue;
            };
            let last = (inks.len() - 1) as f64;
            let q = round(l * last + b * 0.75).clamp(0.0, last) as usize;
            match body {
                Some(body) if f <= 0.055 + 0.03 * b || q < 3 || l * last < 2.6 => put(body),
                _ => put(inks[q]),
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

    /// These plates were compared with the original pixel by pixel: none was more than 1 of 255 away.
    #[test]
    fn plates_stay_as_approved() {
        let mut port = Port::new();
        for (dark, t, want) in [
            (true, 0.3, 0xe358_0e4f_a1ef_c440),
            (true, 6.5, 0xf11f_73b3_b0c6_22f7),
            (true, 13.0, 0x5a08_2d00_1d9b_3439),
            (false, 10.0, 0xcf22_ca5c_8e9a_0604),
            (false, 17.5, 0x1779_5c25_7ae4_5894),
        ] {
            let got = of_plate(&plate(&mut port, dark, t));
            assert_eq!(got, want, "dark {dark}, t {t}: {got:#x}");
        }
    }

    #[test]
    fn loop_closes() {
        let mut port = Port::new();
        let first = plate(&mut port, true, 0.0).marks;
        // it rests before the seam and after it
        for t in [0.5, 23.5, 23.999, 24.0, 48.0] {
            assert!(plate(&mut port, true, t).marks == first, "{t}");
        }
        for t in [3.25, 11.5, 20.0] {
            let there = plate(&mut port, true, t).marks;
            assert!(
                there != first && plate(&mut port, true, t + LOOP).marks == there,
                "{t}"
            );
        }
        // and no jump on the way: time runs smoothly to the seam from both sides
        assert!(
            clock(0.7) < 1e-4 && clock(23.3) < 1e-4 && clock(11.9) > 0.9999 && clock(13.5) > 0.9999
        );
    }

    #[test]
    fn plate_does_not_depend_on_what_came_before() {
        let (mut port, mut plates) = (Port::new(), vec![]);
        for (dark, t) in [(false, 12.0), (true, 2.0), (false, 20.0), (false, 12.0)] {
            plates.push(plate(&mut port, dark, t).marks);
        }
        assert!(plates[0] == plates[3] && plates[0] == plate(&mut Port::new(), false, 12.0).marks);
    }

    #[test]
    fn name_writes_itself_and_rests() {
        let port = Port::new();
        assert!(port.logo(true, 0.0).0.is_empty());
        let half = port.logo(true, 0.3).0.len();
        let done = port.logo(true, 0.95).0;
        assert!(half > 0 && half < done.len());
        assert_eq!(done.len(), 1082);
        assert!(
            done.iter()
                .all(|d| d.alpha == 1.0 && d.x.abs() < 161.2 && (-57.2..0.0).contains(&d.y))
        );
        assert_eq!(done, port.logo(true, 9.0).0);
    }
}
