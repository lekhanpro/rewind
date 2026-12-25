//! A small grid of square pixels, drawn as half blocks. Pixels without ink leave the terminal as it is.

use crate::Depth;
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ink {
    pub rgb: [u8; 3],
    /// Its colour of 256, when the nearest one is not the best looking one.
    pub idx: Option<u8>,
    /// Filled when there is no colour. The others are holes.
    pub on: bool,
}

impl Ink {
    pub const fn new(hex: u32, idx: u8, on: bool) -> Ink {
        Ink { rgb: [(hex >> 16) as u8, (hex >> 8) as u8, hex as u8], idx: Some(idx), on }
    }

    pub fn mix(self, to: Ink, k: f32) -> Ink {
        if k <= 0.0 || self.rgb == to.rgb {
            return self;
        }
        if k >= 1.0 {
            return to;
        }
        let near = if k < 0.5 { self } else { to };
        Ink { rgb: std::array::from_fn(|i| lerp(self.rgb[i], to.rgb[i], k)), idx: None, on: near.on }
    }

    pub fn color(self, depth: Depth) -> Color {
        match depth {
            Depth::True => Color::Rgb(self.rgb[0], self.rgb[1], self.rgb[2]),
            Depth::Indexed => Color::Indexed(self.idx.unwrap_or_else(|| nearest(self.rgb))),
            Depth::None => Color::Reset,
        }
    }
}

fn lerp(a: u8, b: u8, k: f32) -> u8 {
    (a as f32 + (b as f32 - a as f32) * k).round() as u8
}

/// The closest of the 240 fixed colours. The first 16 belong to the user's theme, so they are not used.
pub fn nearest(c: [u8; 3]) -> u8 {
    const STEPS: [i32; 6] = [0, 95, 135, 175, 215, 255];
    let step = |v: u8| (0..6).min_by_key(|&i| (STEPS[i] - v as i32).abs()).unwrap_or(0);
    let far = |p: [i32; 3]| {
        let d: [i32; 3] = std::array::from_fn(|i| p[i] - c[i] as i32);
        3 * d[0] * d[0] + 5 * d[1] * d[1] + 2 * d[2] * d[2]
    };
    let [r, g, b] = c.map(step);
    let cube = [STEPS[r], STEPS[g], STEPS[b]];
    let gray = ((c.iter().map(|&v| v as i32).sum::<i32>() / 3 - 8 + 5) / 10).clamp(0, 23);
    if far([8 + gray * 10; 3]) < far(cube) { 232 + gray as u8 } else { (16 + 36 * r + 6 * g + b) as u8 }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Canvas {
    pub w: i32,
    pub h: i32,
    px: Vec<Option<Ink>>,
}

impl Canvas {
    pub fn new(w: i32, h: i32) -> Canvas {
        Canvas { w, h, px: vec![None; (w * h) as usize] }
    }

    pub fn get(&self, x: i32, y: i32) -> Option<Ink> {
        if x < 0 || y < 0 || x >= self.w || y >= self.h { None } else { self.px[(y * self.w + x) as usize] }
    }

    pub fn put(&mut self, x: i32, y: i32, ink: Ink) {
        if x >= 0 && y >= 0 && x < self.w && y < self.h {
            self.px[(y * self.w + x) as usize] = Some(ink);
        }
    }

    /// Its top left corner at x, y. Clipped to the area.
    pub fn draw(&self, x: i32, y: i32, area: Rect, buf: &mut Buffer, depth: Depth) {
        let area = area.intersection(buf.area);
        for row in 0..(self.h + 1) / 2 {
            for col in 0..self.w {
                let (cx, cy) = (x + col, y + row);
                if cx < area.left() as i32 || cy < area.top() as i32 || cx >= area.right() as i32 || cy >= area.bottom() as i32 {
                    continue;
                }
                let (up, down) = (self.get(col, row * 2), self.get(col, row * 2 + 1));
                if up.is_none() && down.is_none() {
                    continue;
                }
                let cell = &mut buf[(cx as u16, cy as u16)];
                cell.modifier = Modifier::empty();
                if depth == Depth::None {
                    let on = |p: Option<Ink>| p.is_some_and(|p| p.on);
                    cell.set_symbol(match (on(up), on(down)) {
                        (true, true) => "█",
                        (true, false) => "▀",
                        (false, true) => "▄",
                        _ => " ",
                    });
                    cell.fg = Color::Reset;
                    continue;
                }
                match (up.map(|p| p.color(depth)), down.map(|p| p.color(depth))) {
                    (Some(a), Some(b)) if a == b => {
                        // A space has no seam in any font.
                        cell.set_symbol(" ");
                        cell.bg = a;
                    }
                    (Some(a), Some(b)) => {
                        cell.set_symbol("▀");
                        cell.fg = a;
                        cell.bg = b;
                    }
                    (Some(a), None) => {
                        cell.set_symbol("▀");
                        cell.fg = a;
                    }
                    (None, Some(b)) => {
                        cell.set_symbol("▄");
                        cell.fg = b;
                    }
                    _ => {}
                }
            }
        }
    }
}
