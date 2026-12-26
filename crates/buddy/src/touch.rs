//! What the picture does under the mouse: `poke`, `touch` and `signal` of docs/design/home-centre/inject.html. Dots are moved as whole cells
//! and new ones laid over them, so the picture stays made of dots.

use rw_themes::{H, Mark, Plate, Rgb, Shape, W};
use std::f32::consts::TAU;

#[derive(Clone, Copy, PartialEq)]
enum Way {
    /// Rings on water, with light on their crests.
    Ripple,
    /// Wider and drier.
    Push,
    /// The paint turns around the place.
    Swirl,
    /// Nothing moves; light runs along the lines of the drawing.
    Signal,
}

fn way(id: &str) -> Way {
    match id {
        "starry" | "blackhole" | "collision" => Way::Swirl,
        "fuji" | "almond" | "crane" | "nebula" => Way::Push,
        "neurons" | "leonardo" => Way::Signal,
        _ => Way::Ripple,
    }
}

struct Ring {
    x: f32,
    y: f32,
    t: f64,
    strength: f32,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Path {
    #[default]
    Free,
    Star,
    /// Down into a hole, faster and faster.
    Fall,
    Spin,
}

/// A dot on its own way.
#[derive(Clone, Copy, Default)]
struct Bit {
    x: f32,
    y: f32,
    t: f64,
    vx: f32,
    vy: f32,
    ox: f32,
    oy: f32,
    g: f32,
    drag: f32,
    sway: f32,
    phase: f32,
    life: f32,
    ink: Rgb,
    r: f32,
    path: Path,
    glint: bool,
    ring: bool,
    bird: bool,
}

struct Signal {
    /// Cells by their distance from the place that was touched.
    by: Vec<Vec<u16>>,
    t: f64,
}

#[derive(Default)]
pub struct Touch {
    rings: Vec<Ring>,
    bits: Vec<Bit>,
    signals: Vec<Signal>,
    seed: u32,
    /// Where the content of each cell comes from, the cells that differ, and the light on them.
    from: Vec<u16>,
    moved: Vec<(u16, f32)>,
}

const RING: f64 = 3.4;

fn hex(c: u32) -> Rgb {
    [(c >> 16) as u8, (c >> 8) as u8, c as u8]
}

pub fn mix(a: Rgb, b: Rgb, k: f32) -> Rgb {
    std::array::from_fn(|i| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * k).round() as u8)
}

impl Touch {
    pub fn alive(&self) -> bool {
        !(self.rings.is_empty() && self.bits.is_empty() && self.signals.is_empty())
    }

    pub fn clear(&mut self) {
        self.rings.clear();
        self.bits.clear();
        self.signals.clear();
    }

    fn any(&mut self, a: f32, b: f32) -> f32 {
        self.seed = self
            .seed
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        a + (b - a) * (self.seed >> 8) as f32 / (1 << 24) as f32
    }

    fn ring(&mut self, x: f32, y: f32, t: f64, strength: f32) {
        if self.rings.len() > 8 {
            self.rings.remove(0);
        }
        self.rings.push(Ring { x, y, t, strength });
    }

    /// The pointer went over it.
    pub fn wake(&mut self, id: &str, x: f32, y: f32, t: f64) {
        if way(id) == Way::Ripple && x > 0.0 && y > 0.0 && x < W as f32 && y < H as f32 {
            self.ring(x, y, t, 0.38);
        }
    }

    /// A click on a place in cells. `seen` is the light of every cell now.
    pub fn poke(&mut self, id: &str, dark: bool, x: f32, y: f32, t: f64, seen: &[Rgb]) {
        if !(0.0..=W as f32).contains(&x) || !(0.0..=H as f32).contains(&y) {
            return;
        }
        if way(id) == Way::Signal {
            return self.signal(id, dark, x, y, t, seen);
        }
        self.ring(x, y, t, 1.0);
        let new = Bit {
            x,
            y,
            t,
            ..Default::default()
        };
        let pick = |list: &[u32], i: usize| hex(list[i % list.len()]);
        let n = |id: &str| match id {
            "koi" => 7,
            "starry" => 31,
            "wave" | "collision" => 34,
            "fuji" => 9,
            "almond" => 16,
            "monet" => 20,
            "glass" | "crane" => 13,
            "blackhole" => 30,
            "nebula" => 25,
            _ => 0,
        };
        for i in 0..n(id) {
            let turn = |of: f32| i as f32 / of * TAU;
            let b = match id {
                "koi" => Bit {
                    vx: self.any(-3.0, 3.0),
                    vy: self.any(-2.0, 2.0),
                    life: self.any(4.0, 7.0),
                    ink: hex(0xe0a050),
                    r: 0.42,
                    drag: 2.5,
                    ..new
                },
                "starry" if i < 26 => {
                    let q = if i % 2 == 1 { 3.2 } else { 6.0 };
                    let (oy, ox) = turn(26.0).sin_cos();
                    let ink = hex(if i % 2 == 1 { 0xffe27a } else { 0xe9efb0 });
                    Bit {
                        ox: ox * q,
                        oy: oy * q,
                        path: Path::Star,
                        life: 6.0,
                        ink,
                        r: 0.5,
                        ..new
                    }
                }
                "starry" => {
                    let (k, ink) = (i - 26, hex(0xfff6c4));
                    let (ox, oy) = ((k % 3) as f32 - 1.0, (k / 3) as f32 - 0.5);
                    Bit {
                        ox,
                        oy,
                        path: Path::Star,
                        life: 6.0,
                        ink,
                        r: 0.55,
                        ..new
                    }
                }
                "wave" => Bit {
                    vx: self.any(-13.0, 13.0),
                    vy: self.any(-26.0, -8.0),
                    g: 34.0,
                    life: self.any(1.0, 1.9),
                    ink: hex(if i % 4 > 0 { 0xfdf6e4 } else { 0xc4d9cc }),
                    r: self.any(0.28, 0.5),
                    ..new
                },
                "fuji" => Bit {
                    vx: 9.0 + self.any(-0.3, 0.3),
                    vy: -1.6,
                    bird: true,
                    ox: -(i as f32 - 4.0).abs() * 3.2,
                    oy: (i as f32 - 4.0) * 2.1,
                    phase: self.any(0.0, 6.0),
                    life: 9.0,
                    ink: hex(if dark { 0xf1e6cd } else { 0x17264f }),
                    r: 0.4,
                    ..new
                },
                "almond" => Bit {
                    vx: self.any(-5.0, 8.0),
                    vy: self.any(-7.0, 3.0),
                    g: 2.2,
                    sway: self.any(1.0, 3.0),
                    phase: self.any(0.0, 6.0),
                    life: self.any(3.0, 6.0),
                    ink: pick(&[0xfffaf3, 0xf6dcd8, 0xf9ede7], i),
                    r: self.any(0.35, 0.55),
                    ..new
                },
                "monet" => Bit {
                    ox: self.any(-9.0, 9.0),
                    oy: self.any(-2.4, 2.4),
                    glint: true,
                    phase: self.any(0.0, 6.0),
                    life: self.any(1.5, 3.2),
                    ink: hex(if i % 3 > 0 { 0xff8a55 } else { 0xffd0a8 }),
                    r: 0.45,
                    ..new
                },
                "glass" => Bit {
                    vx: self.any(-1.5, 1.5),
                    vy: self.any(-13.0, -6.0),
                    sway: self.any(0.6, 1.6),
                    phase: self.any(0.0, 6.0),
                    life: self.any(4.0, 7.0),
                    ink: hex(if dark { 0xd8fff6 } else { 0xffffff }),
                    r: self.any(0.24, 0.6),
                    ring: true,
                    ..new
                },
                "crane" if i == 0 => Bit {
                    life: 12.0,
                    ink: hex(0xe8452c),
                    r: 0.6,
                    ..new
                },
                "crane" => Bit {
                    vx: self.any(-4.0, 4.0),
                    vy: self.any(-5.0, 0.0),
                    g: 1.4,
                    sway: self.any(1.0, 2.4),
                    phase: self.any(0.0, 6.0),
                    life: self.any(2.5, 5.0),
                    ink: hex(if dark { 0xe9e5db } else { 0x2a2724 }),
                    r: self.any(0.2, 0.42),
                    ..new
                },
                "blackhole" => Bit {
                    path: Path::Fall,
                    phase: turn(30.0),
                    ox: self.any(9.0, 15.0),
                    life: self.any(2.2, 3.6),
                    ink: if dark {
                        pick(&[0xfff3d6, 0xffc977, 0xff9a4a], i)
                    } else {
                        hex(0x5a3a1c)
                    },
                    r: self.any(0.26, 0.46),
                    ..new
                },
                "collision" => Bit {
                    path: Path::Spin,
                    phase: turn(34.0) * 2.0 + (i % 2) as f32 * TAU / 2.0,
                    ox: 1.0 + i as f32 * 0.26,
                    life: self.any(4.0, 6.5),
                    ink: match (i < 9, dark) {
                        (true, _) => hex(0xffe0a6),
                        (_, true) => pick(&[0xa9c8ff, 0xe8f0ff, 0xff9dbb], i),
                        _ => pick(&[0x2b4a8c, 0x6a4a8a, 0xb04a68], i),
                    },
                    r: 0.5 - i as f32 * 0.006,
                    ..new
                },
                _ => {
                    // nebula: a star with four rays
                    let (q, middle) = ((i / 4 + 1) as f32, i == 24);
                    let (ox, oy) = [(q, 0.0), (-q, 0.0), (0.0, q), (0.0, -q)][i % 4];
                    let near = q < 3.0 || middle;
                    Bit {
                        ox: if middle { 0.0 } else { ox },
                        oy: if middle { 0.0 } else { oy },
                        path: Path::Star,
                        life: 6.0,
                        ink: hex(match (dark, near) {
                            (true, true) => 0xffffff,
                            (true, false) => 0xffd9b0,
                            (false, true) => 0x5b2410,
                            (false, false) => 0xa8512a,
                        }),
                        r: if middle { 0.62 } else { 0.54 - q * 0.055 },
                        ..new
                    }
                }
            };
            self.bits.push(b);
        }
        let most = self.bits.len().saturating_sub(400);
        self.bits.drain(..most);
    }

    /// Finds the lines of the drawing and how far each part of them is from the place.
    fn signal(&mut self, id: &str, dark: bool, x: f32, y: f32, t: f64, seen: &[Rgb]) {
        let paper: [u8; 3] = std::array::from_fn(|c| {
            let mut v: Vec<u8> = seen.iter().step_by(7).map(|p| p[c]).collect();
            v.sort_unstable();
            v[v.len() / 2]
        });
        // How far each cell stands out from the paper: lighter in the dark, darker in the light.
        let light = |p: &Rgb| p[0] as f32 + p[1] as f32 * 2.0 + p[2] as f32;
        let sign = if dark { 0.25 } else { -0.25 };
        let out: Vec<f32> = seen
            .iter()
            .map(|p| (light(p) - light(&paper)) * sign)
            .collect();
        let mut sorted = out.clone();
        sorted.sort_unstable_by(f32::total_cmp);
        let least = sorted[W * H * 985 / 1000] * if id == "leonardo" { 0.62 } else { 0.30 };
        let on: Vec<bool> = out.iter().map(|&v| v > least).collect();
        let far = |i: usize| ((i % W) as f32 - x).hypot((i / W) as f32 - y);
        let near = (0..W * H)
            .filter(|&i| on[i])
            .min_by(|&a, &b| far(a).total_cmp(&far(b)));
        let Some(first) = near.filter(|&i| far(i) <= 30.0) else {
            return;
        };
        let mut dist = vec![u16::MAX; W * H];
        dist[first] = 0;
        let mut list = vec![first];
        let mut at = 0;
        let mut by: Vec<Vec<u16>> = vec![];
        while at < list.len() {
            let i = list[at];
            at += 1;
            let d = dist[i] as usize;
            if by.len() <= d {
                by.resize(d + 1, vec![]);
            }
            by[d].push(i as u16);
            for dy in -2i32..=2 {
                for dx in -2i32..=2 {
                    let (u, v) = ((i % W) as i32 + dx, (i / W) as i32 + dy);
                    if u < 0 || v < 0 || u >= W as i32 || v >= H as i32 {
                        continue;
                    }
                    let k = v as usize * W + u as usize;
                    if on[k] && dist[k] == u16::MAX {
                        dist[k] = (d as i32 + dx.abs().max(dy.abs())) as u16;
                        list.push(k);
                    }
                }
            }
        }
        if self.signals.len() > 3 {
            self.signals.remove(0);
        }
        self.signals.push(Signal { by, t });
    }

    fn shift(&mut self, x: i32, y: i32, dx: f32, dy: f32, light: f32) {
        let round = |v: f32| (v + 0.5).floor() as i32;
        let (dx, dy) = (round(dx), round(dy));
        if x < 0 || y < 0 || x >= W as i32 || y >= H as i32 || (dx == 0 && dy == 0 && light == 0.0)
        {
            return;
        }
        let k = y as usize * W + x as usize;
        if self.from[k] != u16::MAX {
            return;
        }
        let (u, v) = (
            (x + dx).clamp(0, W as i32 - 1),
            (y + dy).clamp(0, H as i32 - 1),
        );
        self.from[k] = (v as usize * W + u as usize) as u16;
        self.moved.push((k as u16, light.min(0.55)));
    }

    /// Changes `plate` to how it looks at `t`. `seen` is the light of its cells.
    pub fn apply(&mut self, id: &str, dark: bool, t: f64, plate: &mut Plate, seen: &[Rgb]) {
        let way = way(id);
        self.rings.retain(|q| t - q.t <= RING);
        self.bits.retain(|b| t - b.t <= b.life as f64);
        self.from.clear();
        self.from.resize(W * H, u16::MAX);
        self.moved.clear();
        for q in std::mem::take(&mut self.rings) {
            self.spread(&q, (t - q.t) as f32, way);
            self.rings.push(q);
        }
        if !self.moved.is_empty() {
            let white = hex(if dark || id == "wave" || id == "monet" {
                0xeafff8
            } else {
                0xffffff
            });
            self.carry(plate, white);
        }
        for b in &self.bits {
            fly(b, (t - b.t) as f32, id, plate, seen);
        }
        let (speed, strong) = if id == "neurons" {
            (46.0, 0.95)
        } else {
            (34.0, 0.8)
        };
        self.signals
            .retain(|q| (t - q.t) as f32 * speed <= q.by.len() as f32 + 16.0);
        for q in &self.signals {
            let r = (t - q.t) as f32 * speed;
            for d in (r - 14.0).max(0.0) as usize..=r as usize {
                let f = 1.0 - (r - d as f32) / 14.0;
                let ink = hex(match (f > 0.8, dark) {
                    (true, true) => 0xffffff,
                    (true, false) => 0xd8401f,
                    (false, true) if id == "neurons" => 0xffc56a,
                    (false, true) => 0xffe2a0,
                    (false, false) => 0xc2512c,
                });
                for &k in q.by.get(d).into_iter().flatten() {
                    let i = k as usize;
                    plate.mark(
                        i % W,
                        i / W,
                        0.26 + 0.22 * f,
                        mix(seen[i], ink, f.clamp(0.0, 1.0) * strong),
                        Shape::Round,
                    );
                }
            }
        }
    }

    fn spread(&mut self, q: &Ring, a: f32, way: Way) {
        let push = way == Way::Push;
        let f = q.strength * (1.0 - a / RING as f32).max(0.0);
        if way == Way::Swirl {
            let rr = 17.0 * (a * 2.2).min(1.0);
            for y in -rr as i32..=rr as i32 {
                for x in -rr as i32..=rr as i32 {
                    let (u, v) = (x as f32, y as f32);
                    let d = u.hypot(v);
                    if d > rr || d < 1.0 {
                        continue;
                    }
                    let turn = f * 2.6 * (1.0 - d / rr).powf(1.4) * (a * 1.3).min(1.57).sin();
                    let (s, c) = turn.sin_cos();
                    self.shift(
                        (q.x + u) as i32,
                        (q.y + v) as i32,
                        u * c - v * s - u,
                        u * s + v * c - v,
                        0.0,
                    );
                }
            }
            return;
        }
        let r = a * if push { 26.0 } else { 17.0 };
        let (r0, r1) = ((r - if push { 9.0 } else { 7.0 }).max(0.0), r + 3.0);
        for y in -r1 as i32..=r1 as i32 {
            for x in -r1 as i32..=r1 as i32 {
                let (u, v) = (x as f32, y as f32);
                let d = u.hypot(v);
                if d < r0 || d > r1 || d < 0.5 {
                    continue;
                }
                let h = ((d - r) * 0.95).sin() * (-((d - r + 2.0) / 3.6).powi(2)).exp();
                let k = h * f * if push { 1.6 } else { 2.5 };
                let light = if !push && h > 0.55 { h * f * 0.42 } else { 0.0 };
                self.shift(
                    (q.x + u) as i32,
                    (q.y + v) as i32,
                    u / d * k,
                    v / d * k,
                    light,
                );
            }
        }
    }

    /// Lays the plate down again with the moved cells in their new places, in the same order.
    fn carry(&mut self, plate: &mut Plate, white: Rgb) {
        const NONE: u16 = u16::MAX;
        let old = plate.ground.clone();
        // For every cell, the list of cells that show it now.
        let mut first = vec![NONE; W * H];
        let mut next = vec![NONE; W * H];
        let mut light = vec![0.0f32; W * H];
        for &(k, l) in &self.moved {
            let from = self.from[k as usize] as usize;
            plate.ground[k as usize] = old[from];
            next[k as usize] = first[from];
            first[from] = k;
            light[k as usize] = l;
        }
        let marks = std::mem::replace(&mut plate.marks, Vec::with_capacity(W * H * 2));
        for m in marks {
            let c = m.cell as usize;
            if self.from[c] == NONE {
                plate.marks.push(m);
            }
            let mut to = first[c];
            while to != NONE {
                let l = light[to as usize];
                plate.marks.push(Mark {
                    cell: to,
                    ink: if l > 0.0 { mix(m.ink, white, l) } else { m.ink },
                    ..m
                });
                to = next[to as usize];
            }
        }
    }
}

fn fly(b: &Bit, a: f32, id: &str, plate: &mut Plate, seen: &[Rgb]) {
    let way = if b.drag > 0.0 {
        (1.0 - (-a * b.drag).exp()) / b.drag
    } else {
        a
    };
    let mut x = b.x + b.ox + b.vx * way;
    let mut y = b.y + b.oy + b.vy * way + b.g * a * a / 2.0;
    let mut alpha = ((b.life - a) * 1.4).min(1.0);
    if b.sway > 0.0 {
        x += (a * 2.2 + b.phase).sin() * b.sway;
    }
    let round = |h: f32, q: f32, flat: f32| (b.x + h.cos() * q, b.y + h.sin() * q * flat);
    match b.path {
        Path::Free => {}
        Path::Fall => {
            let u = (a / b.life).min(1.0);
            (x, y) = round(
                b.phase + 9.0 * u / (0.35 + 1.0 - u),
                b.ox * (1.0 - u).powf(0.6),
                0.55,
            );
        }
        Path::Spin => {
            (x, y) = round(
                b.phase + a * 2.6 / (0.6 + b.ox * 0.16),
                b.ox * (a * 1.8).min(1.0),
                0.62,
            )
        }
        Path::Star => {
            let k = (a * 2.5).min(1.0) * (0.86 + 0.14 * (a * 3.0).sin());
            (x, y) = (b.x + b.ox * k, b.y + b.oy * k);
        }
    }
    if b.glint {
        alpha *= 0.5 + 0.5 * (a * 7.0 + b.phase).sin();
    }
    if b.g > 0.0 && id == "wave" && y > 96.0 {
        return;
    }
    let (cx, cy) = ((x + 0.5).floor() as i32, (y + 0.5).floor() as i32);
    let mut dot = |x: i32, y: i32| {
        if x < 0 || y < 0 || x >= W as i32 || y >= H as i32 || alpha < 0.02 {
            return;
        }
        let (x, y) = (x as usize, y as usize);
        let under = seen[y * W + x];
        let ink = mix(under, b.ink, alpha);
        if b.ring && b.r > 0.42 {
            plate.mark(x, y, b.r + 0.1, ink, Shape::Round);
            plate.mark(x, y, b.r - 0.1, under, Shape::Round);
        } else {
            plate.mark(x, y, b.r, ink, Shape::Round);
        }
    };
    if b.bird {
        let wing = if (a * 9.0 + b.phase).sin() > 0.0 {
            -1
        } else {
            0
        };
        for (u, v) in [(0, 0), (-1, wing), (1, wing)] {
            dot(cx + u, cy + v);
        }
    } else {
        dot(cx, cy);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_theme_answers_a_click_and_comes_to_rest() {
        for id in rw_themes::THEMES.iter().map(|t| t.0).chain(["unheard of"]) {
            for dark in [true, false] {
                let mut plate = Plate::default();
                plate.clear([20; 3]);
                (0..W * H).for_each(|i| {
                    plate.mark(i % W, i / W, 0.3, [(i % 251) as u8, 90, 200], Shape::Round)
                });
                let seen: Vec<Rgb> = (0..W * H)
                    .map(|i| {
                        if (i / W % 9 < 2) == dark {
                            [250; 3]
                        } else {
                            [20; 3]
                        }
                    })
                    .collect();
                let mut t = Touch::default();
                t.poke(id, dark, 199.9, 1.0, 5.0, &seen);
                t.poke(id, dark, 100.0, 50.0, 5.0, &seen);
                t.poke(id, dark, 300.0, 50.0, 5.0, &seen);
                assert!(t.alive(), "{id}");
                let mut differs = false;
                for i in 0..200 {
                    let mut p = plate.clone();
                    t.apply(id, dark, 5.0 + i as f64 / 12.0, &mut p, &seen);
                    differs |= p.marks != plate.marks;
                    assert!(p.marks.iter().all(|m| (m.cell as usize) < W * H));
                }
                assert!(differs && !t.alive(), "{id}");
            }
        }
    }
}
