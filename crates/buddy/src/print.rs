//! The picture in characters, for terminals without graphics: half blocks, so that every character is two square pixels. Braille and quarter
//! blocks were tried for all themes. They have more dots, but only two colours for all of a character, and lose the painting. Only the name on
//! the plain page of the gallery is in braille.

use crate::{Depth, paint};
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
    style::Color,
};
use rw_themes::{Image, Rgb};
use std::collections::HashMap;

/// Pixels in a character.
pub const GRAIN: (u16, u16) = (1, 2);

pub struct Grid {
    w: u16,
    cells: Vec<(Color, Color)>,
    /// Braille over them.
    dots: Vec<(usize, char, Color)>,
}

impl Grid {
    pub fn draw(&self, area: Rect, buf: &mut Buffer) {
        let area = area.intersection(buf.area);
        for y in area.y..area.bottom() {
            for x in area.x..area.right().min(self.w) {
                let Some(&(up, low)) = self.cells.get(y as usize * self.w as usize + x as usize)
                else {
                    return;
                };
                let cell = &mut buf[(x, y)];
                cell.set_bg(low);
                if up != low {
                    cell.set_char('▀').set_fg(up);
                }
            }
        }
        for &(i, c, ink) in &self.dots {
            let at = Position::new((i % self.w as usize) as u16, (i / self.w as usize) as u16);
            if area.contains(at) {
                buf[at].set_char(c).set_fg(ink);
            }
        }
    }
}

/// Every cell that changes is sent as text, so one that changes a little stays as it was. `was` is what the terminal shows.
pub fn settle(img: &Image, was: &mut Image) {
    if was.px.len() != img.px.len() {
        return *was = img.clone();
    }
    for (a, b) in was
        .px
        .as_chunks_mut::<3>()
        .0
        .iter_mut()
        .zip(img.px.as_chunks::<3>().0)
    {
        if (0..3).any(|i| a[i].abs_diff(b[i]) > 6) {
            *a = *b;
        }
    }
}

pub fn build(img: &Image, braille: &[(usize, u8, Rgb)], w: u16, depth: Depth) -> Grid {
    let mut known: HashMap<Rgb, Color> = HashMap::new();
    let mut colour = |c: Rgb| match depth {
        // Looking for the nearest takes a while, and the same few come again and again.
        Depth::Indexed => *known
            .entry(c.map(|v| v & 0xfc))
            .or_insert_with_key(|c| paint(*c, depth)),
        _ => paint(c, depth),
    };
    let rows = img.px.as_chunks::<3>().0.chunks_exact(2 * img.w.max(1));
    let cells = rows
        .flat_map(|two| {
            let (up, low) = two.split_at(img.w);
            up.iter().zip(low)
        })
        .map(|(a, b)| (colour(*a), colour(*b)))
        .collect();
    let dots = braille.iter().map(|&(i, bits, ink)| {
        (
            i,
            char::from_u32(0x2800 + bits as u32).unwrap_or(' '),
            colour(ink),
        )
    });
    let dots = dots.collect();
    Grid { w, cells, dots }
}
