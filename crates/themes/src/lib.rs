//! The home screen's living pictures. Each theme draws a plate of 200 by 100 round dots as a pure function of time, and
//! brings its own colours and its own lettering of the name. The designs are final: docs/design/themes holds the
//! approved originals, and `examples/compare.rs` measures how close a port is.
//!
//! Printing dots as round marks was learned from ascii.rest (MIT). Paintings are in the public domain; see `credit`.

pub mod kit;

pub const W: usize = 200;
pub const H: usize = 100;

pub type Rgb = [u8; 3];

/// One cell of the picture.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Dot {
    /// Radius in cells: 0 is no dot, 0.5 touches its neighbours, up to about 0.75 where a print overlaps.
    pub r: f32,
    pub ink: Rgb,
    /// What shows around the dot.
    pub ground: Rgb,
}

pub struct Plate(pub Vec<Dot>);

impl Default for Plate {
    fn default() -> Self {
        Plate(vec![Dot::default(); W * H])
    }
}

/// Colours of the page and of the text around the picture.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub page: Rgb,
    /// Behind the prompt.
    pub field: Rgb,
    pub text: Rgb,
    pub dim: Rgb,
    /// Cursor and mode.
    pub accent: Rgb,
}

/// The name in this theme's lettering, as fine dots.
pub struct Logo {
    pub w: usize,
    pub h: usize,
    /// Side of one of its cells, in picture cells: 0.52 for a grid of 2.6 px beside one of 5 px.
    pub pitch: f32,
    /// Row by row: radius in cells and colour.
    pub dots: Vec<(f32, Rgb)>,
}

pub trait Theme: Send {
    /// Short and lowercase, for settings.
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    /// Painter, title, year and source, or that it is our own.
    fn credit(&self) -> &'static str;
    /// Seconds until everything repeats.
    fn length(&self) -> f64;
    /// The version it was designed for first.
    fn prefers_dark(&self) -> bool;
    fn look(&self, dark: bool) -> Look;
    /// `t` seconds after it appeared: letters may write themselves in during the first second, then rest.
    fn logo(&self, dark: bool, t: f64) -> Logo;
    /// The picture at time `t`. Same `t`, same plate.
    fn draw(&mut self, dark: bool, t: f64, plate: &mut Plate);
}
