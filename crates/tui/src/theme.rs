//! One warm palette with one signature colour, and its reduction to what the terminal can show.

use ratatui::{
    buffer::Buffer,
    style::{Color, Modifier},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Colors {
    /// Read COLORTERM, TERM and NO_COLOR.
    #[default]
    Auto,
    True,
    Indexed,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    /// Read REWIND_THEME, then COLORFGBG, else dark.
    #[default]
    Auto,
    Dark,
    Light,
}

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub colors: Colors,
    pub ground: Color,
    pub raised: Color,
    pub rule: Color,
    pub faint: Color,
    pub dim: Color,
    pub soft: Color,
    pub bone: Color,
    /// The playhead, and whatever it is about to touch. Nothing else.
    pub hot: Color,
    pub pass: Color,
    pub gone: Color,
    pub pass_bg: Color,
    pub gone_bg: Color,
    pub sand: Color,
}

const fn rgb(v: u32) -> Color {
    Color::Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

impl Theme {
    pub fn new(mode: Mode, colors: Colors) -> Self {
        let colors = match colors {
            Colors::Auto => detect_colors(),
            c => c,
        };
        let light = match mode {
            Mode::Auto => detect_light(),
            m => m == Mode::Light,
        };
        if light {
            Theme {
                colors,
                ground: rgb(0xf4eee2),
                raised: rgb(0xeae2d3),
                rule: rgb(0xd3c8b6),
                faint: rgb(0x8d8170),
                dim: rgb(0x6d6253),
                soft: rgb(0x473f35),
                bone: rgb(0x1c1712),
                hot: rgb(0xd83a0a),
                pass: rgb(0x4c7431),
                gone: rgb(0xa2402f),
                pass_bg: rgb(0xe2e8cf),
                gone_bg: rgb(0xf2dacd),
                sand: rgb(0x8a5a16),
            }
        } else {
            Theme {
                colors,
                ground: rgb(0x12100d),
                raised: rgb(0x1c1914),
                rule: rgb(0x373128),
                faint: rgb(0x766c5f),
                dim: rgb(0x9c9080),
                soft: rgb(0xc9beae),
                bone: rgb(0xf0e7d8),
                hot: rgb(0xff4f1c),
                pass: rgb(0x93b878),
                gone: rgb(0xbd6152),
                pass_bg: rgb(0x1a2115),
                gone_bg: rgb(0x281814),
                sand: rgb(0xd3ae7c),
            }
        }
    }

    /// Reduce a finished frame to the colours the terminal has. Drawing itself always works in true colour.
    pub fn reduce(&self, buf: &mut Buffer) {
        match self.colors {
            Colors::True | Colors::Auto => {}
            Colors::Indexed => {
                for c in &mut buf.content {
                    c.fg = indexed(c.fg);
                    c.bg = indexed(c.bg);
                }
            }
            Colors::None => {
                for c in &mut buf.content {
                    if c.fg == self.hot || c.bg == self.hot {
                        c.modifier.insert(Modifier::BOLD);
                    }
                    if c.bg == self.hot {
                        c.modifier.insert(Modifier::REVERSED);
                    } else if luma(c.fg).abs_diff(luma(self.ground))
                        < luma(self.faint).abs_diff(luma(self.ground)) + 8
                    {
                        c.modifier.insert(Modifier::DIM);
                    }
                    c.fg = Color::Reset;
                    c.bg = Color::Reset;
                }
            }
        }
    }
}

fn detect_colors() -> Colors {
    let var = |k| std::env::var(k).unwrap_or_default();
    if !var("NO_COLOR").is_empty() {
        return Colors::None;
    }
    let (term, depth) = (var("TERM"), var("COLORTERM"));
    let known = ["kitty", "ghostty", "alacritty", "wezterm", "foot", "direct"];
    if depth.contains("truecolor")
        || depth.contains("24bit")
        || known.iter().any(|k| term.contains(k))
    {
        Colors::True
    } else {
        Colors::Indexed
    }
}

fn detect_light() -> bool {
    match std::env::var("REWIND_THEME").as_deref() {
        Ok("light") => return true,
        Ok("dark") => return false,
        _ => {}
    }
    std::env::var("COLORFGBG")
        .ok()
        .and_then(|v| v.rsplit(';').next()?.parse::<u8>().ok())
        .is_some_and(|bg| bg == 7 || bg == 15)
}

fn parts(c: Color) -> Option<[u8; 3]> {
    match c {
        Color::Rgb(r, g, b) => Some([r, g, b]),
        _ => None,
    }
}

pub fn luma(c: Color) -> u32 {
    parts(c).map_or(0, |[r, g, b]| (r as u32 * 3 + g as u32 * 6 + b as u32) / 10)
}

/// `a` at 0, `b` at 1.
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let (Some(x), Some(y)) = (parts(a), parts(b)) else {
        return if t < 0.5 { a } else { b };
    };
    let t = t.clamp(0.0, 1.0);
    let f = |i: usize| (x[i] as f32 + (y[i] as f32 - x[i] as f32) * t).round() as u8;
    Color::Rgb(f(0), f(1), f(2))
}

fn indexed(c: Color) -> Color {
    let Some(p) = parts(c) else { return c };
    let far = |q: [u8; 3]| {
        (0..3)
            .map(|i| (p[i] as i32 - q[i] as i32).pow(2))
            .sum::<i32>()
    };
    let step = |v: u8| if v < 48 { 0 } else if v < 115 { 1 } else { (v as u16 - 35) / 40 } as u8;
    let level = |s: u8| if s == 0 { 0 } else { 55 + s * 40 };
    let s = p.map(step);
    let cube = 16 + 36 * s[0] + 6 * s[1] + s[2];
    let avg = p.iter().map(|&v| v as u16).sum::<u16>() / 3;
    let grey = ((avg.max(8) - 8) / 10).min(23) as u8;
    let (g, q) = (8 + grey * 10, s.map(level));
    Color::Indexed(if far([g; 3]) < far(q) {
        232 + grey
    } else {
        cube
    })
}
