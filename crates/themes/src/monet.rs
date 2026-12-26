//! Impression, Sunrise. The original is docs/design/themes/monet.html.
//!
//! The page counts in `f64` and so does this file, in the page's order. The sines whose phase is a part that moves plus a
//! part that stands are taken apart (`sin(a + b) = sin a cos b + cos a sin b`), the standing parts are counted once.

use crate::kit::{hex, unpack};
use crate::{H, Logo, LogoDot, Look, Plate, Rgb, Shape, Theme, W};
use std::f64::consts::{PI, TAU};

const LOOP: f64 = 28.0;
/// The page opens with the sun already on its way.
const OPEN: f64 = 7.6;

/// The painting's sheet: its light, the harbour, the dashes on the water, and at the right the boats and strokes.
const AW: usize = 560;
const AH: usize = 720;
/// Samples of a frame, two by two to a dot.
const SW: usize = W * 2;
const SH: usize = H * 2;

/// The size of the lettering's grid and the width of the name, in page pixels.
const LG: f64 = 2.6;
const LW: f64 = 291.2;
/// The name writes itself in from left to right in this many steps.
const BANDS: f64 = 12.0;

const RAD: [f64; 6] = [0.0, 0.20, 0.29, 0.38, 0.47, 0.555];

type C3 = [f64; 3];

/// What the two hours are made of: asleep and awake.
struct Hues {
    n0: C3,
    n1: C3,
    h0: C3,
    h1: C3,
    m0: C3,
    m1: C3,
    boat: C3,
    far: C3,
}

const DARK: Hues = Hues {
    n0: [20.0, 38.0, 64.0],
    n1: [92.0, 120.0, 160.0],
    h0: [8.0, 20.0, 38.0],
    h1: [16.0, 56.0, 88.0],
    m0: [74.0, 100.0, 142.0],
    m1: [158.0, 166.0, 204.0],
    boat: [5.0, 13.0, 24.0],
    far: [14.0, 40.0, 58.0],
};
const LIGHT: Hues = Hues {
    n0: [58.0, 98.0, 138.0],
    n1: [168.0, 199.0, 222.0],
    h0: [30.0, 66.0, 100.0],
    h1: [38.0, 90.0, 120.0],
    m0: [150.0, 184.0, 212.0],
    m1: [214.0, 216.0, 232.0],
    boat: [14.0, 40.0, 54.0],
    far: [24.0, 66.0, 84.0],
};

const SUN: [u32; 2] = [0xff7440, 0xee5526];
const LETTERS: [u32; 2] = [0xd3dee6, 0x2b5169];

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

fn sin(v: f64) -> f64 {
    v.sin()
}

fn blend(px: &mut [Row; 3], x: usize, to: C3, k: f64) {
    for q in 0..3 {
        px[q][x] = mix(px[q][x], to[q], k);
    }
}

fn hash(x: i32, y: i32) -> f64 {
    let h = x
        .wrapping_mul(374_761_393)
        .wrapping_add(y.wrapping_mul(668_265_263));
    let h = (h ^ ((h as u32) >> 13) as i32).wrapping_mul(1_274_126_177) as u32;
    (h ^ (h >> 16)) as f64 / 4_294_967_296.0
}

/// Value noise along one line, `x` growing with each call: the four corners are kept while the cell lasts.
struct Line {
    j: i32,
    v: f64,
    i: i32,
    at: [f64; 4],
}

impl Line {
    fn new(y: f64) -> Self {
        let g = y - y.floor();
        Line {
            j: y.floor() as i32,
            v: g * g * (3.0 - 2.0 * g),
            i: i32::MIN,
            at: [0.0; 4],
        }
    }

    fn noise(&mut self, x: f64) -> f64 {
        let i = x.floor() as i32;
        if i != self.i {
            self.i = i;
            self.at = [(i, 0), (i + 1, 0), (i, 1), (i + 1, 1)].map(|(i, dj)| hash(i, self.j + dj));
        }
        let (f, v, [a, b, c, d]) = (x - i as f64, self.v, self.at);
        let u = f * f * (3.0 - 2.0 * f);
        a + (b - a) * u + (c - a) * v + (a - b - c + d) * u * v
    }
}

/// 13 s forward, 3 s of rest, 10.5 s back by the same way, 1.5 s of rest.
fn clock(t: f64) -> f64 {
    let ease = |k: f64| k * k * k * (k * (k * 6.0 - 15.0) + 10.0);
    let glide = |k: f64| mix(ease(k), k * k * (3.0 - 2.0 * k), 0.9);
    let t = (((t + OPEN) % LOOP) + LOOP) % LOOP;
    if t < 13.0 {
        glide(t / 13.0)
    } else if t < 16.0 {
        1.0
    } else if t < 26.5 {
        1.0 - glide((t - 16.0) / 10.5)
    } else {
        0.0
    }
}

/// Sine and cosine of a phase that stands still, so that a moving one can be added.
#[derive(Clone, Copy)]
struct Turn(f64, f64);

impl Turn {
    fn new(v: f64) -> Self {
        Turn(v.sin(), v.cos())
    }
}

type Row = [f64; SW];

/// The same for a whole row of samples.
struct Turns {
    sin: Row,
    cos: Row,
}

impl Turns {
    fn new(f: impl Fn(f64) -> f64) -> Self {
        Turns {
            sin: std::array::from_fn(|x| f(x as f64).sin()),
            cos: std::array::from_fn(|x| f(x as f64).cos()),
        }
    }

    fn sin(&self, x: usize, by: Turn) -> f64 {
        self.sin[x] * by.1 + self.cos[x] * by.0
    }
}

/// What only the column decides.
struct Columns {
    edge: Row,
    /// `1 - 0.12 * ((X - 225) / 225)^2`
    side: Row,
    cola: Turns,
    x03: Turns,
    x02: Turns,
    x085: Turns,
    x043: Turns,
    x045: Turns,
    x13: Turns,
    x17: Turns,
    x2: Turns,
}

/// What only the place decides, for one row.
struct Still {
    /// How far from the sunrise: the warmth travels outward through sky and water.
    far: Row,
    gleam: Turns,
    glow: Turns,
}

pub struct Port {
    sheet: Vec<Rgb>,
    /// For each row of the sheet, the strongest harbour or dash on it and the next one.
    top: Vec<f64>,
    columns: Box<Columns>,
    still: Vec<Still>,
    bayer: [f64; 64],
    /// Dark then light, for each place of the dither: how far from the ground a colour must be for sizes two to five.
    sizes: [[[f64; 4]; 64]; 2],
    /// Dark then light: 32 inks for each of 13 moments of the sunrise.
    inks: [Vec<[Rgb; 32]>; 2],
    /// Each dot, which of twelve bands it comes in with, and whether it belongs to the sun over the i.
    letters: Vec<(LogoDot, f64, bool)>,
    mist: Vec<f64>,
    /// Red, green and blue of each row.
    rgb: Vec<[[f32; W]; 3]>,
    near: Vec<u8>,
}

/// The sheet is kept as the brightness and the two half-sized colour planes of the page's WebP, each the difference from
/// a guess by its neighbours. This is the decoder's own way back to colours, smoothed colour planes included, so the result is
/// the page's to the bit.
fn sheet(data: &[u8]) -> Vec<Rgb> {
    let data = unpack(data);
    let mut from = 0;
    let mut plane = |w: usize, h: usize| {
        let mut p = data[from..from + w * h].to_vec();
        from += w * h;
        for y in 0..h {
            for x in 0..w {
                let a = if x > 0 { p[y * w + x - 1] } else { 0 };
                let b = if y > 0 { p[(y - 1) * w + x] } else { 0 };
                let c = if x > 0 && y > 0 {
                    p[(y - 1) * w + x - 1]
                } else {
                    0
                };
                let guess = if c >= a.max(b) {
                    a.min(b)
                } else if c <= a.min(b) {
                    a.max(b)
                } else {
                    a.wrapping_add(b).wrapping_sub(c)
                };
                p[y * w + x] = p[y * w + x].wrapping_add(guess);
            }
        }
        p
    };
    let (cw, ch) = (AW / 2, AH / 2);
    let (light, us, vs) = (plane(AW, AH), plane(cw, ch), plane(cw, ch));
    // a colour plane at full size: nine, three, three and one sixteenth of the four nearest, rounded as libwebp does
    let wide = |p: &[u8], x: usize, y: usize| {
        let at = |i: usize, j: usize| p[j * cw + i] as i32;
        let (i, j) = (x / 2, y / 2);
        let k = if y % 2 == 1 {
            (j + 1).min(ch - 1)
        } else {
            j.saturating_sub(1)
        };
        if x == 0 || x == AW - 1 {
            return (3 * at(i, j) + at(i, k) + 2) >> 2;
        }
        let l = if x % 2 == 1 { i + 1 } else { i - 1 };
        let (own, side, over, cross) = (at(i, j), at(l, j), at(i, k), at(l, k));
        (((own + side + over + cross + 8 + 2 * (side + over)) >> 3) + own) >> 1
    };
    let mut out = Vec::with_capacity(AW * AH);
    for y in 0..AH {
        for x in 0..AW {
            let hi = |v: i32, c: i32| (v * c) >> 8;
            let (l, u, v) = (
                hi(light[y * AW + x] as i32, 19077),
                wide(&us, x, y),
                wide(&vs, x, y),
            );
            out.push(
                [
                    l + hi(v, 26149) - 14234,
                    l - hi(u, 6419) - hi(v, 13320) + 8708,
                    l + hi(u, 33050) - 17685,
                ]
                .map(|v| (v >> 6).clamp(0, 255) as u8),
            );
        }
    }
    out
}

/// Four neighbours on the sheet and how much each counts.
struct Four {
    k: usize,
    w: [f64; 4],
}

impl Four {
    fn new(x: f64, y: f64) -> Self {
        let (i, j) = (x as usize, y as usize);
        let (f, g) = (x - i as f64, y - j as f64);
        Four {
            k: j * AW + i,
            w: [(1.0 - f) * (1.0 - g), f * (1.0 - g), (1.0 - f) * g, f * g],
        }
    }

    /// `off`: another part of the sheet; `c`: red, green or blue.
    fn get(&self, sheet: &[Rgb], off: usize, c: usize) -> f64 {
        let (a, l) = (
            &sheet[self.k + off..][..2],
            &sheet[self.k + off + AW..][..2],
        );
        a[0][c] as f64 * self.w[0]
            + a[1][c] as f64 * self.w[1]
            + l[0][c] as f64 * self.w[2]
            + l[1][c] as f64 * self.w[3]
    }

    fn rgb(&self, sheet: &[Rgb], off: usize) -> C3 {
        let (a, l) = (
            &sheet[self.k + off..][..2],
            &sheet[self.k + off + AW..][..2],
        );
        [0, 1, 2].map(|c| {
            a[0][c] as f64 * self.w[0]
                + a[1][c] as f64 * self.w[1]
                + l[0][c] as f64 * self.w[2]
                + l[1][c] as f64 * self.w[3]
        })
    }
}

/// A place on the painting; the picture shows its rows 30 to 230.
fn four(x: f64, y: f64) -> Four {
    Four::new(x.clamp(0.0, 398.99), (y + 30.0).clamp(0.0, 238.99))
}

/// A place on a sprite of `w` by `h`, nothing outside of it.
fn sprite(x: f64, y: f64, w: f64, h: f64) -> Option<Four> {
    (x >= 0.0 && y >= 0.0 && x < w - 1.0 && y < h - 1.0).then(|| Four::new(x, y))
}

const STROKES: usize = 72 * AW + 408;
const FAR_BOATS: usize = 210 * AW + 408;
const BOAT: usize = 408;

impl Port {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        let sheet = sheet(include_bytes!("../assets/monet.z"));
        let top = (0..AH)
            .map(|y| {
                let rows = &sheet[y * AW..((y + 2) * AW).min(AW * AH)];
                rows.chunks(AW)
                    .flat_map(|r| &r[..400])
                    .map(|p| p[1])
                    .max()
                    .unwrap_or(0) as f64
                    / 255.0
            })
            .collect();
        let columns = Box::new(Columns {
            edge: std::array::from_fn(|x| sm(0.0, 26.0, x as f64) * sm(399.0, 373.0, x as f64)),
            side: std::array::from_fn(|x| 1.0 - 0.12 * ((x as f64 - 225.0) / 225.0).powi(2)),
            cola: Turns::new(|x| sin(x * 0.021) * 1.6),
            x03: Turns::new(|x| x * 0.03),
            x02: Turns::new(|x| x * 0.02),
            x085: Turns::new(|x| x * 0.085),
            x043: Turns::new(|x| x * 0.043),
            x045: Turns::new(|x| x * 0.045),
            x13: Turns::new(|x| x * 0.13),
            x17: Turns::new(|x| -x * 0.17),
            x2: Turns::new(|x| x * 0.2),
        });
        let still = (0..SH)
            .map(|y| {
                let y = y as f64;
                let (from, tall) = if y > 100.0 {
                    (100.0, 150.0)
                } else {
                    (70.0, 120.0)
                };
                Still {
                    far: std::array::from_fn(|x| {
                        let x = x as f64;
                        ((x - 244.0) / 250.0).hypot((y - from) / tall)
                            + 0.10 * sin(x * 0.045 + y * 0.03)
                    }),
                    gleam: Turns::new(|x| x * 0.05 + y * 0.62 + 2.0 * sin(x * 0.03 + y * 0.05)),
                    glow: Turns::new(|x| y * 0.62 + 1.6 * sin(x * 0.035 + y * 0.05)),
                }
            })
            .collect();
        let mut bayer = vec![vec![0]];
        for n in [1, 2, 4] {
            bayer = (0..n * 2)
                .map(|y| {
                    (0..n * 2)
                        .map(|x| bayer[y % n][x % n] * 4 + [[0, 2], [3, 1]][y / n][x / n])
                        .collect()
                })
                .collect();
        }
        // the inks of the dark version, those of the light one, then the lettering: columns, rows, sizes
        let rest = unpack(include_bytes!("../assets/monet-inks.z"));
        let (inks, letters) = rest.split_at(2 * 13 * 96);
        let version = |part: &[u8]| {
            let set =
                |s: &[u8; 96]| std::array::from_fn(|i| [s[i * 3], s[i * 3 + 1], s[i * 3 + 2]]);
            part.as_chunks::<96>().0.iter().map(set).collect()
        };
        let n = letters.len() / 3;
        let lx = (768.0 - LW / 2.0 + 0.5).floor() - 768.0;
        let letters = (0..n)
            .map(|i| {
                let (c, row, kind) = (letters[i], letters[n + i], letters[2 * n + i]);
                let dot = LogoDot {
                    x: (lx + (c as f64 + 0.5) * LG) as f32,
                    y: ((row as f64 - 25.0 + 0.5) * LG) as f32,
                    r: [0.55, 0.80, 1.04, 1.26][kind as usize & 3],
                    ink: [0; 3],
                    alpha: 1.0,
                };
                let band = (c as f64 * LG / LW * BANDS).floor().min(BANDS - 1.0);
                (dot, band, kind & 4 != 0)
            })
            .collect();
        let bayer: [f64; 64] =
            std::array::from_fn(|i| (bayer[i / 8][i % 8] as f64 + 0.5) / 64.0 - 0.5);
        // the page rounds `1 + 4.3 * (off / full) ^ 0.62 + dither` to the size; this is where each size begins
        let sizes = [(120.0, 0.2), (95.0, 0.4)].map(|(full, deep)| {
            bayer.map(|d| {
                [1.5, 2.5, 3.5, 4.5]
                    .map(|z| full * f64::powf((z - d * deep - 1.0) / 4.3, 1.0 / 0.62))
            })
        });
        Port {
            sheet,
            top,
            columns,
            still,
            bayer,
            sizes,
            inks: [version(&inks[..13 * 96]), version(&inks[13 * 96..])],
            letters,
            mist: vec![0.0; W * H],
            rgb: vec![[[0.0; W]; 3]; H],
            near: vec![0; 1 << 18],
        }
    }

    fn render(&mut self, dark: bool, t: f64, s: f64) {
        let c = if dark { &DARK } else { &LIGHT };
        // a small swell that never stops, whole periods in one loop
        let lp = (TAU * (t + OPEN - 14.5) / 5.6).cos();
        let (li, ph, back) = (TAU * t / LOOP, TAU * s, 1.0 - s);
        // the sun comes up from behind the quay, through the haze, to the place where Monet set it
        let (sx, sy, sr) = (244.2 - 5.0 * back, 46.0 + 45.0 * back, 8.2);
        let low = sm(62.0, 92.0, sy);
        let reach = mix(128.0, 214.0, sm(0.08, 0.95, s));
        let gs = mix(0.6, 1.0, sm(0.05, 0.6, s));
        let (bx, by) = (-46.0 * back, 0.7 * sin(ph * 2.5) + 0.45 * lp);
        let harbour: C3 = std::array::from_fn(|q| mix(c.h0[q], c.h1[q], s));
        let haze: C3 = std::array::from_fn(|q| mix(c.m0[q], c.m1[q], s));

        // mist, slow and broad
        for (cy, row) in self.mist.as_chunks_mut::<W>().0.iter_mut().enumerate() {
            let band = (-(((cy * 2) as f64 - 90.0) / 24.0).powi(2)).exp();
            if band < 0.03 {
                row.fill(0.0);
                continue;
            }
            let mut broad = Line::new(cy as f64 * 0.07 + s * 0.5);
            let mut fine = Line::new(cy as f64 * 0.16);
            for (cx, m) in row.iter_mut().enumerate() {
                let cx = cx as f64;
                let n = broad.noise(cx * 0.022 - s * 2.1) * 0.7
                    + fine.noise(cx * 0.05 - s * 3.3 + 9.0) * 0.3;
                *m = band * cl(0.18 + 1.25 * (n - 0.25)) * (0.56 - 0.16 * s + 0.03 * lp);
            }
        }

        let glow_at = mix(24.0, 34.0, s);
        let glow = mix(0.62, 0.40, s);
        let path: Row = std::array::from_fn(|x| {
            mix(0.10, 0.34, s) * (-((x as f64 - sx) / mix(26.0, 58.0, s)).powi(2)).exp()
        });
        let dip = Turn::new(ph * 3.0);
        let harbour_k = mix(0.8, 0.9, s);
        let dash_k = mix(0.55, 0.75, s);
        let (wr, wg, wb) = if dark {
            (250.0, 140.0, 116.0)
        } else {
            (255.0, 152.0, 156.0)
        };

        self.rgb.fill([[0.0; W]; 3]);
        let (mut wx, mut wy, mut gl) = ([0.0; SW], [0.0; SW], [1.0; SW]);
        let (mut warm, mut sun, mut dist) = ([0.0; SW], [0.0; SW], [0.0; SW]);
        let mut px = [[0.0; SW]; 3];
        for line in 0..SH {
            let y = line as f64;
            let sky = sm(76.0, 18.0, y);
            let wat = sm(108.0, 150.0, y);
            let am = wat * mix(1.1, 2.6, sm(120.0, 200.0, y));
            let swell = am * 0.35 * lp * sin(y * 0.33);
            let near = sm(100.0, 200.0, y);
            let dy = y - sy;
            let sw = (0.6 + 2.4 * near)
                * (sin(y * 0.52 + sin(y * 0.31) * 1.3 - ph * 5.0) * 0.8
                    + sin(y * 0.23 + ph * 3.0) * 0.5
                    + 0.3 * lp * sin(y * 0.8)
                    + 0.45 * sin(y * 0.44 - li * 9.0));
            let far = 1.25 * gs * sm(reach, reach - 34.0, y);
            let lapg = 0.80 + 0.12 * lp * sin(y * 0.55);
            let wob = if y > 174.0 + by {
                (y - 174.0) * 0.07 * sin(y * 0.55 - ph * 5.0) + 0.3 * lp
            } else {
                0.0
            };
            let inw = sm(100.0, 112.0, y);
            // the moving halves of the sines
            let a1 = Turn::new(y * 0.46 - ph * 4.0);
            let a2 = Turn::new(y * 0.21 + ph * 2.5);
            let a3 = Turn::new(y * 0.37 - li * 7.0);
            let b1 = Turn::new(y * 0.12 - ph * 3.0);
            let b2 = Turn::new(-y * 0.2 + ph * 2.0);
            let g1 = Turn::new(-ph * 5.0);
            let g2 = Turn::new(y * 0.55 - li * 9.0);
            let k1 = Turn::new(y * 0.62 - ph * 6.0);
            let k2 = Turn::new(y * 0.83 - li * 11.0);
            let sheen = Turn::new(-ph * 4.0 + 0.9 * sin(li * 8.0 + y * 0.09));
            // rows of the sheet without harbour or dashes strong enough to be printed
            let some_harbour = self.top[line + 30 + 240] * harbour_k > 0.01;
            let some_dash = line > 125 && {
                let from = (y + 30.0 - 1.2 * wat).clamp(0.0, 238.99) as usize;
                let to = (y + 30.0 + 1.2 * wat).clamp(0.0, 238.99) as usize;
                self.top[from + 480..=to + 480]
                    .iter()
                    .any(|v| v * dash_k * wat > 0.01)
            };
            let veil = 1.0 - 0.10 * (1.0 - wat);
            let veil2 = 1.0 - 0.20 * wat;
            let (vr, vg, vb) = (1.02 - 0.10 * wat, 0.985, 1.0 + 0.07 * wat);

            // sky strokes slide along their own direction; water sways, more so when near
            let (col, still) = (&*self.columns, &self.still[line]);
            wx.fill(swell);
            if wat > 0.0 {
                for x in 0..SW {
                    wx[x] += am
                        * (col.cola.sin(x, a1) * 0.75
                            + col.x03.sin(x, a2) * 0.6
                            + col.x02.sin(x, a3) * 0.45);
                    wy[x] = wat * (0.7 * col.x085.sin(x, b1) + 0.5 * col.x043.sin(x, b2));
                    gl[x] = 1.0
                        + 0.055 * wat * still.gleam.sin(x, g1)
                        + 0.035 * wat * col.x045.sin(x, g2);
                }
            }
            // where nothing slides, each sample is one of the painting's own, except at the right border
            let rests = wat == 0.0 && back * sky == 0.0;
            let from = if rests { SW - 1 } else { 0 };
            for (x, p) in self.sheet[(line + 30) * AW..][..from].iter().enumerate() {
                for q in 0..3 {
                    px[q][x] = p[q] as f64;
                }
            }
            for x in from..SW {
                let e = col.edge[x];
                let at = four(
                    x as f64 + e * (back * 18.0 * sky + wx[x]),
                    y - back * 8.0 * sky * e + wy[x],
                );
                let paint = at.rgb(&self.sheet, 0);
                for q in 0..3 {
                    px[q][x] = paint[q];
                }
            }

            // a breath of warm light round the sun, and under it on the water
            for (x, dist) in dist.iter_mut().enumerate() {
                let dx = x as f64 - sx;
                *dist = (dx * dx + dy * dy * 1.1).sqrt();
            }
            warm.fill(0.0);
            if inw < 1.0 {
                for x in 0..SW {
                    warm[x] = glow * (-dist[x] / glow_at).exp() * (1.0 - inw);
                }
            }
            if inw > 0.0 {
                for x in 0..SW {
                    warm[x] +=
                        inw * path[x] * (0.25 + 0.95 * sm(-0.1, 0.8, still.glow.sin(x, sheen)));
                }
            }

            let [reds, greens, blues] = &mut px;
            let (warm_g, warm_b) = (mix(0.7, 1.0, inw), mix(0.5, 1.0, inw));
            for x in 0..SW {
                let (mut r, mut g, mut b) = (reds[x] * gl[x], greens[x] * gl[x], blues[x] * gl[x]);
                // before sunrise everything sleeps in one blue; the light wakes the paint, nearest the sun first
                if dark {
                    let v = veil * veil2 * col.side[x];
                    r *= v * vr;
                    g *= v * vg;
                    b *= v * vb;
                }
                let l = (0.3 * r + 0.55 * g + 0.15 * b) / 255.0;
                let k0 = cl((l - if dark { 0.34 } else { 0.42 }) / 0.42);
                let kk = k0 * (0.8 + 0.2 * k0);
                let wk = sm(0.0, 1.5, s * 2.75 - still.far[x] * 0.95);
                let dawn = 26.0 * wk * (1.0 - wk) * 4.0 * (1.0 - 0.5 * wat);
                r = mix(mix(c.n0[0], c.n1[0], kk), r, wk) + dawn;
                g = mix(mix(c.n0[1], c.n1[1], kk), g, wk) + dawn * 0.18;
                b = mix(mix(c.n0[2], c.n1[2], kk), b, wk) + dawn * 0.45;
                let h = warm[x];
                reds[x] = mix(r, wr, h);
                greens[x] = mix(g, wg, h * warm_g);
                blues[x] = mix(b, wb, h * warm_b);
            }

            // the sun itself
            let disc = (dy * dy * 1.1).sqrt() < sr + 0.7;
            if disc {
                for x in 230..256 {
                    let dd = dist[x];
                    if dd < sr + 0.7 {
                        sun[x] = sm(sr + 0.7, sr - 0.7, dd) * (1.0 - inw);
                        let u = sm(sr, 1.0, dd);
                        let to = [255.0, mix(88.0, 124.0, u) - 20.0 * low, mix(46.0, 68.0, u)];
                        blend(&mut px, x, to, sun[x]);
                    }
                }
            }

            // the harbour stands in the mist
            let mist = &self.mist[line / 2 * W..][..W];
            if mist.iter().any(|&m| m > 0.0) {
                for x in 0..SW {
                    blend(&mut px, x, haze, mist[x / 2] * (1.0 - 0.8 * sun[x]) * 0.8);
                }
            }
            if some_harbour {
                for x in 0..SW {
                    let tone = if inw == 0.0 && x < SW - 1 {
                        self.sheet[(line + 270) * AW + x][1] as f64
                    } else {
                        four(x as f64 + wx[x] * inw * 0.6, y).get(&self.sheet, 240 * AW, 1)
                    };
                    let stands = tone / 255.0 * (1.0 - mist[x / 2] * 0.75) * harbour_k;
                    if stands > 0.01 {
                        let wm = 0.5 * warm[x];
                        let to = [harbour[0] + wm * 110.0, harbour[1] + wm * 30.0, harbour[2]];
                        blend(&mut px, x, to, stands * (1.0 - 0.35 * sun[x]));
                    }
                }
            }
            if disc {
                sun.fill(0.0);
            }
            // Monet's dashes on the water
            if some_dash {
                for x in 0..SW {
                    let at = four(x as f64 + wx[x] * 1.5, y + wy[x]);
                    let da = at.get(&self.sheet, 480 * AW, 1) / 255.0 * dash_k * wat;
                    if da > 0.01 {
                        px[0][x] *= 1.0 - da * 0.62;
                        px[1][x] *= 1.0 - da * 0.5;
                        px[2][x] *= 1.0 - da * 0.48;
                    }
                }
            }
            // broken reflection, Monet's strokes, each swaying and flickering by itself
            if far > 0.0 && line > 98 {
                for x in 211..276 {
                    let at = sprite(
                        x as f64 - 222.0 - (sx - 244.2) + sw,
                        y - 102.0 + 0.8 * col.x2.sin(x, dip),
                        48.0,
                        120.0,
                    );
                    let Some(at) = at else { continue };
                    let a = at.get(&self.sheet, STROKES + 64, 0) / 255.0;
                    if a > 0.01 {
                        let sp = at.rgb(&self.sheet, STROKES);
                        let flicker = lapg + 0.30 * col.x13.sin(x, k1) + 0.20 * col.x17.sin(x, k2);
                        let to = [255.0, mix(112.0, sp[1], 0.35), mix(62.0, sp[2], 0.3)];
                        blend(&mut px, x, to, cl(a * far * flicker));
                    }
                }
            }
            // the two boats further in, then the near boat
            if line > 128 && line < 168 {
                for x in 31..150 {
                    let at = sprite(x as f64 - 30.0, y - 100.0 + 0.4 * lp, 120.0, 80.0);
                    let Some(at) = at else { continue };
                    let a = at.get(&self.sheet, FAR_BOATS, 0) / 255.0;
                    if a > 0.02 {
                        let u = sm(92.0, 110.0, x as f64);
                        let to = [
                            mix(c.far[0], c.boat[0] + 5.0, u),
                            mix(c.far[1], c.boat[1] + 12.0, u),
                            mix(c.far[2], c.boat[2] + 12.0, u),
                        ];
                        blend(&mut px, x, to, a * mix(0.86, 0.96, s));
                    }
                }
            }
            let ay = y - 138.0 - by;
            if (0.0..65.0).contains(&ay) {
                for x in 0..SW {
                    let at = sprite(x as f64 - 164.0 - bx + wob, ay, 56.0, 66.0);
                    let Some(at) = at else { continue };
                    let a = at.get(&self.sheet, BOAT + 64, 0) / 255.0;
                    if a > 0.02 {
                        blend(&mut px, x, c.boat, cl(a));
                    }
                }
            }

            // one sample after the other, as the page adds them up
            for (o, px) in self.rgb[line / 2].iter_mut().zip(&px) {
                for (o, px) in o.iter_mut().zip(px.as_chunks::<2>().0) {
                    *o = (*o as f64 + px[0] * 0.25) as f32;
                    *o = (*o as f64 + px[1] * 0.25) as f32;
                }
            }
        }
    }

    /// The print: five sizes of dots from tone, ordered dither, 32 inks.
    fn print(&mut self, dark: bool, s: f64, plate: &mut Plate) {
        let ground = hex(if dark { 0x10202f } else { 0xf4f1ea });
        let gr = ground.map(f64::from);
        // the inks are found for thirteen moments of the sunrise and slide from one to the next
        let all = &self.inks[usize::from(!dark)];
        let f = s * (all.len() - 1) as f64;
        let i = (f as usize).min(all.len() - 2);
        let k = f - i as f64;
        let inks: [Rgb; 32] = std::array::from_fn(|n| {
            std::array::from_fn(|q| {
                (mix(all[i][n][q] as f64, all[i + 1][n][q] as f64, k) + 0.5).floor() as u8
            })
        });
        let apart: [[i32; 32]; 3] = [0, 1, 2].map(|q| inks.map(|ink| ink[q] as i32));
        self.near.fill(u8::MAX);
        plate.clear(ground);
        let sizes = &self.sizes[usize::from(!dark)];
        let cover = RAD.map(|r| (PI * r * r).min(1.0));
        let (mut want, mut off) = ([[0.0; W]; 3], [0.0; W]);
        let (mut size, mut cov, mut lift) = ([0; W], [0.0; W], [0.0; W]);
        for (y, [reds, greens, blues]) in self.rgb.iter().enumerate() {
            for x in 0..W {
                let (r, g, b) = (reds[x] as f64, greens[x] as f64, blues[x] as f64);
                let l = 0.3 * r + 0.55 * g + 0.15 * b;
                let (to, k) = if dark {
                    let hot = sm(70.0, 150.0, r - b);
                    let lift = 118.0 + (l - 118.0) * if l < 118.0 { 1.12 } else { 1.02 };
                    (mix(lift, l, hot), mix(1.32, 1.06, hot))
                } else {
                    (l, mix(1.12, 1.0, sm(100.0, 185.0, r - b)))
                };
                let [r, g, b] = [r, g, b].map(|v| to + (v - l) * k);
                off[x] =
                    (r - gr[0]).abs() * 0.35 + (g - gr[1]).abs() * 0.45 + (b - gr[2]).abs() * 0.3;
                (want[0][x], want[1][x], want[2][x]) = (r, g, b);
            }
            for x in 0..W {
                // the size of the dot ...
                let steps = &sizes[(y & 7) * 8 + (x & 7)];
                let z = 1 + steps.iter().filter(|&&from| off[x] >= from).count();
                (size[x], cov[x]) = (z, cover[z]);
                lift[x] = self.bayer[((y + 5) & 7) * 8 + ((x + 2) & 7)] * 10.0;
            }
            // ... and the ink that, printed at that size on the ground, gives the wanted colour
            for q in 0..3 {
                for x in 0..W {
                    let dot = cl((gr[q] + (want[q][x] - gr[q]) / cov[x]) / 255.0) * 255.0;
                    want[q][x] = cl((dot as f32 as f64 + lift[x]) / 255.0) * 255.0;
                }
            }
            for x in 0..W {
                let key = [0, 1, 2].map(|q| want[q][x] as i32 >> 2);
                let slot = &mut self.near[(key[0] << 12 | key[1] << 6 | key[2]) as usize];
                if *slot == u8::MAX {
                    *slot = nearest(&apart, key.map(|v| v * 4 + 2));
                }
                plate.mark(
                    x,
                    y,
                    RAD[size[x]] as f32,
                    inks[*slot as usize],
                    Shape::Round,
                );
            }
        }
    }
}

/// The page's `(2 + m / 256) dr^2 + 4 dg^2 + (2 + (255 - m) / 256) db^2` with `m` the middle of both reds, times 512 to
/// stay with whole numbers. The first of equals wins.
fn nearest(inks: &[[i32; 32]; 3], [r, g, b]: [i32; 3]) -> u8 {
    let far: [i32; 32] = std::array::from_fn(|i| {
        let (p, q) = (inks[0][i] + r, inks[0][i] - r);
        let (g, b) = (inks[1][i] - g, inks[2][i] - b);
        (1024 + p) * q * q + 2048 * g * g + (1534 - p) * b * b
    });
    let mut best = 0;
    for i in 1..32 {
        if far[i] < far[best] {
            best = i;
        }
    }
    best as u8
}

impl Theme for Port {
    fn id(&self) -> &'static str {
        "monet"
    }

    fn name(&self) -> &'static str {
        "Impression, Sunrise"
    }

    fn credit(&self) -> &'static str {
        "Claude Monet, Impression, Sunrise, 1872. Public domain, from Wikimedia Commons. Lettering after IM Fell by Igino Marini (OFL)."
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
                page: hex(0x0d1520),
                field: hex(0x152130),
                text: hex(0xdfe6ea),
                dim: hex(0x8495a3),
                accent: hex(0xff7440),
                cursor: hex(0xff7440),
            }
        } else {
            Look {
                page: hex(0xeceded),
                field: hex(0xdfe3e5),
                text: hex(0x1b2f3c),
                dim: hex(0x4f616c),
                accent: hex(0xab330b),
                cursor: hex(0xee5526),
            }
        }
    }

    /// The word comes up out of the mist from left to right within the first second, then stands still.
    fn logo(&self, dark: bool, t: f64) -> Logo {
        let (intro, v) = ((t / 0.95).min(1.0), usize::from(!dark));
        let dot = |&(dot, band, sun): &(LogoDot, f64, bool)| {
            let from = band / BANDS * 0.6;
            LogoDot {
                ink: hex(if sun { SUN[v] } else { LETTERS[v] }),
                alpha: if intro >= 1.0 {
                    1.0
                } else {
                    sm(from, from + 0.4, intro) as f32
                },
                ..dot
            }
        };
        Logo(self.letters.iter().map(dot).collect())
    }

    crate::kit::draw_quickly!();
}

impl Port {
    #[inline(always)]
    fn picture(&mut self, dark: bool, t: f64, plate: &mut Plate) {
        let s = clock(t);
        self.render(dark, t, s);
        self.print(dark, s, plate);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(port: &mut Port, dark: bool, t: f64) -> Plate {
        let mut plate = Plate::default();
        port.draw(dark, t, &mut plate);
        plate
    }

    fn fnv(values: impl Iterator<Item = u32>) -> u64 {
        values.fold(0xcbf2_9ce4_8422_2325, |h, v| {
            (h ^ v as u64).wrapping_mul(0x100_0000_01b3)
        })
    }

    fn print(p: &Plate) -> u64 {
        let ink = |c: &Rgb| u32::from_be_bytes([0, c[0], c[1], c[2]]);
        fnv(p.ground.iter().map(ink).chain(
            p.marks
                .iter()
                .flat_map(|m| [m.cell as u32, m.r.to_bits(), ink(&m.ink)]),
        ))
    }

    /// The hash of the painting was also taken from the page. The plates were measured with `tools/compare.py`: no pixel was
    /// more than 2 of 255 away from the page's.
    #[test]
    fn plates_stay_as_they_are() {
        let mut port = Port::new();
        let sheet = port.sheet.iter().flatten().map(|&v| v as u32);
        assert_eq!(fnv(sheet), 0x91e610b913ed12a7, "the painting");
        let got = [
            (true, 6.5),
            (true, 17.5),
            (true, 0.3),
            (false, 6.5),
            (false, 21.0),
        ]
        .map(|(dark, t)| print(&draw(&mut port, dark, t)));
        assert_eq!(
            got.map(|h| format!("{h:016x}")),
            [
                "d46746593529eebc",
                "41b91c43cecbe347",
                "aa117694bda62e7f",
                "82cdf92b6eb4c5a8",
                "8736d9998a9374f0"
            ]
        );
    }

    #[test]
    fn the_loop_closes() {
        let mut port = Port::new();
        for dark in [true, false] {
            for t in [0.0, 6.5, 12.25, 20.4] {
                let once = draw(&mut port, dark, t);
                assert!(once.marks == draw(&mut port, dark, t + LOOP).marks, "{t}");
            }
            let (end, start) = (
                draw(&mut port, dark, LOOP - 1e-6),
                draw(&mut port, dark, 0.0),
            );
            let moved = end
                .marks
                .iter()
                .zip(&start.marks)
                .filter(|(a, b)| a != b)
                .count();
            assert!(moved < 20, "{moved} dots jump where the loop begins again");
        }
    }

    #[test]
    fn the_name_comes_and_stays() {
        let port = Port::new();
        assert!(port.logo(true, 0.0).0.iter().all(|d| d.alpha == 0.0));
        assert_eq!(port.logo(true, 0.95).0, port.logo(true, 400.0).0);
        assert!(port.logo(false, 1.0).0.iter().all(|d| d.alpha == 1.0));
    }
}
