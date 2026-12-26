//! Rewind inside editors, through the Agent Client Protocol (agentclientprotocol.com), version 1.
//!
//! The editor starts `rewind acp` and talks to it over standard input and output. This crate knows the protocol and
//! how to show a session; opening sessions is left to a [`Host`]. Every session of the connection has an engine of its
//! own.
//!
//! What a user of an editor has to know about Rewind is that the agent works in layers above the project. So each turn
//! that changed files ends with a card that shows the changes and asks whether to copy them into the folder. The
//! session setting "Apply changes" can turn that into "after every turn", and `/apply` always works.

mod calls;
mod commits;
mod editor;
mod patch;
mod prompt;
mod replay;
mod rpc;
mod serve;
mod session;
mod text;
mod turn;
mod wire;

pub use editor::Editor;
pub use rw_mcp::ServerConfig;
pub use serve::serve;

use async_trait::async_trait;
use rw_core::{Command, Event};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use tokio::sync::mpsc;

/// What the protocol needs from the rest of Rewind. `tests/common/host.rs` is a small one with the real engine.
#[async_trait]
pub trait Host: Send + Sync + 'static {
    /// Starts the engine of a new session, or of the one named in `ask`. None when there is no such session.
    ///
    /// An error is shown to the user as it is, so it should say what to do, such as how to set a key.
    async fn open(&self, ask: Ask) -> anyhow::Result<Option<Opened>>;

    /// Earlier sessions, newest first: those of one project, given by its real path, or all there are. Leaves out those
    /// in which nothing was said.
    async fn sessions(&self, project: Option<&Path>) -> anyhow::Result<Vec<Known>>;

    /// The models to choose from. Asked once per session, after it is open, and may take its time. The one in use is
    /// always offered.
    async fn models(&self, _project: &Path) -> anyhow::Result<Vec<Model>> {
        Ok(vec![])
    }
}

/// A session to open.
#[derive(Debug)]
pub struct Ask {
    /// An absolute path to a folder that exists, as the editor spells it. The engine should get the real path, with
    /// links followed; everything here copes with both.
    pub project: PathBuf,
    /// An earlier session to go on with.
    pub session: Option<String>,
    /// MCP servers of the editor, to be started besides those of the user's own settings. The user has set them up in
    /// the editor, so they need no other consent.
    pub servers: Vec<ServerConfig>,
    /// For the end of the system prompt.
    pub instructions: String,
    /// The files must be passed through this before the engine gets them: `ask.editor.over(files)`. It reads what is
    /// not saved yet in the editor, and notes what the tools change.
    pub editor: Editor,
}

/// A session whose engine runs.
pub struct Opened {
    /// Unique among the sessions of all projects, and good for `Ask::session` later.
    pub id: String,
    pub commands: mpsc::Sender<Command>,
    /// From the start, so `Ready` is still in it. The engine should be `interactive`, for its list of actions.
    pub events: mpsc::Receiver<Event>,
    /// The model in use, as `SetModel` takes it.
    pub model: String,
    pub effort: Option<String>,
    /// Runs once the engine has stopped: the place to end MCP servers and to let go of the lock.
    pub after: Pin<Box<dyn Future<Output = ()> + Send>>,
}

/// An earlier session.
#[derive(Clone, Debug, PartialEq)]
pub struct Known {
    pub id: String,
    pub project: PathBuf,
    pub title: String,
    /// Milliseconds since the Unix epoch.
    pub at: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Model {
    /// As `SetModel` takes it.
    pub id: String,
    /// Such as its size and price.
    pub about: String,
    /// How hard it can be told to think. Empty when it cannot.
    pub efforts: Vec<String>,
}
