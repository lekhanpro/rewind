//! Tiny letters and digits, two pixels to a cell.

use super::put;
use ratatui::{buffer::Buffer, layout::Rect, style::Color};

const DIGITS: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b010, 0b010, 0b010],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];

/// r e w i n d, seven pixels high.
const WORD: [[&str; 7]; 6] = [
    ["   ", "   ", "###", "#  ", "#  ", "#  ", "#  "],
    ["    ", "    ", "####", "#  #", "####", "#   ", "####"],
    [
        "     ", "     ", "# # #", "# # #", "# # #", "# # #", "#####",
    ],
    ["#", " ", "#", "#", "#", "#", "#"],
    ["    ", "    ", "####", "#  #", "#  #", "#  #", "#  #"],
    ["   #", "   #", "####", "#  #", "#  #", "#  #", "####"],
];
const WORD_WIDTH: u16 = 26;

pub fn word_size(scale: u16) -> (u16, u16) {
    (WORD_WIDTH * scale, (7 * scale).div_ceil(2))
}

/// `color` gives the colour of a column, or None to leave it out.
pub fn word(buf: &mut Buffer, area: Rect, scale: u16, color: impl Fn(u16) -> Option<Color>) {
    let rows: Vec<Vec<u8>> = (0..7)
        .map(|r| WORD.map(|l| l[r]).join(" ").into_bytes())
        .collect();
    let on = |x: u16, y: u16| {
        rows.get((y / scale) as usize)
            .is_some_and(|r| r[(x / scale) as usize] == b'#')
    };
    let (w, h) = word_size(scale);
    for x in 0..w {
        let Some(c) = color(x) else { continue };
        for y in 0..h {
            let (up, down) = (on(x, y * 2), on(x, y * 2 + 1));
            if up || down {
                put(buf, area, area.x + x, area.y + y, block(up, down), c);
            }
        }
    }
}

fn block(up: bool, down: bool) -> &'static str {
    match (up, down) {
        (true, true) => "█",
        (true, false) => "▀",
        (false, true) => "▄",
        _ => " ",
    }
}

/// A counter wheel: `value` between two whole numbers shows the digits rolling past.
pub fn counter(buf: &mut Buffer, area: Rect, value: f32, lead: Color, color: Color) {
    let value = value.max(0.0);
    let (low, part) = (value.floor() as u32, value.fract());
    let places = if low >= 999 { 4 } else { 3 };
    for i in 0..places {
        let ten = 10u32.pow(places - 1 - i);
        let (a, b) = ((low / ten) % 10, ((low + 1) / ten) % 10);
        let shift = if a == b {
            0
        } else {
            (part * 6.0).round() as i32
        };
        let on = |col: u32, y: i32| {
            let y = y + shift;
            let (digit, row) = if y < 6 { (a, y) } else { (b, y - 6) };
            DIGITS[digit as usize]
                .get(row as usize)
                .is_some_and(|r| r >> (2 - col) & 1 == 1)
        };
        let color = if low + (part > 0.5) as u32 >= ten || ten == 1 {
            color
        } else {
            lead
        };
        for row in 0..3u16 {
            for col in 0..3 {
                let s = block(on(col, row as i32 * 2), on(col, row as i32 * 2 + 1));
                put(
                    buf,
                    area,
                    area.x + (i * 4 + col) as u16,
                    area.y + row,
                    s,
                    color,
                );
            }
        }
    }
}
