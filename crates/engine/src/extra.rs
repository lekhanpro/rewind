//! Tools from outside this crate, such as those of MCP servers.

use async_trait::async_trait;
use rw_core::{CancellationToken, ToolSpec};
use serde_json::Value;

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

impl std::fmt::Debug for dyn ExtraTools {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ExtraTools")
    }
}
