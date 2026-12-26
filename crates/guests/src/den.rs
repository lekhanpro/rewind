//! Where a guest lives: one sandbox on the layers of a run, for as long as the program runs. `Layers::host` in
//! `rw_layers` is made for it, and crates/cli/src/rooms.rs puts the two together.

use anyhow::Result;
use async_trait::async_trait;
use rw_core::{Change, LayerId};
use std::path::{Path, PathBuf};
use tokio::io::{AsyncRead, AsyncWrite};

/// What a program needs around it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stay {
    /// The program and its arguments, as they are. No shell may take them apart.
    pub command: Vec<String>,
    /// Variables for this program alone, on top of those that every command gets. They can hold keys, so they must not
    /// show up in the list of processes.
    pub env: Vec<(String, String)>,
    /// Files and folders outside the project that it may change. They are the real ones: nothing in them is part of a
    /// step.
    pub own: Vec<PathBuf>,
    /// Folders that it sees as they are and may change for itself alone: what it does there is thrown away with the
    /// sandbox.
    pub aside: Vec<PathBuf>,
    /// Files and folders it may only read. They win over the others, in which they may lie.
    pub seen: Vec<PathBuf>,
}

pub type Input = Box<dyn AsyncWrite + Send + Unpin>;
pub type Output = Box<dyn AsyncRead + Send + Unpin>;

pub struct Pipes {
    pub stdin: Input,
    pub stdout: Output,
    pub stderr: Output,
}

#[async_trait]
pub trait Den: Send + Sync {
    /// The project's folder, which has the same path inside.
    fn project(&self) -> &Path;
    /// Start a program, with network, on the files as they are at the end of `chain` (layers, root first, all
    /// committed; none for the untouched project).
    async fn open(&self, chain: &[LayerId], stay: Stay) -> Result<Box<dyn Lodging>>;
}

/// A program in its sandbox. Dropping it ends the program and all it started.
#[async_trait]
pub trait Lodging: Send + Sync {
    /// Gives them once.
    fn pipes(&mut self) -> Option<Pipes>;
    /// Keep the project from changing, which would end the program, until the guard is dropped.
    async fn hold(&self) -> Box<dyn std::any::Any + Send>;
    /// Put all that changed since the last time into the new layer `layer`, committed, on top of the ones before. The
    /// program goes on meanwhile. None, and no layer, when nothing did.
    async fn keep(&self, layer: LayerId) -> Result<Option<Kept>>;
    /// Folders of the project, relative to it, that could not be read when `keep` last looked, whether or not anything was
    /// kept. An empty path is the project itself.
    fn unread(&self) -> Vec<PathBuf> {
        vec![]
    }
    /// Why it ended by itself, or empty. What it had changed can still be kept then.
    fn why(&self) -> String;
    /// End it. Comes back when it and all it started are gone. After that nothing can be kept any more.
    async fn stop(&self);
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Kept {
    pub changes: Vec<Change>,
    /// What could not be read and is therefore missing from the layer.
    pub missed: Vec<PathBuf>,
}
