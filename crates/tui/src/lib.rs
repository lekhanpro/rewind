//! The interface of Rewind. [`App`] holds the state and [`draw`] paints it; neither needs a terminal. [`run`] puts
//! the two in one.

mod anim;
mod app;
mod clean;
mod diff;
mod draw;
mod editor;
mod keys;
mod lanes;
mod md;
mod term;
mod theme;

pub use app::{App, At, Overlay, View};
pub use clean::clean;
pub use draw::draw;
pub use term::run;
pub use theme::{Colors, Mode, Theme};

#[derive(Clone, Debug)]
pub struct UiOptions {
    pub theme: Mode,
    pub colors: Colors,
    /// No motion at all. REWIND_REDUCED_MOTION turns it on too.
    pub reduced_motion: bool,
    pub mouse: bool,
    pub intro: bool,
}

impl Default for UiOptions {
    fn default() -> Self {
        UiOptions {
            theme: Mode::Auto,
            colors: Colors::Auto,
            reduced_motion: false,
            mouse: true,
            intro: true,
        }
    }
}

impl UiOptions {
    pub fn app(&self) -> App {
        let asked = std::env::var("REWIND_REDUCED_MOTION").is_ok_and(|v| !v.is_empty() && v != "0");
        App::new(
            Theme::new(self.theme, self.colors),
            self.reduced_motion || asked,
        )
    }
}
