//! What a user or a project adds to Rewind in files: skills, slash commands, instructions, subagents, hooks and notes,
//! mostly in the formats of Claude Code, Codex and OpenCode.
//!
//! A project can be hostile. Its skills, commands, agents and instructions are therefore only ever text for the model,
//! whose own commands run in the sandbox. Its hooks are programs, and its skills and commands can have lines for the shell
//! in them, so these run only after the user has agreed to exactly that content; see [`Hooks::pending`],
//! [`Prompt::approval`] and [`Trust`]. Nothing is run while loading, and loading never fails: what is
//! wrong with a file becomes one of [`Ext::warnings`].
//!
//! Everything is read from the real project folder, not from the layer of a step. What the model writes there counts
//! once the user has applied it.

mod agents;
mod args;
mod detect;
mod front;
mod hooks;
mod memory;
mod packs;
mod places;
mod prompts;
mod read;
mod rules;
mod run;
mod trust;

pub use agents::Agent;
pub use detect::{Check, Detected, Formatter};
pub use hooks::{Hook, Hooks, Moment, Session, When};
pub use memory::Memory;
pub use packs::Packs;
pub use places::{Origin, Places};
pub use prompts::{Kind, Prompt, allows};
pub use rules::{Rule, Rules, render};
pub use run::Verdict;
pub use trust::{Answer, Approval, Trust};

use rw_core::{Action, ToolSpec};
use serde_json::Value;
use std::path::PathBuf;

/// Names that Rewind's own commands have. A file with one of these is offered as `user:name` or `project:name`.
pub const RESERVED: &[&str] = &[
    "agents",
    "apply",
    "auto-check",
    "bisect",
    "buddy",
    "check",
    "clear",
    "compact",
    "context",
    "copy",
    "cost",
    "diff",
    "doctor",
    "effort",
    "exit",
    "export",
    "fork",
    "goal",
    "help",
    "hooks",
    "init",
    "login",
    "logout",
    "loop",
    "mcp",
    "memory",
    "model",
    "new",
    "permissions",
    "plan",
    "plugins",
    "queue",
    "quit",
    "race",
    "restore",
    "resume",
    "rewind",
    "sessions",
    "settings",
    "skills",
    "steer",
    "theme",
    "undo",
    "unapply",
    "vim",
];

/// Everything found for one project. Cheap enough to load again before each run.
#[derive(Clone, Debug)]
pub struct Ext {
    pub places: Places,
    /// Skills and commands, the user's first. No two have the same name.
    pub prompts: Vec<Prompt>,
    pub agents: Vec<Agent>,
    pub rules: Rules,
    pub hooks: Hooks,
    pub detected: Detected,
    /// Files that were left out, and why. Safe to print.
    pub warnings: Vec<String>,
}

impl Ext {
    /// Reads files, so call it where blocking is fine.
    pub fn load(places: Places) -> Ext {
        let mut warnings = vec![];
        let mut ext = Ext {
            prompts: prompts::load(&places, RESERVED, &mut warnings),
            agents: agents::load(&places, &mut warnings),
            rules: Rules::load(&places, &mut warnings),
            hooks: Hooks::load(&places, &mut warnings),
            detected: detect::detect(&places),
            places,
            warnings,
        };
        packs::add(&mut ext);
        ext.warnings.truncate(50);
        ext
    }

    /// For `Event::Actions`, next to the built-in ones.
    pub fn actions(&self) -> Vec<Action> {
        let listed = self.prompts.iter().filter(|p| p.by_user);
        listed.map(Prompt::action).collect()
    }

    /// The prompt behind an action, for `Command::Action`. Send the model what its `expand` returns.
    pub fn prompt(&self, name: &str) -> Option<&Prompt> {
        self.prompts.iter().find(|p| p.by_user && p.name == name)
    }

    pub fn agent(&self, name: &str) -> Option<&Agent> {
        self.agents.iter().find(|a| a.name == name)
    }

    /// The skills the model may use, for the system prompt. At most about `max` bytes; 8000 is a good value. Empty
    /// when there are none, and then the tool is not needed either.
    pub fn skills_note(&self, max: usize) -> String {
        prompts::note(&self.prompts, max)
    }

    /// The tool that goes with `skills_note`. It only reads, so plan mode can have it.
    pub fn skill_tool(&self) -> ToolSpec {
        prompts::tool()
    }

    /// Answers a call of that tool.
    pub fn call_skill(&self, args: &Value) -> anyhow::Result<String> {
        prompts::call(&self.prompts, args)
    }

    /// The skill that such a call is about, to run its lines for the shell first.
    pub fn wanted(&self, args: &Value) -> anyhow::Result<&Prompt> {
        prompts::wanted(&self.prompts, args)
    }

    /// The agents, one per line, for the description of the tool that starts one.
    pub fn agents_note(&self, max: usize) -> String {
        agents::note(&self.agents, max)
    }

    /// Folders of the user's own skills that hold more than instructions. Show them read-only in the sandbox, so that
    /// the model can run their scripts.
    pub fn expose(&self) -> Vec<PathBuf> {
        let own = self
            .prompts
            .iter()
            .filter(|p| p.kind == Kind::Skill && p.origin == Origin::User);
        let own = own.filter(|p| !p.files().is_empty());
        own.map(Prompt::real_dir).collect()
    }
}
