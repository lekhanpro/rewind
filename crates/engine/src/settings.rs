//! What a user can set about making room and about tools. Both can be read straight from tables of a config file.

use anyhow::ensure;
use serde::Deserialize;

/// Replacing the older part of a long conversation with a summary.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Compaction {
    /// When off, nothing is ever shortened or replaced by itself. A run that no longer fits stops and says so.
    pub auto: bool,
    /// How full the context gets before room is made, in percent of its limit.
    pub at_percent: u8,
    /// How much of the context the newest steps may take that stay word for word, in percent.
    pub keep_percent: u8,
    /// Writes the summaries. Without it, the model that does the work.
    pub model: Option<String>,
    /// What summaries must never leave out, in the user's words.
    pub keep: String,
}

impl Default for Compaction {
    fn default() -> Self {
        Self {
            auto: true,
            at_percent: 100,
            keep_percent: 25,
            model: None,
            keep: String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Limits {
    /// Agents that work at the same time; more of them wait for their turn. With 0 the model cannot start any.
    pub helpers: u32,
    /// How long a command may take when the model does not say.
    pub command_secs: u64,
    /// The most it can ask for.
    pub max_command_secs: u64,
    /// The most a command returns to the model. Files are shown in parts of about the same size.
    pub output_bytes: usize,
    /// How much of the context the descriptions of all MCP tools together may take, in percent. When they are larger, the
    /// model gets their names and adds those it needs.
    pub mcp_percent: u8,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            helpers: 4,
            command_secs: 120,
            max_command_secs: 600,
            output_bytes: 30_000,
            mcp_percent: 5,
        }
    }
}

impl Compaction {
    pub fn check(&self) -> anyhow::Result<()> {
        ensure!(
            (20..=100).contains(&self.at_percent),
            "compaction.at_percent must be from 20 to 100"
        );
        ensure!(
            (5..=60).contains(&self.keep_percent),
            "compaction.keep_percent must be from 5 to 60"
        );
        Ok(())
    }
}

impl Limits {
    pub fn check(&self) -> anyhow::Result<()> {
        ensure!(self.helpers <= 32, "helpers must be 32 at most");
        ensure!(
            self.command_secs >= 1 && self.max_command_secs >= self.command_secs,
            "command_secs must be at least 1 and not more than max_command_secs"
        );
        ensure!(
            (2_000..=1_000_000).contains(&self.output_bytes),
            "output_bytes must be from 2000 to 1000000"
        );
        ensure!(self.mcp_percent <= 100, "mcp_percent must be 100 at most");
        Ok(())
    }

    /// The most a file shown in one go takes.
    pub fn read_bytes(&self) -> usize {
        self.output_bytes / 3 * 4
    }

    /// The most any result takes, whatever tool it is from.
    pub fn result_bytes(&self) -> usize {
        self.output_bytes / 5 * 8
    }
}
