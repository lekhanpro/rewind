//! Red Fuji. The original is docs/design/themes/fuji.html; names and order follow it.
//!
//! The print is taken apart into two plates, sky and mountain, so that the clouds pass behind the ridge. One clock moves
//! everything: `hour` is 0 at night and 1 in full morning, and the loop goes there and back.

use crate::kit::{hex, unpack};
use crate::{H, Logo, LogoDot, Look, Plate, Rgb, Shape, Theme, W};

const N: usize = W * H;
/// How far the clouds go, in cells, and how much wider that makes the plate of the sky.
const D: f64 = 20.0;
const MARGIN: usize = 46;
const SKY_W: usize = 400 + MARGIN;

/// Sky, cloud and snow, mountain, forest.
const PAL: [u32; 31] = [
    0x0a1030, 0x101a48, 0x172a63, 0x1f3c7e, 0x2a5196, 0x3565ab, 0x5583bb, 0x86a5c8, //
    0x34487a, 0x5a6d9c, 0x8d97b8, 0xc99ba8, 0xeda98f, 0xf7cba4, 0xf8ecd2, 0xcfe3d6,
    0xb2d2cf, //
    0x17152f, 0x2c1935, 0x4f1e30, 0x7c2627, 0xa93122, 0xc94127, 0xdf5f3b, 0xef8f63, //
    0x10203a, 0x1c3444, 0x31504c, 0x58735d, 0x8b9b78, 0xcbb98e,
];
// Which inks a place may use, as numbers in `PAL`. The first of two equally near ones wins.
const SKY: &[u8] = &[0, 1, 2, 3, 4, 5, 6, 7];
const CLOUD: &[u8] = &[8, 9, 10, 11, 12, 13, 14, 15, 16];
const PEAK: &[u8] = &[17, 18, 19, 20, 21, 22, 23, 13, 14];
const FOOT: &[u8] = &[17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30];
const NIGHT: &[u8] = &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
const FLUSH: &[u8] = &[
    17, 18, 19, 20, 21, 22, 23, 24, 0, 1, 2, 3, 9, 10, 11, 12, 13, 14,
];
const SNOW: &[u8] = &[10, 11, 12, 13, 14, 5, 6, 7];
const MOSS: &[u8] = &[25, 26, 27, 28, 29, 30, 0, 1];
const FRINGE: &[u8] = &[
    17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 0, 1, 2,
];

const BAYER: [f64; 16] = [
    0.0, 8.0, 2.0, 10.0, 12.0, 4.0, 14.0, 6.0, 3.0, 11.0, 1.0, 9.0, 15.0, 7.0, 13.0, 5.0,
];
/// Radii of the six sizes of a dot, dark and light.
const RAD: [[f32; 6]; 2] = [
    [0.0, 0.13, 0.23, 0.34, 0.44, 0.5],
    [0.0, 0.13, 0.27, 0.41, 0.485, 0.545],
];

// The way from night to morning takes WAY seconds and lingers where the first light comes down the summit. The loop opens on the
// red mountain with the morning still arriving, rests in the day, goes back the same way to a short night, and returns.
const WAY: f64 = 11.0;
const DAY: f64 = 3.0;
const REST: f64 = 2.0;
const LOOP: f64 = 2.0 * WAY + DAY + REST;
const OPEN: f64 = 9.2;
/// Seconds, hour, speed.
const HOUR: [[f64; 3]; 4] = [
    [0.0, 0.0, 0.0],
    [3.0, 0.30, 0.084],
    [7.1, 0.60, 0.082],
    [WAY, 1.0, 0.0],
];

fn way(s: f64) -> f64 {
    let s = s.clamp(0.0, WAY);
    let mut i = 0;
    while i < 2 && s > HOUR[i + 1][0] {
        i += 1;
    }
    let ([a, p, m], [b, q, n]) = (HOUR[i], HOUR[i + 1]);
    let w = b - a;
    let u = (s - a) / w;
    let z = u * u;
    let c = z * u;
    p * (2.0 * c - 3.0 * z + 1.0)
        + m * w * (c - 2.0 * z + u)
        + q * (3.0 * z - 2.0 * c)
        + n * w * (c - z)
}

fn hour(t: f64) -> f64 {
    let t = (((t + OPEN) % LOOP) + LOOP) % LOOP;
    if t < WAY + DAY {
        way(t)
    } else {
        way(2.0 * WAY + DAY - t)
    }
}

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

/// As in JavaScript: halves go up.
fn round(v: f64) -> f64 {
    (v + 0.5).floor()
}

fn hash(x: f64, y: f64) -> f64 {
    let h = (x as i32)
        .wrapping_mul(374761393)
        .wrapping_add((y as i32).wrapping_mul(668265263)) as u32;
    let h = (h ^ (h >> 13)).wrapping_mul(1274126177);
    (h ^ (h >> 16)) as f64 / 4294967296.0
}

fn noise(x: f64, y: f64) -> f64 {
    let (i, j) = (x.floor(), y.floor());
    let (f, g) = (x - i, y - j);
    let (u, v) = (f * f * (3.0 - 2.0 * f), g * g * (3.0 - 2.0 * g));
    let (a, b) = (hash(i, j), hash(i + 1.0, j));
    let (c, d) = (hash(i, j + 1.0), hash(i + 1.0, j + 1.0));
    a + (b - a) * u + (c - a) * v + (a - b - c + d) * u * v
}

/// Light, middle and dark of the day: the colour at `hour`, the middle one standing at `m`.
fn key(hour: f64, a: [f64; 3], b: [f64; 3], c: [f64; 3], m: f64) -> [f64; 3] {
    let (a, b, k) = if hour < m {
        (a, b, sm(0.0, m, hour))
    } else {
        (b, c, sm(m, 1.0, hour))
    };
    std::array::from_fn(|i| mix(a[i], b[i], k) as f32 as f64)
}

/// The nearest ink of `set`, after the colour was shifted by the dither and cut to six bits.
fn pick(set: &[u8], c: [f64; 3], shift: f64) -> u8 {
    let [r, g, b] = c.map(|v| (cl((v + shift) / 255.0) * 63.0 + 0.5).floor() * (255.0 / 63.0));
    let (mut least, mut best) = (1e9, 0);
    for &i in set {
        let p = hex(PAL[i as usize]).map(f64::from);
        let e = (p[0] - r) * (p[0] - r) + 1.4 * ((p[1] - g) * (p[1] - g)) + (p[2] - b) * (p[2] - b);
        if e < least {
            (least, best) = (e, i);
        }
    }
    best
}

fn light([r, g, b]: [f64; 3]) -> f64 {
    (0.3 * r + 0.59 * g + 0.11 * b) / 255.0
}

/// What stands still in a cell. The page keeps these as 32 bit numbers, so they are here too.
#[derive(Clone, Copy, Default)]
struct Cell {
    on: bool,
    /// Colour and light of the mountain.
    rgb: [f32; 3],
    lum: f32,
    /// Snow by night, the edge the moon touches, the body of the mountain, the cap (melting from low to high), its shaded side.
    snow: f32,
    rim: f32,
    form: f32,
    cap: f32,
    shade: f32,
    /// The air behind the ridge.
    glow: f32,
    /// The grain of the wood, as far as it thins the ink.
    cut: f64,
}

struct Letter {
    x: f32,
    y: f32,
    r: f32,
    /// Twelve groups write themselves in one after the other.
    group: u8,
}

pub struct Port {
    cells: Vec<Cell>,
    /// Two rows and one column of the painting's red.
    sky: Vec<f64>,
    letters: Vec<Letter>,
    /// The disc over the i.
    sun: Vec<Letter>,
    /// The edges of the second plate, laid over the first at the end.
    top: Vec<(u16, u8, u8)>,
}

/// Reads the asset; assets/fuji.py describes it.
struct Reader(Vec<u8>, usize);

impl Reader {
    fn take(&mut self, n: usize) -> &[u8] {
        self.1 += n;
        &self.0[self.1 - n..self.1]
    }

    fn count(&mut self) -> usize {
        let b = self.take(2);
        u16::from_le_bytes([b[0], b[1]]) as usize
    }

    fn f64(&mut self) -> f64 {
        f64::from_le_bytes(self.take(8).try_into().unwrap())
    }

    /// A plane `w` wide of which the cells with `on` were written.
    fn plane(&mut self, w: usize, on: impl Fn(usize) -> bool) -> Vec<i32> {
        let cells: Vec<usize> = (0..w * H).filter(|&k| on(k)).collect();
        let b = self.take(cells.len() * 2);
        let mut a = vec![0i32; w * H];
        let mut next = 0;
        for k in 0..w * H {
            let (x, y) = (k % w, k / w);
            let up = |k: usize| if y > 0 { a[k - w] } else { 0 };
            let l = if x > 0 { a[k - 1] } else { up(k) };
            let u = if y > 0 { up(k) } else { l };
            let c = if x > 0 && y > 0 { a[k - w - 1] } else { u };
            let guess = (l + u - c).clamp(l.min(u), l.max(u));
            let mut e = 0;
            if cells.get(next) == Some(&k) {
                let z = b[next] as i32 | (b[next + cells.len()] as i32) << 8;
                e = (z >> 1) ^ -(z & 1);
                next += 1;
            }
            a[k] = guess + e;
        }
        a
    }
}

impl Port {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        let mut z = Reader(unpack(include_bytes!("../assets/fuji.z")), 0);
        let ridge: Vec<usize> = z.take(W).iter().map(|&y| y as usize).collect();
        let on = |k: usize| k / W >= ridge[k % W];
        let sky = z
            .plane(SKY_W, |_| true)
            .into_iter()
            .map(f64::from)
            .collect();
        let [g, r, b] = [0; 3].map(|_| z.plane(W, on));
        let mut cells = vec![Cell::default(); N];
        for (k, c) in cells.iter_mut().enumerate().filter(|(k, _)| on(*k)) {
            let g = g[k] as f64;
            c.paint([r[k] as f64 + g, g, b[k] as f64 + g], 4.0);
        }
        for _ in 0..z.count() {
            let k = z.count();
            let (mut c, mut a) = ([0.0; 3], 0.0);
            for p in z.take(16).as_chunks::<4>().0 {
                let q = p[3] as f64 / 255.0;
                for i in 0..3 {
                    c[i] += p[i] as f64 * q;
                }
                a += q;
            }
            cells[k].paint(c, a);
        }
        carve(&mut cells, &ridge);

        let n = z.count();
        let l = z.take(4 * n);
        let letters = (0..n)
            .map(|i| Letter {
                x: -146.25 + 2.5 * l[i] as f32,
                y: 1.25 - 2.5 * l[n + i] as f32,
                r: 2.5 * [0.28, 0.37, 0.45, 0.52][l[2 * n + i] as usize],
                group: l[3 * n + i],
            })
            .collect();
        let (x, y) = (z.f64(), z.f64());
        let mut sun = vec![];
        for j in -3..=3 {
            for i in -3..=3 {
                let q = i * i + j * j;
                if q <= 10 {
                    sun.push(Letter {
                        x: (x + i as f64 * 2.25) as f32,
                        y: (y + j as f64 * 2.25) as f32,
                        r: 2.5 * if q > 9 { 0.36 } else { 0.47 },
                        group: 6,
                    });
                }
            }
        }
        Port {
            cells,
            sky,
            letters,
            sun,
            top: Vec::with_capacity(N),
        }
    }
}

impl Cell {
    /// From sums over the pixels of the cell and the sum of their opacity.
    fn paint(&mut self, [r, g, b]: [f64; 3], a: f64) {
        self.on = true;
        self.rgb = [r / a, g / a, b / a].map(|v| v as f32);
        self.lum = ((0.3 * r + 0.59 * g + 0.11 * b) / a / 255.0) as f32;
    }
}

/// Where the ridge runs, the snow gathered into one cap at the summit for the night, and the wood grain of the block.
fn carve(cells: &mut [Cell], ridge: &[usize]) {
    let soft: Vec<f64> = (0..W as i32)
        .map(|x| {
            let at = |i: i32| ridge[(x + i).clamp(0, W as i32 - 1) as usize] as f64;
            ((-14..=14).map(at).sum::<f64>() / 29.0) as f32 as f64
        })
        .collect();
    let bright: Vec<bool> = cells.iter().map(|c| c.on && c.lum > 0.5).collect();
    for (k, c) in cells.iter_mut().enumerate() {
        let (xi, yi) = ((k % W) as i32, (k / W) as i32);
        let (x, y) = (xi as f64, yi as f64);
        let top = ridge[k % W] as f64;
        c.cap = -1.0;
        if c.on {
            if yi < 42 {
                let mut near = 99.0f64;
                for j in -9..=9 {
                    for i in -10..=10 {
                        let (q, p) = (xi + i, yi + j);
                        if (0..W as i32).contains(&q)
                            && (0..48).contains(&p)
                            && bright[p as usize * W + q as usize]
                        {
                            near = near.min(((i * i) as f64 + (j * j) as f64 / 7.0).sqrt());
                        }
                    }
                }
                c.cap = (1.0 - near / (9.5 * ((42.0 - y) / 19.0).powf(0.85) + 0.01)) as f32;
            }
            let dy = y - top;
            c.snow = (sm(0.36, 0.56, c.lum as f64) * sm(66.0, 54.0, y)) as f32;
            c.rim = if dy < 1.0 {
                1.0
            } else if dy < 2.0 {
                0.45
            } else {
                0.0
            };
            c.form = ((-dy / 13.0).exp() * sm(168.0, 120.0, x)) as f32;
            if y < 48.0 {
                let edge = x - 0.55 * (y - 24.0) + 2.0 * noise(x * 0.5, y * 0.3);
                c.shade = sm(154.0, 162.0, edge) as f32;
            }
        } else {
            c.glow = (-(top - y) / 17.0).exp() as f32;
        }
        // the grain bows over the mountain a little, as if the block had been chosen for it
        let bow = if c.on {
            0.30 * (soft[k % W] - 60.0) * sm(100.0, 45.0, y)
        } else {
            0.0
        };
        let v =
            y - bow + 9.0 * noise(x * 0.011 + 4.0, y * 0.02 + 7.0) + 1.2 * noise(x * 0.04, y * 0.1);
        let grain = (0.5 + 0.5 * (v * 1.18).sin())
            * sm(0.28, 0.62, noise(x * 0.021 + 30.0, round(v / 5.32) * 3.7));
        c.cut = 0.5 * sm(0.72, 1.0, grain as f32 as f64);
    }
}

/// What a frame has in common over the mountain.
struct Hour {
    dark: bool,
    t: f64,
    /// How far down the light has come.
    front: f64,
    rose: f64,
    /// The cap melts back into the streaks of the print once the sun is on it.
    thaw: f64,
}

impl Hour {
    /// Ink and size, not yet rounded, of the mountain, lit from the summit down.
    fn mountain(&self, c: &Cell, x: f64, y: f64, d: f64) -> (u8, f64) {
        let &Hour {
            dark,
            t,
            front,
            rose,
            thaw,
        } = self;
        let [r, g, b] = c.rgb.map(f64::from);
        let [l, shade, rim, cap] = [c.lum, c.shade, c.rim, c.cap].map(f64::from);
        let lit = sm(9.0, -9.0, y - (x - 150.0) * 0.05 - front);
        let hot = lit * (1.0 - lit) * 4.0 * sm(0.98, 0.7, t);
        let cap = sm(thaw - 0.05, thaw + 0.05, cap) * (1.0 - sm(0.94, 1.0, thaw));
        let snow = cap.max(sm(0.42, 0.66, l) * sm(75.0, 60.0, y));
        let low = sm(70.0, 100.0, y + (100.0 - x) * 0.06);
        let ns = cap.max(c.snow as f64);
        let f = c.form as f64 * (1.0 - ns);
        let rim = rim * (1.0 - ns) * if dark { 1.0 } else { 0.5 };
        let base = if dark {
            [15.0, 17.0, 44.0]
        } else {
            [22.0, 26.0, 62.0]
        };
        let night = [
            base[0] + 4.0 * low + ns * (150.0 - 48.0 * shade) + rim * 70.0 + f * 10.0,
            base[1] + 10.0 * low + ns * (170.0 - 46.0 * shade) + rim * 92.0 + f * 18.0,
            base[2] + 6.0 * low + ns * (160.0 - 26.0 * shade) + rim * 120.0 + f * 40.0,
        ];
        // snow takes the colour of the dawn, more on the side turned away
        let pink = (0.55 * rose + shade * (0.25 + 0.55 * rose)).min(1.0)
            * if cap > 0.5 { 1.0 } else { 0.6 };
        let red = r > g + 30.0;
        let day = [
            mix(
                if red { r * 1.24 + 4.0 } else { r * 1.05 },
                250.0 - 10.0 * pink,
                snow,
            ),
            mix(
                if red { g * 1.18 + 4.0 } else { g * 1.08 },
                234.0 - 66.0 * pink,
                snow,
            ),
            mix(if red { b * 1.1 } else { b }, 206.0 - 58.0 * pink, snow),
        ];
        let c3 = [
            mix(night[0], day[0], lit) + hot * (46.0 - 10.0 * snow),
            mix(night[1], day[1], lit) + hot * (10.0 - 50.0 * snow),
            mix(night[2], day[2], lit) - hot * (8.0 + 50.0 * snow),
        ];
        let early = t < 0.96;
        let set = if lit < 0.03 {
            NIGHT
        } else if cap > 0.5 && early {
            SNOW
        } else {
            let (high, wood) = if early && lit < 0.97 {
                (FLUSH, FRINGE)
            } else {
                (PEAK, FOOT)
            };
            if y < 72.0 {
                high
            } else if r > g + 22.0 {
                wood
            } else {
                MOSS
            }
        };
        let amp = mix(9.0, mix(12.0, 20.0, sm(56.0, 84.0, y)), lit);
        let size = if dark {
            1.5 + 4.9 * cl(light(c3) * 1.25).powf(0.45) - c.cut * 0.9
        } else {
            5.0 - snow * lit * 4.2 * (1.0 - 0.9 * pink)
                - c.cut * 1.1 * (1.0 - snow) * (0.35 + 0.65 * lit)
        };
        (pick(set, c3, d * amp), size)
    }
}

impl Theme for Port {
    fn id(&self) -> &'static str {
        "fuji"
    }

    fn name(&self) -> &'static str {
        "Red Fuji"
    }

    fn credit(&self) -> &'static str {
        "Katsushika Hokusai, Fine Wind, Clear Morning, about 1831. Public domain, from Wikimedia Commons. Lettering after Shippori Mincho B1 (OFL)."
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
                page: hex(0x0a0f1f),
                field: hex(0x121930),
                text: hex(0xf1e6cd),
                dim: hex(0x8791ab),
                accent: hex(0xe9694a),
                cursor: hex(0xe2563a),
            }
        } else {
            Look {
                page: hex(0xf4ecda),
                field: hex(0xeadfc8),
                text: hex(0x17264f),
                dim: hex(0x5d5c5e),
                accent: hex(0xab2f19),
                cursor: hex(0xc8432a),
            }
        }
    }

    fn logo(&self, dark: bool, t: f64) -> Logo {
        let ink = hex(if dark { 0xf1e6cd } else { 0x1a2c5e });
        let red = hex(if dark { 0xe2563a } else { 0xc8432a });
        // the name writes itself in once, from left to right, and then stays
        let alpha: [f32; 12] = std::array::from_fn(|s| {
            if t < 1.0 {
                sm(0.0, 0.45, t * 1.05 - (s as f64 / 12.0) * 0.5) as f32
            } else {
                1.0
            }
        });
        let dot = |l: &Letter, ink: Rgb| LogoDot {
            x: l.x,
            y: l.y,
            r: l.r,
            ink,
            alpha: alpha[l.group as usize],
        };
        let letters = self.letters.iter().map(|l| dot(l, ink));
        Logo(
            letters
                .chain(self.sun.iter().map(|l| dot(l, red)))
                .collect(),
        )
    }

    fn draw(&mut self, dark: bool, t: f64, plate: &mut Plate) {
        plate.clear(hex(if dark { 0x0a1026 } else { 0xf3e7cb }));
        self.top.clear();
        let radius = RAD[!dark as usize];
        let t = hour(t);
        let now = Hour {
            dark,
            t,
            front: mix(-16.0, 130.0, cl((t - 0.12) / 0.78)),
            rose: sm(0.62, 0.44, t),
            thaw: sm(0.42, 0.66, t),
        };
        let away = 1.0 - t;
        for y in 0..H {
            let v = y as f64 / (H - 1) as f64;
            // the clouds drift, the high ones further
            let sh = MARGIN as f64 - 2.0 * D * away * (1.0 - 0.62 * v);
            let s0 = sh.floor();
            let fr = sh - s0;
            let s0 = s0 as usize;
            let top = sm(0.05, 0.0, v);
            let cy = sm(0.58, 0.86, v);
            let thick = 160.0 - 62.0 * sm(0.60, 0.80, v);
            let cloud = key(
                t,
                [100.0 + 42.0 * cy, 121.0 + 41.0 * cy, 170.0 + 18.0 * cy],
                [238.0 + 4.0 * v, 152.0 + 44.0 * v, 146.0 + 4.0 * v],
                [
                    mix(248.0, 207.0, cy),
                    mix(236.0, 227.0, cy),
                    mix(210.0, 214.0, cy),
                ],
                0.52,
            );
            let cloud_size = if dark {
                1.9 + 3.8 * light(cloud).powf(0.8)
            } else {
                mix(5.0, 0.75 + 4.2 * cy, sm(0.5, 1.0, t))
            };
            let sand = if dark {
                0.0
            } else {
                sm(0.62, 1.0, t) * (1.0 - cy)
            };
            let sanded = [
                cloud[0] - 6.0 * sand,
                cloud[1] - 30.0 * sand,
                cloud[2] - 46.0 * sand,
            ];
            let cloud_amp = mix(12.0, 6.0, t) + 64.0 * cy * (1.0 - cy);
            for x in 0..W {
                let k = y * W + x;
                let c = &self.cells[k];
                let d = (BAYER[(y & 3) * 4 + (x & 3)] + 0.5) / 16.0 - 0.5;
                let (ink, size) = if c.on {
                    now.mountain(c, x as f64, y as f64, d)
                } else {
                    let s = &self.sky[y * SKY_W + x * 2 + s0..][..3];
                    let red = s[0] + s[1] + (s[2] - s[0]) * fr;
                    let c0 = cl((red / 4.0 - 62.0) / thick);
                    // cloud, and the pale air under it; one cell sits on the limit at night, and the page counts it in
                    let over = (c0 > 0.16 - 1e-12).then(|| pick(CLOUD, sanded, d * cloud_amp));
                    if let Some(over) = over.filter(|_| c0 >= 0.86) {
                        (over, cloud_size)
                    } else {
                        let glow = c.glow as f64;
                        let w = if dark { glow } else { 0.35 * glow };
                        let day = if dark {
                            [24.0, 46.0, 112.0]
                        } else {
                            [14.0, 24.0, 86.0]
                        };
                        let sky = key(
                            t,
                            [
                                17.0 + 34.0 * v + w * 24.0,
                                31.0 + 62.0 * v + w * 42.0,
                                82.0 + 82.0 * v + w * 52.0,
                            ],
                            [
                                34.0 + 90.0 * v * v + w * 16.0,
                                56.0 + 62.0 * v + w * 26.0,
                                128.0 + 24.0 * v + w * 26.0,
                            ],
                            [
                                mix(53.0, day[0], top),
                                mix(101.0, day[1], top),
                                mix(171.0, day[2], top),
                            ],
                            0.52,
                        );
                        let blue = pick(SKY, sky, d * 14.0);
                        let thin = if c0 < 0.04 {
                            c.cut * if dark { 0.7 } else { 0.4 + 0.7 * t } * (1.0 - top)
                        } else {
                            0.0
                        };
                        let bs = if dark {
                            1.35 + 5.2 * light(sky).powf(0.68)
                        } else {
                            5.0
                        } - thin;
                        // where a cloud ends inside a cell the two plates meet: ink over paper by day, light over ink by night
                        match over {
                            None => (blue, bs),
                            Some(over) if dark => {
                                let n = if c0 > 0.8 {
                                    round(cloud_size + d * 0.3).min(5.0)
                                } else {
                                    round(cloud_size * sm(0.12, 0.80, c0).sqrt())
                                };
                                self.top.push((k as u16, n as u8, over));
                                (blue, bs)
                            }
                            Some(over) => {
                                let n = if c0 < 0.18 {
                                    5.0
                                } else {
                                    round(bs * sm(0.86, 0.22, c0).sqrt())
                                };
                                self.top.push((k as u16, n as u8, blue));
                                (over, cloud_size)
                            }
                        }
                    }
                };
                // a full dot of the second plate hides the first
                let hidden = matches!(self.top.last(), Some(&(cell, 5, _)) if cell as usize == k);
                let size = round(size + d * 0.35).clamp(0.0, 5.0) as usize;
                if !hidden {
                    plate.mark(x, y, radius[size], hex(PAL[ink as usize]), Shape::Round);
                }
            }
        }
        for &(k, size, ink) in &self.top {
            let k = k as usize;
            plate.mark(
                k % W,
                k / W,
                radius[size as usize],
                hex(PAL[ink as usize]),
                Shape::Round,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fold(h: u64, bytes: &[u8]) -> u64 {
        bytes
            .iter()
            .fold(h, |h, &b| (h ^ b as u64).wrapping_mul(0x100000001b3))
    }

    fn sum(port: &mut Port, dark: bool, t: f64) -> u64 {
        let mut p = Plate::default();
        port.draw(dark, t, &mut p);
        let h = fold(0xcbf29ce484222325, p.ground.as_flattened());
        p.marks.iter().fold(h, |h, m| {
            assert_eq!(m.shape, Shape::Round);
            let h = fold(h, &m.cell.to_le_bytes());
            fold(fold(h, &m.r.to_bits().to_le_bytes()), &m.ink)
        })
    }

    /// These plates were compared with the arrays of the page, dot by dot.
    #[test]
    fn plates_are_those_of_the_page() {
        let mut port = Port::new();
        let got =
            [0.0, 6.5, 10.0, 13.0, 17.5, 25.0].map(|t| [true, false].map(|d| sum(&mut port, d, t)));
        let page: [[u64; 2]; 6] = [
            [0x6e99f6ca63d244c1, 0x73b265a266a1cb48],
            [0x5fd844dce3e2f53a, 0xe152d2596e127d76],
            [0xf65757470614e5cb, 0x96e96a4be273e69a],
            [0xdb443760fa5172d1, 0x4a3f64041b4d4eab],
            [0x4bff56a6c183984b, 0x597db7dbcf6376f5],
            [0xb560c611461af1c2, 0x937580339fd03911],
        ];
        assert_eq!(got, page);
    }

    #[test]
    fn the_loop_closes() {
        let mut port = Port::new();
        for dark in [true, false] {
            for i in 0..27 {
                let t = i as f64 + 0.35;
                assert_eq!(
                    sum(&mut port, dark, t),
                    sum(&mut port, dark, t + LOOP),
                    "at {t}"
                );
            }
        }
    }

    #[test]
    fn the_name_is_written_once() {
        let port = Port::new();
        let whole = |t| port.logo(true, t).0.iter().all(|d| d.alpha == 1.0);
        assert_eq!(port.logo(true, 5.0).0.len(), 1048);
        assert!(port.logo(true, 0.0).0.iter().all(|d| d.alpha == 0.0));
        assert!(!whole(0.5) && whole(1.0) && whole(LOOP));
    }
}
