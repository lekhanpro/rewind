//! Workflows: short scripts that direct many agents, in the format of Claude Code. See docs/design/hub.md, section 5.
//!
//! [`Library`] finds scripts, [`Flow`] previews, starts and resumes them, and [`spec`] is the tool by which a model uses all this. Who
//! the agents are is up to the program: it implements [`Agents`]. Nothing here touches files of the project; the joined
//! result comes back as [`Outcome::files`], a list of what to take from whose work.

pub mod fake;
mod join;
mod journal;
mod js;
mod library;
mod player;
mod preview;
mod run;
mod schema;
mod script;
mod tool;

pub use join::{Conflict, Pick, Touched, Work};
pub use library::{Folder, Found, Library, Owner, READY_MADE, typed};
#[doc(hidden)]
pub use player::confine;
pub use player::script_process;
pub use preview::{Agreed, Beyond, Preview, Range, Stage};
pub use run::{
    Act, Again, Agents, Aside, Control, Controls, Done, Earlier, Failed, Flow, FlowEvent, How,
    Left, Limits, Outcome, Running, Say, Start, Task,
};
pub use schema::Shape;
pub use script::{Meta, Phase, Script, ScriptError};
pub use tool::{GUIDE, Request, TOOL, request, spec};
