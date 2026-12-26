//! Colours, mixed from the terminal's own ground and ink the same way as in the rest of the app: one accent, green and
//! red for results, everything else a shade of grey.

use ratatui::style::{Color, Modifier, Style};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub ground: Color,
    pub ink: Color,
    pub hot: Color,
    pub pass: Color,
    pub gone: Color,
    pub warm: Color,
    pub fill: Color,
    /// Under the pointer.
    pub hover: Color,
    pub rule: Color,
    pub faint: Color,
    pub dim: Color,
    pub pass_bg: Color,
    pub gone_bg: Color,
}

const fn rgb(v: u32) -> Color {
    Color::Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

impl Theme {
    pub fn dark() -> Self {
        Theme::on(rgb(0x16161a), rgb(0xe4e2e8), rgb(0x5ecfa0), false)
    }

    pub fn light() -> Self {
        Theme::on(rgb(0xfbfaf8), rgb(0x24222a), rgb(0x12835d), true)
    }

    /// From the terminal's background and text colour, and the accent in use. Colours that are not RGB cannot be
    /// mixed and stay as they are.
    pub fn on(ground: Color, ink: Color, hot: Color, light: bool) -> Self {
        let pass = if light { rgb(0x4d7c0f) } else { rgb(0x9ccc65) };
        let gone = if light { rgb(0xb8323a) } else { rgb(0xe5787f) };
        let of = |c, k| mix(ground, c, k);
        Theme {
            ground,
            ink,
            hot,
            pass,
            gone,
            warm: mix(ink, hot, 0.55),
            fill: of(ink, 0.075),
            hover: of(ink, 0.035),
            rule: of(ink, 0.18),
            faint: of(ink, if light { 0.48 } else { 0.40 }),
            dim: of(ink, if light { 0.66 } else { 0.60 }),
            pass_bg: of(pass, 0.11),
            gone_bg: of(gone, 0.11),
        }
    }

    pub(crate) fn text(&self) -> Style {
        Style::new()
    }
    pub(crate) fn strong(&self) -> Style {
        Style::new().add_modifier(Modifier::BOLD)
    }
    pub(crate) fn dim(&self) -> Style {
        Style::new().fg(self.dim)
    }
    pub(crate) fn faint(&self) -> Style {
        Style::new().fg(self.faint)
    }
    pub(crate) fn hot(&self) -> Style {
        Style::new().fg(self.hot)
    }
    pub(crate) fn pass(&self) -> Style {
        Style::new().fg(self.pass)
    }
    pub(crate) fn gone(&self) -> Style {
        Style::new().fg(self.gone)
    }
}

/// `a` at 0, `b` at 1.
pub(crate) fn mix(a: Color, b: Color, t: f32) -> Color {
    let (Color::Rgb(ar, ag, ab), Color::Rgb(br, bg, bb)) = (a, b) else {
        return if t < 0.5 { a } else { b };
    };
    let t = t.clamp(0.0, 1.0);
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color::Rgb(f(ar, br), f(ag, bg), f(ab, bb))
}
