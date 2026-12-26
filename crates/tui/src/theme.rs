//! Colours. The terminal keeps its own background and text colour; everything else is mixed from those two, one
//! accent, and green and red for results.

use ratatui::{
    buffer::Buffer,
    style::{Color, Modifier, Style},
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
    /// Ask the terminal; until it answers read REWIND_THEME, then COLORFGBG, else dark.
    #[default]
    Auto,
    Dark,
    Light,
}

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub colors: Colors,
    pub light: bool,
    /// What the terminal's background most likely is. For mixing only: the ground itself is never painted.
    pub ground: Color,
    /// Likewise its text colour.
    pub ink: Color,
    /// The composer and what the user said.
    pub fill: Color,
    pub said: Color,
    pub rule: Color,
    /// Line numbers and other things that only guide the eye. Never words.
    pub trace: Color,
    pub faint: Color,
    pub dim: Color,
    pub hot: Color,
    /// Inline code, strings: the text colour, warmed a little.
    pub warm: Color,
    pub pass: Color,
    pub gone: Color,
    pub pass_bg: Color,
    pub gone_bg: Color,
    pub pass_word: Color,
    pub gone_word: Color,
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
        let (ground, ink) = if light {
            (rgb(0xfbfaf8), rgb(0x24222a))
        } else {
            (rgb(0x16161a), rgb(0xe4e2e8))
        };
        Theme::on(ground, ink, light, colors)
    }

    /// Everything that follows from the two colours of the terminal.
    pub fn on(ground: Color, ink: Color, light: bool, colors: Colors) -> Self {
        let hot = if light { rgb(0x12835d) } else { rgb(0x5ecfa0) };
        let pass = if light { rgb(0x4d7c0f) } else { rgb(0x9ccc65) };
        let gone = if light { rgb(0xb8323a) } else { rgb(0xe5787f) };
        let of = |c, k| mix(ground, c, k);
        let fill = of(ink, 0.075);
        // Words must be easy to read on the ground and on a band, whatever the two colours of the terminal are.
        let readable = |from: f32, least: f32| {
            let reads =
                |k: &f32| contrast(of(ink, *k), ground).min(contrast(of(ink, *k), fill)) >= least;
            (0..)
                .map(|i| from + i as f32 * 0.02)
                .take_while(|k| *k < 0.95)
                .find(reads)
                .unwrap_or(0.95)
        };
        let faint = readable(0.44, 4.5);
        let dim = readable(faint + 0.12, 6.4).min(0.95);
        Theme {
            colors,
            light,
            ground,
            ink,
            fill,
            said: of(ink, 0.06),
            rule: of(ink, 0.18),
            trace: of(ink, if light { 0.48 } else { 0.40 }),
            faint: of(ink, faint),
            dim: of(ink, dim),
            hot,
            warm: mix(ink, hot, 0.55),
            pass,
            gone,
            pass_bg: of(pass, 0.11),
            gone_bg: of(gone, 0.11),
            pass_word: of(pass, 0.30),
            gone_word: of(gone, 0.30),
        }
    }

    /// The same with another accent.
    pub fn accented(self, hot: Color) -> Self {
        Theme {
            hot,
            warm: mix(self.ink, hot, 0.55),
            ..self
        }
    }

    /// The colours of a home screen, whose page is painted. Everything stands on glass, so nothing is faint.
    pub fn home(self, look: &rw_buddy::Look, light: bool) -> Self {
        let of = |c: rw_buddy::Rgb| Color::Rgb(c[0], c[1], c[2]);
        let base = Theme::on(of(look.page), of(look.text), light, self.colors);
        Theme {
            fill: of(look.field),
            dim: mix(base.ground, base.ink, if light { 0.88 } else { 0.86 }),
            faint: mix(base.ground, base.ink, if light { 0.82 } else { 0.80 }),
            ..base.accented(of(look.accent))
        }
    }

    pub fn text(&self) -> Style {
        Style::new()
    }
    pub fn strong(&self) -> Style {
        Style::new().add_modifier(Modifier::BOLD)
    }
    pub fn dim(&self) -> Style {
        Style::new().fg(self.dim)
    }
    pub fn faint(&self) -> Style {
        Style::new().fg(self.faint)
    }
    pub fn hot(&self) -> Style {
        Style::new().fg(self.hot)
    }
    /// A colour to mix with: the terminal's own text colour has no numbers of its own.
    pub fn solid(&self, c: Color) -> Color {
        if c == Color::Reset { self.ink } else { c }
    }
    /// No fills: bands need lines instead.
    pub fn flat(&self) -> bool {
        self.colors == Colors::None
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
                    if c.fg == self.hot || c.fg == self.gone {
                        c.modifier.insert(Modifier::BOLD);
                    }
                    if c.bg == self.pass_word || c.bg == self.gone_word {
                        c.modifier.insert(Modifier::UNDERLINED);
                    } else if c.bg == self.hot {
                        c.modifier.insert(Modifier::REVERSED);
                    } else if c.fg == self.dim
                        || c.fg == self.faint
                        || c.fg == self.trace
                        || c.fg == self.rule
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

/// None when the user has not said, so that the terminal may be asked.
pub fn wished_light() -> Option<bool> {
    match std::env::var("REWIND_THEME").as_deref() {
        Ok("light") => Some(true),
        Ok("dark") => Some(false),
        _ => None,
    }
}

fn detect_light() -> bool {
    wished_light().unwrap_or_else(|| {
        std::env::var("COLORFGBG")
            .ok()
            .and_then(|v| v.rsplit(';').next()?.parse::<u8>().ok())
            .is_some_and(|bg| bg == 7 || bg == 15)
    })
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

/// How far apart two colours are to the eye, from 1 to 21, as WCAG measures it.
pub fn contrast(a: Color, b: Color) -> f32 {
    let light = |c| {
        let line = |v: u8| match v as f32 / 255.0 {
            v if v <= 0.04045 => v / 12.92,
            v => ((v + 0.055) / 1.055).powf(2.4),
        };
        parts(c).map_or(0.0, |[r, g, b]| {
            0.2126 * line(r) + 0.7152 * line(g) + 0.0722 * line(b)
        })
    };
    let (a, b) = (light(a), light(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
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

#[cfg(test)]
#[test]
fn all_words_can_be_read() {
    let grounds = [
        (0x101010, 0xd8d8d8, false),
        (0x000000, 0xffffff, false),
        (0x282c34, 0xabb2bf, false),
        (0x1d2021, 0xebdbb2, false),
        (0xfbfaf7, 0x2b2a30, true),
        (0xffffff, 0x000000, true),
        (0xfdf6e3, 0x4a5a61, true),
    ];
    for (ground, ink, light) in grounds {
        let t = Theme::on(rgb(ground), rgb(ink), light, Colors::True);
        for on in [t.ground, t.fill] {
            assert!(
                contrast(t.faint, on) >= 4.4,
                "{ground:06x}: {}",
                contrast(t.faint, on)
            );
            assert!(
                contrast(t.dim, on) > contrast(t.faint, on),
                "{ground:06x}: secondary text comes before hints"
            );
        }
        assert!(contrast(t.trace, t.ground) < contrast(t.faint, t.ground));
    }
}
