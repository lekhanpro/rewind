//! What the program around the engine can plug in: tools such as those of MCP servers, other models, a look at changed
//! files, and repairs.

use async_trait::async_trait;
use rw_core::{CancellationToken, CodeAsk, Diagnostic, LayerId, Provider, ToolSpec};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// These tools work outside the steps: what they change is neither recorded nor undone. Built-in tools win when
/// two have the same name, and plan mode leaves all of these out.
#[async_trait]
pub trait ExtraTools: Send + Sync {
    /// Asked once per run, so that the provider's cache stays valid.
    fn specs(&self) -> Vec<ToolSpec>;

    /// Added to the system prompt. Empty for none.
    fn about(&self) -> String {
        String::new()
    }

    /// What the user must agree to before this call. None when the tool is trusted.
    fn approval(&self, tool: &str) -> Option<Approval> {
        Some(Approval {
            key: tool.into(),
            question: format!(
                "Allow the tool `{tool}` for this session? It runs outside the sandbox and cannot be undone."
            ),
        })
    }

    /// How the servers are doing, for the user. `args` is what was typed after `/mcp`.
    fn report(&self, _args: &str) -> String {
        "No MCP servers are set up.".into()
    }

    /// `args` is always an object. Ok holds what the tool answered, with false when it says it failed; Err means
    /// there is no answer. The model reads both.
    async fn call(
        &self,
        tool: &str,
        args: &Value,
        cancel: CancellationToken,
    ) -> anyhow::Result<(String, bool)>;
}

/// A yes counts for everything with the same `key` until the engine stops. Use the name of the server to ask once
/// for all of its tools.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Approval {
    pub key: String,
    pub question: String,
}

#[async_trait]
pub trait Models: Send + Sync {
    /// Makes a model for new runs. Without a name it is the one the program started with. Nothing is contacted.
    fn connect(
        &self,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> anyhow::Result<Arc<dyn Provider>>;

    /// The limit for the conversation with this model, in tokens. None for the one in the options.
    fn context_tokens(&self, _model: Option<&str>) -> Option<usize> {
        None
    }

    /// Who works for helpers that name no model of their own. None for the model of the session. Asked for each of them, so
    /// that it can change while work goes on.
    fn helper(&self) -> Option<String> {
        None
    }

    /// What this model can look at.
    fn sees(&self, _model: Option<&str>) -> Sees {
        Sees::default()
    }

    /// Asks the server about the model, if that is needed to answer `context_tokens` and `sees`. Returns what the user
    /// should know before starting, such as that a local server gives it too little context.
    async fn inspect(&self, _model: Option<&str>) -> Vec<String> {
        vec![]
    }
}

/// Which files a model takes as they are. None when nobody knows; then pictures are tried, and PDFs are given as text when
/// they have any.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sees {
    pub pictures: Option<bool>,
    pub pdfs: Option<bool>,
}

/// Looks for problems in changed files, as language servers and compilers do.
#[async_trait]
pub trait Diagnose: Send + Sync {
    /// Get ready for changes to `paths`, which the model has just read, and return at once.
    fn prepare(&self, layer: LayerId, paths: &[PathBuf]);

    /// What is new since the changes to `paths`, in the files as seen from `layer`. Takes no longer than `budget`; what
    /// is found later comes with the next call.
    async fn after(&self, layer: LayerId, paths: &[PathBuf], budget: Duration) -> Findings;

    /// Which tools there are and how they are doing, for the user.
    fn status(&self) -> String;

    async fn shutdown(&self);
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Findings {
    /// Only what the changes brought, errors first.
    pub items: Vec<Diagnostic>,
    /// False when something is still working or could not check.
    pub complete: bool,
    /// Who has looked at the files as they are now. Empty when nobody has.
    pub checked: Vec<String>,
    /// The items for the model.
    pub text: String,
    /// What was not checked and why, for the user. Empty when there is nothing to say.
    pub note: String,
}

/// Knows where things are in the code.
#[async_trait]
pub trait Code: Send + Sync {
    /// The languages of the project that can be asked about. Empty when there is only a map, and None when there is no
    /// code. Asked once per run.
    async fn languages(&self, layer: LayerId) -> Option<Vec<String>>;

    /// Answers on the files as seen from `layer`. The model reads the error as well.
    async fn ask(&self, layer: LayerId, ask: CodeAsk) -> anyhow::Result<String>;
}

/// For applies that a crash cut off.
#[async_trait]
pub trait Repair: Send + Sync {
    /// Their ids, and how many files each may have changed.
    async fn interrupted(&self) -> anyhow::Result<Vec<(String, u32)>>;
    async fn restore(&self, id: &str) -> anyhow::Result<()>;
}

macro_rules! debug_by_name {
    ($($name:ident)*) => {$(
        impl std::fmt::Debug for dyn $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(stringify!($name))
            }
        }
    )*};
}
debug_by_name!(ExtraTools Models Diagnose Code Repair);
