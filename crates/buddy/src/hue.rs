//! The companion: what it does by itself, and how it gets onto the screen.

use crate::{
    Depth, Pet, kitty,
    pet::{GLASS, H, INK, PRINT, Pixels, RED, SHADES, SLATE, W, colours, pet},
};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
};
use std::{collections::HashMap, time::Duration};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Act {
    Idle,
    Walk,
    Wave,
    Think,
    Read,
    Type,
    Run,
    Test,
    Pass,
    Fail,
    Rewind,
    Bug,
    Ask,
    Block,
    Coffee,
    Sleep,
    /// Somebody pats it.
    Love,
    /// What only this one can do.
    Trick,
}

impl Act {
    pub const ALL: [Act; 18] = [
        Act::Idle,
        Act::Walk,
        Act::Wave,
        Act::Think,
        Act::Read,
        Act::Type,
        Act::Run,
        Act::Test,
        Act::Pass,
        Act::Fail,
        Act::Rewind,
        Act::Bug,
        Act::Ask,
        Act::Block,
        Act::Coffee,
        Act::Sleep,
        Act::Love,
        Act::Trick,
    ];

    /// Some acts are moments. They end by themselves, and then it idles.
    fn seconds(self) -> Option<f64> {
        Some(match self {
            Act::Wave => 2.6,
            Act::Pass => 3.6,
            Act::Fail => 6.0,
            Act::Bug => 2.6,
            Act::Block => 4.5,
            Act::Love => 2.6,
            _ => return None,
        })
    }

    /// The moment that says it best, for a still.
    pub fn still(self) -> f64 {
        match self {
            Act::Wave => 0.62,
            Act::Think => 1.9,
            Act::Pass => 0.35,
            Act::Love => 1.0,
            Act::Trick => 1.9,
            Act::Fail => 1.2,
            Act::Bug => 1.24,
            Act::Run => 1.35,
            Act::Sleep => 3.2,
            Act::Idle => 0.0,
            _ => 0.6,
        }
    }
}

const FPS: f64 = 24.0;
const TIRED: f64 = 120.0;
/// How long it still breathes after falling asleep. Then nothing is drawn until something happens.
const DOZE: f64 = 12.0;
/// In idle time something bigger happens this often, this long.
const EVERY: f64 = 38.0;
const TREAT: f64 = 7.8;
const KEEP: usize = 240;
/// How many characters it takes on a terminal without graphics.
const SMALL: (u16, u16) = (14, 6);
/// Filled quarters: 1 is the upper left, 2 the upper right, 4 and 8 below them.
const QUARTERS: [&str; 16] = [
    " ", "▘", "▝", "▀", "▖", "▌", "▞", "▛", "▗", "▚", "▐", "▜", "▄", "▙", "▟", "█",
];

pub struct Buddy {
    who: Pet,
    act: Act,
    /// Seconds in this act.
    t: f64,
    seed: u64,
    still: bool,
    light: bool,
    pixels: Pixels,
    next: Option<f64>,
    kept: HashMap<Pixels, u32>,
    /// How large the kept pictures are, and for which ground.
    kept_for: (u32, bool, Pet),
    shown: Option<(u32, Rect, (u16, u16))>,
}

impl Buddy {
    pub fn new(who: Pet, reduced_motion: bool, seed: u64) -> Self {
        let mut b = Self {
            who,
            act: Act::Idle,
            t: 0.0,
            seed,
            still: reduced_motion,
            light: false,
            pixels: pet(who, Act::Idle, 0.0, seed),
            next: None,
            kept: HashMap::new(),
            kept_for: (0, false, who),
            shown: None,
        };
        b.look();
        b
    }

    /// Setting the act it is in changes nothing. Setting `Idle` lets a moment such as `Pass` finish first, but wakes a sleeper.
    pub fn set(&mut self, act: Act) {
        let over = self.act.seconds().is_some_and(|s| self.t >= s);
        let playing = self.act.seconds().is_some() && !over;
        let asleep = self.asleep();
        if act == self.act && !over && !asleep || act == Act::Idle && (playing || over && !asleep) {
            return;
        }
        (self.act, self.t) = (act, 0.0);
        self.look();
    }

    /// Somebody else takes its place, in the middle of the same act.
    pub fn become_pet(&mut self, who: Pet) {
        if self.who != who {
            self.who = who;
            self.look();
        }
    }

    pub fn who(&self) -> Pet {
        self.who
    }

    /// Tells it that the terminal has a light background.
    pub fn on_light(&mut self, light: bool) {
        self.light = light;
    }

    /// What was last set, even when it idles again since.
    pub fn act(&self) -> Act {
        self.act
    }

    pub fn tick(&mut self, dt: Duration) {
        self.t += dt.as_secs_f64();
        if self.next.is_some_and(|n| self.t >= n - 1e-6) {
            self.look();
        }
    }

    /// None: nothing will change until `set`.
    pub fn next_frame(&self) -> Option<Duration> {
        self.next
            .map(|n| Duration::from_secs_f64((n - self.t).max(0.001)))
    }

    fn asleep(&self) -> bool {
        self.moment(self.t).0 == Act::Sleep && self.act != Act::Sleep
    }

    /// What it is really doing `t` seconds into its act, and since when.
    fn moment(&self, t: f64) -> (Act, f64) {
        let (act, t) = match self.act.seconds() {
            Some(s) if t >= s => (Act::Idle, t - s),
            _ => (self.act, t),
        };
        match act {
            Act::Sleep => (act, t.min(DOZE)),
            Act::Idle if t >= TIRED => (Act::Sleep, (t - TIRED).min(DOZE)),
            Act::Idle => {
                let (n, u) = ((t / EVERY) as u64, t % EVERY - (EVERY - TREAT));
                match u {
                    u if u < 0.0 => (act, t),
                    u => match (n + self.seed) % 3 {
                        0 => (Act::Coffee, u),
                        1 => (Act::Walk, u),
                        // Once through, and then it looks as if nothing had been.
                        _ if u < crate::kind::TRICK => (Act::Trick, u),
                        _ => (act, t),
                    },
                }
            }
            _ => (act, t),
        }
    }

    fn picture(&self, frame: i64) -> Pixels {
        let t = frame as f64 / FPS;
        if self.still {
            return pet(self.who, self.act, self.act.still(), self.seed);
        }
        let (act, u) = self.moment(t);
        if self.moment(t).0 == Act::Walk && self.act != Act::Walk {
            return stroll(self.who, u, self.seed);
        }
        pet(self.who, act, u, self.seed)
    }

    /// Draws this moment and finds out when it will look different.
    fn look(&mut self) {
        let now = (self.t * FPS + 1e-3).floor() as i64;
        self.pixels = self.picture(now);
        self.next = None;
        if !self.still {
            // Idle waits a few seconds at most; sleep, for ever.
            self.next = (now + 1..now + 10 * FPS as i64)
                .find(|&f| self.picture(f) != self.pixels)
                .map(|f| f as f64 / FPS);
        }
    }

    /// In character cells: about ten by four with pixels, fourteen by six in quarter blocks.
    pub fn size(&self, cell: Option<(u16, u16)>) -> (u16, u16) {
        let Some(cell) = cell else {
            return SMALL;
        };
        let s = scale(cell);
        (
            (W as u32 * s).div_ceil(cell.0.max(1) as u32) as u16,
            (H as u32 * s).div_ceil(cell.1.max(1) as u32) as u16,
        )
    }

    /// Its pixels as they are, row by row, `None` where the ground shows. For tests and tools.
    pub fn dots(&self) -> (usize, Vec<Option<[u8; 3]>>) {
        let of = colours(self.who, self.light);
        (
            W,
            self.pixels
                .0
                .iter()
                .map(|&c| (c != 0).then(|| of[c as usize]))
                .collect(),
        )
    }

    /// In quarter blocks, standing on the last row of the area, in front of whatever ground is there. A quarter is twice as high as it is wide,
    /// so it stands for two pixels, one above the other. Then Hue keeps its shape.
    pub fn render(&self, area: Rect, buf: &mut Buffer, depth: Depth) {
        let area = area.intersection(buf.area);
        let (w, h) = (area.width.min(SMALL.0), area.height.min(SMALL.1));
        let left = W / 2 - w as usize;
        // Of two pixels the one that tells more: the eyes, then whatever is not just body or air.
        let rank = |c: u8| match c {
            0 => 0,
            1 => 1,
            INK => 3,
            _ => 2,
        };
        let at = |x: usize, up: usize| -> u8 {
            let y = |k: usize| {
                H.checked_sub(2 * up + k)
                    .map_or(0, |y| self.pixels.at(x, y))
            };
            let (upper, lower) = (y(2), y(1));
            if rank(upper) > rank(lower) {
                upper
            } else {
                lower
            }
        };
        for row in 0..h {
            for col in 0..w {
                let (x, up) = (2 * (left + col as usize), 2 * (h - 1 - row) as usize);
                let four = [(0, 1), (1, 1), (0, 0), (1, 0)].map(|(i, j)| at(x + i, up + j));
                let cell = &mut buf[(area.right() - w + col, area.bottom() - h + row)];
                quarters(
                    cell,
                    four,
                    depth,
                    self.act == Act::Ask,
                    &colours(self.who, self.light),
                );
            }
        }
    }

    /// The bytes that put it into the lower right of `area`, as pixels, empty when that is where it is. A picture seen before costs about
    /// a hundred bytes. The cells under it must be blank, but may have a background colour, which shows around it.
    pub fn image(&mut self, area: Rect, cell: (u16, u16)) -> Vec<u8> {
        let mut out = kitty::Out::new();
        let s = scale(cell);
        if self.kept_for != (s, self.light, self.who) || self.kept.len() >= KEEP {
            self.forget(&mut out);
            self.kept_for = (s, self.light, self.who);
        }
        let id = self.kept.get(&self.pixels).copied();
        let same_place = self.shown.is_some_and(|(_, a, c)| (a, c) == (area, cell));
        if same_place && id.is_some() && self.shown.map(|(i, ..)| i) == id {
            return out.done();
        }
        let (pw, ph) = (W as u32 * s, H as u32 * s);
        let (aw, ah) = (
            area.width as u32 * cell.0 as u32,
            area.height as u32 * cell.1 as u32,
        );
        if pw > aw || ph > ah {
            // No room: better nothing than half of it.
            if let Some((old, a, _)) = self.shown.take() {
                out.unplace(old);
                out.blank(a);
            }
            return out.done();
        }
        // tmux stretches a picture over all its cells, so there it has to have their size, with air at the left and above.
        let (gx, gy) = if kitty::tmux() {
            (aw - pw, ah - ph)
        } else {
            (0, 0)
        };
        let at = kitty::Spot::new(area, cell, aw - pw - gx, ah - ph - gy).front();
        let fresh = id.is_none();
        // In tmux there is only one picture, sent again each time.
        let id = id.unwrap_or_else(|| {
            if kitty::tmux() {
                self.shown.map_or_else(kitty::new_id, |s| s.0)
            } else {
                kitty::new_id()
            }
        });
        if fresh {
            let (w, h) = (pw + gx, ph + gy);
            let png = kitty::png(w, h, &colours(self.who, self.light), true, |y, row| {
                if y >= gy {
                    for (x, chunk) in row[gx as usize..].chunks_exact_mut(s as usize).enumerate() {
                        chunk.fill(self.pixels.at(x, ((y - gy) / s) as usize));
                    }
                }
            });
            out.send(id, kitty::Data::Png(&png), w, h, at);
            if kitty::tmux() {
                self.kept.clear();
            }
            self.kept.insert(self.pixels.clone(), id);
        } else {
            out.place(id, at, None);
        }
        // The new one first, then the old one goes: it never blinks.
        if let Some((old, ..)) = self.shown.filter(|o| o.0 != id) {
            out.unplace(old);
        }
        self.shown = Some((id, area, cell));
        out.done()
    }

    /// The bytes that take it off the screen and out of the terminal's memory. Also needed after the screen was wiped, so that it is sent again.
    pub fn clear(&mut self) -> Vec<u8> {
        let mut out = kitty::Out::new();
        self.forget(&mut out);
        out.done()
    }

    fn forget(&mut self, out: &mut kitty::Out) {
        for (_, id) in self.kept.drain() {
            out.delete(id);
        }
        if let Some((_, a, _)) = self.shown.take() {
            out.blank(a);
        }
    }
}

/// A few steps to the right, a look around, and backwards to where it came from.
fn stroll(who: Pet, u: f64, seed: u64) -> Pixels {
    const WAY: f64 = 4.0;
    let (act, t, x) = match u {
        u if u < 2.4 => (Act::Walk, u, u / 2.4 * WAY),
        u if u < 4.6 => (Act::Idle, 1.0 + u, WAY),
        u if u < 6.6 => (Act::Rewind, u, WAY - (u - 4.6) / 2.0 * WAY),
        _ => (Act::Idle, 0.0, 0.0),
    };
    let (p, dx) = (pet(who, act, t, seed), x.round() as usize);
    let mut q = p.clone();
    for y in 0..H {
        for x in 0..W {
            q.0[y * W + x] = if x >= dx { p.at(x - dx, y) } else { 0 };
        }
    }
    q
}

/// Whole screen pixels for each of its own, so that it is about four rows tall.
fn scale(cell: (u16, u16)) -> u32 {
    (4 * cell.1 as u32 / H as u32).max(1)
}

/// A character has two colours. Where the ground shows through that leaves one for all of its pixels.
fn quarters(
    cell: &mut ratatui::buffer::Cell,
    four: [u8; 4],
    depth: Depth,
    asks: bool,
    colours: &[[u8; 3]; SHADES],
) {
    if four == [0; 4] {
        return;
    }
    let mask = |on: &dyn Fn(u8) -> bool| {
        QUARTERS[(0..4)
            .filter(|&i| on(four[i]))
            .map(|i| 1 << i)
            .sum::<usize>()]
    };
    if depth == Depth::None {
        // Shape only: ink, print, the screen and the glass are holes, and so is the question mark.
        let on = |c: u8| !matches!(c, 0 | INK | PRINT | SLATE | GLASS) && !(asks && c == RED);
        let dim = if four.contains(&2) {
            Modifier::DIM
        } else {
            Modifier::empty()
        };
        cell.set_symbol(mask(&on))
            .set_style(Style::new().fg(Color::Reset).add_modifier(dim));
        return;
    }
    let colour = |c: u8| crate::paint(colours[c as usize], depth);
    let count = |c: u8| four.iter().filter(|&&f| f == c).count();
    // The most common one first. Among equals the eyes win, or it would go blind now and then.
    let mut found: Vec<u8> = four.iter().copied().filter(|&c| c != 0).collect();
    found.sort_by_key(|&c| (std::cmp::Reverse(count(c)), c != INK, c));
    found.dedup();
    let main = found[0];
    let style = Style::new().fg(colour(main));
    match found.get(1) {
        Some(&second) if !four.contains(&0) => {
            cell.set_symbol(mask(&|c| c != second))
                .set_style(style.bg(colour(second)));
        }
        _ => {
            cell.set_symbol(mask(&|c| c != 0)).set_style(style);
        }
    }
}
