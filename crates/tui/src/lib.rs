//! The interface of Rewind. [`App`] holds the state and [`draw`] paints it; neither needs a terminal. [`Ui`] puts the
//! two in one, and [`run`] is the short way to it.

mod anim;
mod app;
mod approve;
mod bind;
mod clean;
mod clip;
mod commits;
pub mod connect;
mod crew;
mod dial;
mod diff;
mod draw;
mod editor;
mod jobs;
mod keys;
mod lanes;
mod md;
mod popup;
mod review;
mod risk;
mod row;
mod seat;
pub mod shelf;
mod term;
mod theme;
mod verdict;
mod work;

pub use app::{App, At, Effect, Page};
pub use approve::{Approval, Approve};
pub use bind::Bindings;
pub use clean::clean;
pub use clip::Clip;
pub use crew::Open;
pub use draw::draw;
pub(crate) use draw::usage::Memory;
pub use term::{Ui, run};
pub use theme::{Colors, Mode, Theme};
pub use work::Work;

use rw_core::Usage;
use std::{fmt, future::Future, pin::Pin, sync::Arc};

/// An answer that takes a moment.
pub type Later<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// What the interface can ask of the program around it.
pub trait Host: Send + Sync {
    /// The models to choose from. Only called when the user opens that list, since it may go over the network.
    fn models(&self) -> Pin<Box<dyn Future<Output = Result<Vec<ModelChoice>, String>> + Send>>;
    /// Earlier sessions of the project, newest first. Read in the background, since they can be long.
    fn past(&self) -> Pin<Box<dyn Future<Output = Vec<SessionInfo>> + Send>> {
        Box::pin(async { vec![] })
    }
    /// What sessions take on the disk, by their ids. Only called when the user opens the list of them.
    fn sizes(&self) -> Later<Vec<(String, String)>> {
        Box::pin(async { vec![] })
    }
    /// Gives the open session a name, and says what it is called now. An empty name takes the user's own away.
    fn rename(&self, _name: &str) -> Result<String, String> {
        Err("Sessions cannot be renamed here".into())
    }
    /// Deletes an earlier session for good. Says how much room that made.
    fn delete(&self, _id: &str) -> Later<Result<String, String>> {
        Box::pin(async { Err("Sessions cannot be deleted here".into()) })
    }
    /// Dollars for one reply, where the price is known. `model` is None for the one the session started with.
    fn cost(&self, model: Option<&str>, usage: &Usage) -> Option<f64>;
    /// The effort levels of a model, lowest first. Empty when unknown.
    fn efforts(&self, model: Option<&str>) -> Vec<String>;
    /// A few words to show beside the model all the time, such as whose plan it uses.
    fn beside(&self, _model: Option<&str>) -> Option<String> {
        None
    }
    /// Whether `connect` does anything. Without it `/model` is a plain list of `models`.
    fn can_connect(&self) -> bool {
        false
    }
    /// Does what the user asked for on the screen of `/model` and `/connect`. Returns at once; `tell` gets the answers.
    fn connect(&self, _ask: connect::Ask, _tell: connect::Tell) {}
    /// Whether `shelf` does anything. Without it `/mcp` only says how the servers are doing.
    fn has_shelf(&self) -> bool {
        false
    }
    /// Does what the user asked for on the screen of `/plugins` and `/mcp`. Returns at once; `tell` gets the answers.
    fn shelf(&self, _ask: shelf::Ask, _tell: shelf::Tell) {}
    /// The models that go on when the chosen one has reached a limit, in their order.
    fn fallback(&self) -> Vec<String> {
        vec![]
    }
    /// From now on, and remembered.
    fn set_fallback(&self, _: Vec<String>) -> Result<(), String> {
        Err("There are no other models here".into())
    }
    /// The model that works for helpers. None when that is the model of the session.
    fn helper(&self) -> Option<String> {
        None
    }
    /// From now on, and remembered.
    fn set_helper(&self, _: Option<&str>) -> Result<(), String> {
        Err("There are no other models here".into())
    }
    /// Remember who keeps the user company, by its id, or "none".
    fn keep_pet(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    /// Remember how the user wants the home screen, for the next start. The error is for the user.
    fn keep(&self, _: &HomeLook) -> Result<(), String> {
        Ok(())
    }
}

pub use rw_buddy::Pet;

/// When the user is told that something is finished or waits for an answer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Notify {
    /// Only while another window has the focus, as far as the terminal says so.
    #[default]
    Away,
    Always,
    Never,
}

/// How the home screen looks.
#[derive(Clone, Debug, PartialEq)]
pub struct HomeLook {
    /// The id of a theme, "surprise" for another one every day, or "off".
    pub theme: String,
    /// Its dark or light version; Auto follows the terminal.
    pub version: Mode,
    /// The picture whole and in a frame, instead of filling the window.
    pub gallery: bool,
}

impl Default for HomeLook {
    fn default() -> Self {
        HomeLook {
            theme: "koi".into(),
            version: Mode::Auto,
            gallery: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelChoice {
    /// What `SetModel` takes.
    pub id: String,
    /// Size and price, for people.
    pub about: String,
}

/// An earlier session of this project.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionInfo {
    pub id: String,
    pub title: String,
    /// "2 h ago".
    pub when: String,
    pub steps: usize,
    /// What was asked in it, oldest first, to find again.
    pub prompts: Vec<String>,
}

/// Why the interface closed.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Leave {
    #[default]
    Quit,
    /// Go on with this session.
    Open(String),
}

#[derive(Clone)]
pub struct UiOptions {
    pub theme: Mode,
    pub colors: Colors,
    /// No motion at all. REWIND_REDUCED_MOTION turns it on too.
    pub reduced_motion: bool,
    /// The mode to begin in.
    pub work: Work,
    pub mouse: bool,
    /// Begin with the home screen when nothing has been said yet.
    pub home: bool,
    pub look: HomeLook,
    /// This is the first start, so the home screen says how to change it.
    pub welcome: bool,
    /// There is no model to work with, so the ways to get one are shown at once.
    pub unconnected: bool,
    pub name: String,
    /// Shown until the engine says so itself.
    pub project: Option<std::path::PathBuf>,
    pub model: String,
    pub version: String,
    /// Whether the companion is there.
    pub companion: bool,
    /// Who that is.
    pub pet: rw_buddy::Pet,
    pub vim: bool,
    /// When to ring and to tell the desktop.
    pub notify: Notify,
    /// Keys of the user's own.
    pub keys: Bindings,
    /// The program can go on with another session after [`Leave::Open`].
    pub can_switch: bool,
    /// Something to ask that fits this project.
    pub example: Option<String>,
    /// The usual check, for races.
    pub check: Option<String>,
    /// Beside the session: what its agents did, so that the crew view has them again after a restart.
    pub crew: Option<std::path::PathBuf>,
    pub host: Option<Arc<dyn Host>>,
}

impl fmt::Debug for UiOptions {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("UiOptions")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl Default for UiOptions {
    fn default() -> Self {
        UiOptions {
            theme: Mode::Auto,
            colors: Colors::Auto,
            reduced_motion: false,
            work: Work::Ask,
            mouse: true,
            home: true,
            look: HomeLook::default(),
            welcome: false,
            unconnected: false,
            name: "rewind".into(),
            project: None,
            model: String::new(),
            version: String::new(),
            companion: true,
            pet: rw_buddy::Pet::Hue,
            vim: false,
            notify: Notify::default(),
            keys: Bindings::default(),
            can_switch: false,
            example: None,
            check: None,
            crew: None,
            host: None,
        }
    }
}

impl UiOptions {
    fn still(&self) -> bool {
        self.reduced_motion
            || std::env::var("REWIND_REDUCED_MOTION").is_ok_and(|v| !v.is_empty() && v != "0")
    }

    pub fn app(&self) -> App {
        App::with(Theme::new(self.theme, self.colors), self.still(), self)
    }
}
