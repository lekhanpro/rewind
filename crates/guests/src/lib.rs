//! Other agents as guests: Claude Code, Codex, Antigravity, OpenCode, Qoder and any program that speaks the Agent Client
//! Protocol, started as the user installed them and signed in by the user.
//!
//! ```text
//! find_all()  ->  Found  ->  sheet(): what the user agrees to, kept by Consents
//!                   |
//!                 Guest::new(den, found, options)
//!                   |
//!                 work(Work::at(tree, step, ..))  ->  News ... News::Step(Draft) ... End
//! ```
//!
//! A guest lives in one sandbox on the layers of its run (`Den`). Whenever all tools it called have ended, what it
//! changed is copied into a new layer while it goes on, so its work can be rewound like any other.
//!
//! Of the user's home it gets only what `Program` names: its sign-in to change, its settings to read, and copies of files
//! that are both. So a guest that was led astray leaves nothing behind that runs outside the sandbox later. Where a maker
//! does not say what its files are for, the page to agree to says that this cannot be promised.

mod acp;
mod claude;
mod codex;
mod den;
mod find;
mod form;
mod guest;
mod look;
mod news;
mod past;
mod program;
mod talk;
mod wire;

pub use den::{Den, Input, Kept, Lodging, Output, Pipes, Stay};
pub use find::{Consents, Found, Sheet, find, find_all};
pub use guest::{Guest, Options, Patience, Steering, Trust};
pub use news::{Answer, Ask, Choice, Cost, Draft, End, Kind, News, Stop, Trouble};
pub use past::{Mark, Work};
pub use program::{Around, Place, Program, Speaks, With, known};
