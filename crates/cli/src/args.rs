use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(
    version,
    about = "A coding agent you can rewind. Your files stay untouched until you apply a result.",
    after_help = "Try it without a key: rewind demo"
)]
pub struct Cli {
    /// Send this first, in quotes. Without it the interface just opens.
    pub prompt: Option<String>,
    /// Start a new session instead of resuming the latest one.
    #[arg(long, conflicts_with = "session")]
    pub new: bool,
    /// Resume this session. `rewind sessions` lists them.
    #[arg(long, value_name = "ID")]
    pub session: Option<String>,
    #[command(flatten)]
    pub common: Common,
    #[command(subcommand)]
    pub command: Option<Cmd>,
}

#[derive(Args, Debug, Default, Clone)]
pub struct Common {
    /// The model, such as anthropic/claude-opus-5-6 or ollama/<model>.
    #[arg(long, global = true, value_name = "PROVIDER/NAME")]
    pub model: Option<String>,
    /// How hard the model thinks, in the words of its provider, such as low or high.
    #[arg(long, global = true, value_name = "LEVEL")]
    pub effort: Option<String>,
    /// Let commands use the network without asking.
    #[arg(long, global = true)]
    pub allow_network: bool,
    /// Turn animations off.
    #[arg(long, global = true)]
    pub reduced_motion: bool,
    /// Colours for a light terminal.
    #[arg(long, global = true)]
    pub light: bool,
    /// Work on this folder instead of the current one.
    #[arg(long, global = true, value_name = "FOLDER")]
    pub project: Option<PathBuf>,
    /// The most model replies in one run.
    #[arg(long, global = true, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    pub max_turns: Option<u32>,
}

#[derive(Subcommand, Debug)]
pub enum Cmd {
    /// Try it on a small sample project with a scripted model. Needs no key.
    Demo,
    /// Run one prompt without the interface, for scripts and CI.
    #[command(after_help = "Exit codes:
  0    finished (and passed the check, if there was one)
  1    the run failed
  2    wrong usage or setup
  3    no attempt passed the check
  4    finished, but the result could not be applied
  130  interrupted")]
    Run(RunArgs),
    /// List the sessions of this project.
    Sessions,
    /// Write a session as readable markdown.
    Export(ExportArgs),
    /// Show the MCP servers in your config, and agree to new ones.
    Mcp {
        #[command(subcommand)]
        what: Option<McpCmd>,
    },
    /// Put back the files of an apply that was cut off halfway, by a crash for example.
    Restore {
        /// Do not ask first.
        #[arg(long)]
        yes: bool,
    },
    /// Check that everything Rewind needs is there, and say how to fix what is not.
    Doctor,
    /// Write a commented config file to start from.
    InitConfig,
}

#[derive(Subcommand, Debug)]
pub enum McpCmd {
    /// Agree to a server without being asked.
    Allow { name: String },
    /// Do not run a server.
    Deny { name: String },
}

#[derive(Args, Debug, Clone)]
pub struct ExportArgs {
    /// The session to write. The latest one by default.
    #[arg(long, value_name = "ID")]
    pub session: Option<String>,
    /// Everything on the way to this step. The newest one by default.
    #[arg(long, value_name = "N")]
    pub step: Option<u32>,
    /// Where to write it, or - for standard output. rewind-<session>.md in the current folder by default.
    #[arg(long, short, value_name = "FILE")]
    pub output: Option<PathBuf>,
}

#[derive(Args, Debug, Clone)]
pub struct RunArgs {
    /// What to do. Use - to read it from standard input.
    pub prompt: String,
    /// Print every event as one line of JSON.
    #[arg(long)]
    pub json: bool,
    /// Try N times at once.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=16))]
    pub race: Option<u32>,
    /// A command that decides whether an attempt passed, by exit code 0.
    #[arg(long, value_name = "CMD")]
    pub check: Option<String>,
    /// Allow this tool of an MCP server without asking, such as mcp__docs__search or mcp__docs__*. Can be repeated.
    #[arg(long, value_name = "TOOL")]
    pub allow_tool: Vec<String>,
    /// Copy the result into the real folder if the run succeeded.
    #[arg(long)]
    pub apply: bool,
}

/// A mistyped command would otherwise be sent to the model as a prompt.
pub fn meant_command(prompt: &str) -> Option<&'static str> {
    [
        "demo",
        "sessions",
        "doctor",
        "export",
        "restore",
        "init-config",
    ]
    .into_iter()
    .find(|c| strsim::levenshtein(&prompt.trim().to_lowercase(), c) <= c.len() / 4)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from([&["rewind"], args].concat())
    }

    #[test]
    fn shapes() {
        Cli::command().debug_assert();
        let c = parse(&["fix the tests", "--new", "--model", "a/b"]).unwrap();
        assert_eq!(c.prompt.as_deref(), Some("fix the tests"));
        assert!(c.new && c.command.is_none());
        assert_eq!(c.common.model.as_deref(), Some("a/b"));

        let c = parse(&[
            "--project",
            "/x",
            "run",
            "do it",
            "--race",
            "3",
            "--max-turns",
            "5",
        ])
        .unwrap();
        assert_eq!(c.common.project, Some("/x".into()));
        assert_eq!(c.common.max_turns, Some(5));
        let Some(Cmd::Run(r)) = c.command else {
            panic!()
        };
        assert_eq!((r.race, r.json, r.apply), (Some(3), false, false));
    }

    #[test]
    fn rejects() {
        for bad in [
            &["run"][..],
            &["run", "x", "--race", "0"],
            &["run", "x", "--race", "17"],
            &["--max-turns", "0"],
            &["--new", "--session", "x"],
            &["--nope"],
        ] {
            assert_eq!(parse(bad).unwrap_err().exit_code(), 2, "{bad:?}");
        }
    }

    #[test]
    fn typos() {
        assert_eq!(meant_command("sesions"), Some("sessions"));
        assert_eq!(meant_command("Doctor"), Some("doctor"));
        assert_eq!(meant_command("docs"), None);
        assert_eq!(meant_command("fix the sessions"), None);
    }
}
