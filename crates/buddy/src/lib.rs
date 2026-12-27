//! Everything drawn that is not text: the companions, of whom Hue was the first, and the living picture of the home screen, whose themes come from `rw_themes`.
//!
//! Both draw either with real pixels (the kitty graphics protocol) or with characters. `cell` is the size of one character cell in screen
//! pixels, or None where the terminal has no graphics; `kitty::ask` finds out. With pixels leave the cells blank and write the bytes of
//! `image` right after the frame.

mod burst;
pub mod gallery;
mod glass;
mod hue;
mod kind;
pub mod kitty;
mod panel;
mod parade;
mod pet;
mod press;
mod print;
mod quick;
mod scene;
mod touch;

pub use burst::Burst;
pub use hue::{Act, Buddy};
pub use kind::Pet;
pub use panel::{Bell, Panel};
pub use parade::Parade;
pub use rw_themes::{Look, Rgb};

use ratatui::style::Color;

/// How many colours the terminal has.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Depth {
    True,
    Indexed,
    None,
}

fn paint([r, g, b]: [u8; 3], depth: Depth) -> Color {
    match depth {
        Depth::True => Color::Rgb(r, g, b),
        Depth::Indexed => Color::Indexed(nearest([r, g, b])),
        Depth::None => Color::Reset,
    }
}

/// The nearest of the 240 fixed colours. Losing the hue is worse than being a little too light, or every dark blue would turn grey.
fn nearest(c: [u8; 3]) -> u8 {
    const STEP: [i32; 6] = [0, 95, 135, 175, 215, 255];
    let c = c.map(i32::from);
    let off = |o: [i32; 3]| {
        let d: [i32; 3] = std::array::from_fn(|i| o[i] - c[i]);
        let mean = d.iter().sum::<i32>() / 3;
        d.iter().map(|v| v * v + 2 * (v - mean).pow(2)).sum::<i32>()
    };
    let cube = (0..216).map(|i| {
        (
            16 + i,
            [
                STEP[i as usize / 36],
                STEP[i as usize / 6 % 6],
                STEP[i as usize % 6],
            ],
        )
    });
    let greys = (0..24).map(|i| (232 + i, [8 + 10 * i32::from(i); 3]));
    cube.chain(greys)
        .min_by_key(|(_, o)| off(*o))
        .map_or(16, |(i, _)| i)
}
