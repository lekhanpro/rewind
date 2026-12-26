//! Accounts that a person signed in to, instead of a key. Their tokens end within the hour, so one is asked for before
//! each request, and a session can go on for days.

use async_trait::async_trait;

/// Hands out the tokens of one account. `Server::with_login` uses it.
#[async_trait]
pub trait Login: Send + Sync {
    /// A token for the next request. `refused` is one that the server has just not accepted, so it needs another.
    async fn token(&self, refused: Option<&str>) -> Result<String, NoToken>;
    /// What an error of this server means, in plain words. None shows it as it came.
    fn explain(&self, error: &str) -> Option<String>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoToken {
    /// For the user, with what to do.
    pub message: String,
    /// Asking again in a moment may help.
    pub retry: bool,
}

/// A plan takes tools only in a named group: developers.openai.com/siwc/token-sharing-open-source/preview-limitations
pub(crate) const GROUP: &str = "rewind";
/// So that private data from a plan never goes to the same company's paid address, which could not read it.
pub(crate) const SOURCE: &str = " (plan)";
