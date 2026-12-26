//! MCP servers from everywhere: the official registry, an address or command, the settings of other agents. Signing in
//! to them, and seeing whether they work. Running them is the job of `rw-mcp`.

mod access;
mod health;
mod http;
mod import;
mod oauth;
mod registry;
mod settings;

pub(crate) use access::grant;
pub use access::{Access, without};
pub use health::{Health, check};
pub use import::{Import, find};
pub use oauth::{Client, Login, SignIns, Signed};
pub use registry::{Ask, Choice, Hit, REGISTRY, Registry, Results};
pub(crate) use settings::in_the_open;
pub use settings::{add, from_text, from_words, remove, shown, split, suggest_name};
