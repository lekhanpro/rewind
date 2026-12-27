use clap::{Args, CommandFactory, Parser, Subcommand};
use std::{ffi::OsString, path::PathBuf};

#[derive(Parser, Debug)]
#[command(
    version,
    about = "A coding agent you can rewind. Your files stay untouched until you apply a result.",
    after_help = "New here? `rewind setup` gets everything ready, and `rewind demo` shows it without a key."
)]
pub struct Cli {
    /// Send this first, in quotes. Without it the interface just opens.
    pub prompt: Option<String>,
    /// Go on with the latest session of this project.
    #[arg(long = "continue", short = 'c', conflicts_with_all = ["session", "new"])]
    pub resume: bool,
    /// Start a new session, which is what happens anyway.
    #[arg(long, conflicts_with = "session", hide = true)]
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
    /// How much it does by itself. Shift+tab changes it later.
    #[arg(long, global = true, value_name = "MODE")]
    pub mode: Option<crate::config::Mode>,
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
    #[arg(long, global = true, value_name = "N", value_parser = at_least_one)]
    pub max_turns: Option<u32>,
    /// Nobody is there to look on.
    #[arg(skip)]
    pub headless: bool,
    /// For `rewind demo`: the scripted model, whatever the config says.
    #[arg(skip)]
    pub demo: bool,
}

#[derive(Subcommand, Debug)]
pub enum Cmd {
    /// Try it on a small sample project with a scripted model. Needs no key.
    Demo,
    /// Run one prompt without the interface, for scripts and CI.
    #[command(after_help = "Exit codes:
  0    finished (and passed the check, if there was one)
  1    the run failed, reached --max-cost, or gave no answer that fits --schema
  2    wrong usage or setup
  3    no attempt passed the check
  4    finished, but the result could not be applied
  130  interrupted")]
    Run(RunArgs),
    /// List the sessions of this project, rename one, or delete some.
    Sessions(SessionsArgs),
    /// Write a session as readable markdown.
    Export(ExportArgs),
    /// Show the MCP servers in your config, and agree to new ones.
    Mcp {
        #[command(subcommand)]
        what: Option<McpCmd>,
    },
    /// Show the other agents installed here, such as Claude Code, that can work in Rewind.
    Guests {
        #[command(subcommand)]
        what: Option<GuestsCmd>,
    },
    /// Run a script that directs many agents, or list those there are.
    #[command(after_help = "Exit codes as for `rewind run`. Without --yes you see the plan first.")]
    Workflow(WorkflowArgs),
    /// Skills, commands, agents, hooks and servers that others made: add them, and switch them on and off.
    #[command(alias = "plugins")]
    Plugin {
        #[command(subcommand)]
        what: Option<PluginCmd>,
    },
    /// Work inside an editor. The editor starts this and talks to it; docs/editors.md says how to set yours up.
    Acp,
    /// Put back the files of an apply that was cut off halfway, by a crash for example.
    Restore {
        /// Do not ask first.
        #[arg(long)]
        yes: bool,
    },
    /// Get ready for the first session: the sandbox, a key and a model.
    Setup,
    /// Show which accounts, keys and local models there are, or connect one.
    #[command(after_help = "For example:
  rewind connect                      what is connected, and what could be
  rewind connect openrouter           sign in with the browser; has free models
  rewind connect chatgpt              sign in, and use your ChatGPT plan
  rewind connect mistral              add a key
  rewind connect openrouter --forget  take it out again")]
    Connect(ConnectArgs),
    /// Show which keys there are, keep one, or forget one.
    Keys {
        #[command(subcommand)]
        what: Option<KeysCmd>,
    },
    /// Check that everything Rewind needs is there, and say how to fix what is not.
    Doctor,
    /// Write a commented config file to start from.
    InitConfig,
    /// Install the newest version, if the install script put this one here.
    Update {
        /// Only say whether there is one.
        #[arg(long)]
        check: bool,
    },
    /// Print what makes the tab key complete commands in your shell.
    #[command(after_help = "For example:
  bash  rewind completions bash > ~/.local/share/bash-completion/completions/rewind
  fish  rewind completions fish > ~/.config/fish/completions/rewind.fish
  zsh   rewind completions zsh > a folder in your $fpath, as _rewind")]
    Completions { shell: clap_complete::Shell },
    /// Show the manual.
    Man,
}

#[derive(Args, Debug, Clone, Default)]
pub struct SessionsArgs {
    /// `claude` or `codex`: list what Claude Code or Codex talked about in this project. Or the folder that this project was
    /// in before and that is gone, to take its sessions over.
    #[arg(long, value_name = "AGENT|OLD_FOLDER", conflicts_with_all = ["rename", "delete", "clean"])]
    pub from: Option<PathBuf>,
    /// Start a new session from this conversation of the other agent. The beginning of its number is enough.
    #[arg(long, value_name = "ID", requires = "from")]
    pub import: Option<String>,
    /// Call a session something else. An empty name brings the first one back.
    #[arg(long, num_args = 2, value_names = ["ID", "NAME"], conflicts_with_all = ["delete", "clean"])]
    pub rename: Option<Vec<String>>,
    /// Delete a session with everything in it. Your folder stays as it is.
    #[arg(long, value_name = "ID", conflicts_with = "clean")]
    pub delete: Option<String>,
    /// Show the sessions that nobody used for some days, 30 if you do not say, and delete them after a yes.
    #[arg(long, value_name = "DAYS", num_args = 0..=1, default_missing_value = "30")]
    pub clean: Option<u32>,
}

#[derive(Args, Debug, Clone)]
pub struct ConnectArgs {
    /// The provider, such as chatgpt, openrouter or mistral.
    pub provider: Option<String>,
    /// Add a key, where signing in is possible as well. It is asked for, or read from standard input.
    #[arg(long, conflicts_with_all = ["link", "forget", "test"])]
    pub key: bool,
    /// Only show the link to sign in at, for a browser on another machine.
    #[arg(long, conflicts_with_all = ["forget", "test"])]
    pub link: bool,
    /// Sign out, or forget the key.
    #[arg(long, conflicts_with = "test")]
    pub forget: bool,
    /// Send one tiny request, to see that it answers.
    #[arg(long)]
    pub test: bool,
}

#[derive(Subcommand, Debug)]
pub enum KeysCmd {
    /// Keep a key. It is asked for without showing it, or read from standard input.
    Add { provider: String },
    /// Forget a key that was kept here.
    Remove { provider: String },
}

#[derive(Subcommand, Debug)]
pub enum McpCmd {
    /// Agree to a server without being asked.
    Allow { name: String },
    /// Do not run a server.
    Deny { name: String },
    /// Add a server by its address or its command: rewind mcp add docs https://example.com/mcp
    Add {
        /// Its tools get this name.
        name: String,
        /// The address, or the command with its arguments.
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        server: Vec<String>,
        /// Do not ask first. Goes before the name.
        #[arg(long)]
        yes: bool,
    },
    /// Take a server out of your config, and sign out of it.
    Remove { name: String },
    /// Search the official registry of MCP servers.
    Search { words: Vec<String> },
    /// Add a server from the registry, by its full name.
    Get {
        name: String,
        /// Do not ask before it is added.
        #[arg(long)]
        yes: bool,
    },
    /// Show the servers in the settings of other agents here, or take some over by name. Secrets stay where they are.
    Import {
        names: Vec<String>,
        /// Do not ask before each one.
        #[arg(long)]
        yes: bool,
    },
    /// Sign in to a server with your browser.
    Login {
        name: String,
        /// The id of an app you registered yourself, for a service that lets no program register.
        #[arg(long, value_name = "ID")]
        client_id: Option<String>,
        /// Ask for the secret that belongs to that id. It is not shown.
        #[arg(long, requires = "client_id")]
        client_secret: bool,
        /// The port of the address you registered for it, http://127.0.0.1:<port>/callback.
        #[arg(long, requires = "client_id")]
        port: Option<u16>,
    },
    /// Sign out of a server.
    Logout { name: String },
    /// Keep a value that a server needs, such as GITHUB_TOKEN. It is asked for without showing it.
    Key { name: String },
}

#[derive(Subcommand, Debug)]
pub enum PluginCmd {
    /// Show what is installed.
    List,
    /// Add a plugin or a marketplace: a folder, owner/repo, a git address, or plugin@marketplace.
    Add(PluginAdd),
    /// Show everything a plugin brings and would run, without adding it.
    Show {
        /// An installed one, or anything that `add` takes.
        plugin: String,
    },
    /// Look for newer versions, and show what is different before one is taken.
    Update {
        /// All of them by default.
        plugin: Option<String>,
        #[command(flatten)]
        answers: PluginYes,
    },
    /// Remove a plugin with everything it has stored.
    Remove { plugin: String },
    /// Switch a plugin on.
    On {
        plugin: String,
        /// Do not ask first.
        #[arg(long)]
        yes: bool,
    },
    /// Switch a plugin off. What you agreed to stays as it is.
    Off { plugin: String },
    /// Find plugins in your marketplaces.
    Search { words: Vec<String> },
    /// Show the marketplaces you have, add one or remove one.
    Market {
        #[command(subcommand)]
        what: Option<MarketCmd>,
    },
}

#[derive(Args, Debug, Clone)]
pub struct PluginAdd {
    /// ./folder, owner/repo, owner/repo@v1, https://..., or plugin@marketplace.
    pub source: String,
    #[command(flatten)]
    pub answers: PluginYes,
}

#[derive(Args, Debug, Clone)]
pub struct PluginYes {
    /// Do not ask. Hooks and servers still stay off without --hooks and --server.
    #[arg(long)]
    pub yes: bool,
    /// Its hooks may run.
    #[arg(long)]
    pub hooks: bool,
    /// This MCP server of it may run. Can be repeated.
    #[arg(long, value_name = "NAME")]
    pub server: Vec<String>,
    /// A setting it asks for. Can be repeated.
    #[arg(long, value_name = "NAME=VALUE")]
    pub set: Vec<String>,
    /// Leave it switched off for now.
    #[arg(long)]
    pub off: bool,
}

#[derive(Subcommand, Debug)]
pub enum MarketCmd {
    /// Add one, from a folder or a git address. Its plugins are only listed.
    Add { source: String },
    /// Get the newest list of one, or of all.
    Update { name: Option<String> },
    /// Forget one. Plugins from it stay.
    Remove { name: String },
}

#[derive(Subcommand, Debug)]
pub enum GuestsCmd {
    /// Read what a guest will see, and agree that it starts.
    Allow {
        name: String,
        /// Agree without being asked.
        #[arg(long)]
        yes: bool,
    },
    /// Be asked again before a guest starts.
    Forget { name: String },
    /// Start the guest's own sign-in in this terminal.
    SignIn { name: String },
}

#[derive(Args, Debug, Clone)]
pub struct WorkflowArgs {
    /// Its name. Without one, the workflows there are.
    pub name: Option<String>,
    /// What it works on, as text or JSON.
    pub input: Option<String>,
    /// Go on with one that was stopped or failed. Agents that are done are not asked again.
    #[arg(long, value_name = "ID")]
    pub resume: Option<String>,
    /// Start it on top of this session.
    #[arg(long = "in", value_name = "SESSION")]
    pub session: Option<String>,
    /// Output tokens for all its agents together.
    #[arg(long, value_name = "N")]
    pub budget: Option<u64>,
    /// Start without asking.
    #[arg(long)]
    pub yes: bool,
    /// Print every event as one line of JSON.
    #[arg(long)]
    pub json: bool,
    /// Copy the result into the real folder if it succeeded.
    #[arg(long)]
    pub apply: bool,
}

#[derive(Args, Debug, Clone)]
pub struct ExportArgs {
    /// The session to write. The latest one by default.
    #[arg(long, value_name = "ID")]
    pub session: Option<String>,
    /// Everything on the way to this step. The newest one by default.
    #[arg(long, value_name = "N", value_parser = step)]
    pub step: Option<u32>,
    /// Where to write it, or - for standard output. rewind-<session>.md in the current folder by default.
    #[arg(long, short, value_name = "FILE")]
    pub output: Option<PathBuf>,
}

#[derive(Args, Debug, Clone)]
pub struct RunArgs {
    /// What to do. Use - to read it from standard input.
    #[arg(required_unless_present = "goal")]
    pub prompt: Option<String>,
    /// Instead of a prompt: work, round after round, until this is reached, or with "check: CMD" until that command
    /// succeeds. 10 rounds at most, or as many as a number in front says.
    #[arg(long, value_name = "TEXT", conflicts_with_all = ["prompt", "race", "check"])]
    pub goal: Option<String>,
    /// Go on with the latest session of this project.
    #[arg(long = "continue", short = 'c', conflicts_with = "session")]
    pub resume: bool,
    /// Go on with this session.
    #[arg(long, value_name = "ID")]
    pub session: Option<String>,
    /// Print every event as one line of JSON.
    #[arg(long)]
    pub json: bool,
    /// Try N times at once.
    #[arg(long, value_name = "N", value_parser = lanes)]
    pub race: Option<u32>,
    /// A command that decides whether an attempt passed, by exit code 0.
    #[arg(long, value_name = "CMD")]
    pub check: Option<String>,
    /// Allow this tool of an MCP server without asking, such as mcp__docs__search or mcp__docs__*. Can be repeated.
    #[arg(long, value_name = "TOOL")]
    pub allow_tool: Vec<String>,
    /// Stop once the replies have cost this many dollars. The one that reaches it is still used.
    #[arg(long, value_name = "USD", value_parser = usd)]
    pub max_cost: Option<f64>,
    /// The answer has to be JSON that fits the JSON Schema in this file. Only that is printed on standard output.
    #[arg(long, value_name = "FILE", conflicts_with_all = ["json", "race", "goal"])]
    pub schema: Option<PathBuf>,
    /// Copy the result into the real folder if the run succeeded.
    #[arg(long)]
    pub apply: bool,
}

/// A mistyped command would otherwise be sent to the model as a prompt.
pub fn meant_command(prompt: &str) -> Option<String> {
    let typed = prompt.trim().to_lowercase();
    let names = Cli::command()
        .get_subcommands()
        .map(|c| c.get_name().to_string())
        .collect::<Vec<_>>();
    // Swapped letters count as one mistake.
    let near = |c: &String| strsim::osa_distance(&typed, c) <= c.len() / 4;
    names.into_iter().find(near)
}

/// The command line, or what is wrong with it. Exits for --help and --version.
pub fn parse(given: Vec<OsString>) -> Result<Cli, String> {
    let e = match Cli::try_parse_from(&given) {
        Ok(cli) => return Ok(cli),
        Err(e) => e,
    };
    match unquoted(&given).or_else(|| stray(&given, &e)) {
        Some(what) if e.use_stderr() => Err(what),
        _ => match unknown(&e) {
            Some(what) => Err(what),
            None => e.exit(),
        },
    }
}

/// An option that is not there. Clap suggests others that only share some letters with it.
fn unknown(e: &clap::Error) -> Option<String> {
    use clap::error::{ContextKind, ContextValue, ErrorKind};
    let text = |kind| match e.get(kind) {
        Some(ContextValue::String(s)) => Some(s.as_str()),
        _ => None,
    };
    if e.kind() != ErrorKind::UnknownArgument {
        return None;
    }
    let given = text(ContextKind::InvalidArg)?;
    let near = text(ContextKind::SuggestedArg)?;
    let name = |s: &str| s.split([' ', '=']).next().unwrap_or(s).to_string();
    let far = strsim::osa_distance(&name(given), &name(near)) > name(near).len() / 4;
    far.then(|| format!("there is no option {given} here. `--help` lists those there are"))
}

/// The same mistake with options in between, where it is less certain which words belong together.
fn stray(given: &[OsString], e: &clap::Error) -> Option<String> {
    use clap::error::{ContextKind, ContextValue, ErrorKind};
    let used = |name: &str| given.iter().skip(1).any(|w| w == name);
    let command = Cli::command();
    // `keys` and `mcp` have commands of their own, which can be mistyped as well.
    let nested = command
        .get_subcommands()
        .any(|c| c.has_subcommands() && used(c.get_name()));
    let start = match (e.kind(), e.get(ContextKind::InvalidArg)) {
        (ErrorKind::InvalidSubcommand, _) if !nested => "rewind",
        (ErrorKind::UnknownArgument, Some(ContextValue::String(word)))
            if used("run") && !word.starts_with('-') =>
        {
            "rewind run"
        }
        _ => return None,
    };
    Some(format!(
        "a prompt of several words needs quotes, such as: {start} \"fix the tests\""
    ))
}

/// Several words without quotes, which clap takes for commands and explains as such.
fn unquoted(given: &[OsString]) -> Option<String> {
    let words: Vec<_> = given
        .iter()
        .skip(1)
        .map(|w| w.to_str())
        .collect::<Option<_>>()?;
    let first = words.first()?;
    let command = Cli::command();
    let known = command.get_subcommands().any(|c| c.get_name() == *first);
    let (start, words) = if *first == "run" {
        ("rewind run", &words[1..])
    } else {
        ("rewind", &words[..])
    };
    if known && *first != "run" || words.len() < 2 || words.iter().any(|w| w.starts_with('-')) {
        return None;
    }
    if !known && let Some(meant) = meant_command(first) {
        return Some(format!(
            "there is no command \"{first}\". Did you mean `rewind {meant}`?"
        ));
    }
    Some(format!(
        "a prompt of several words needs quotes: {start} \"{}\"",
        words.join(" ")
    ))
}

fn at_least_one(text: &str) -> Result<u32, String> {
    text.parse()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| "it has to be a whole number, 1 or more".into())
}

fn lanes(text: &str) -> Result<u32, String> {
    let fits = |n: &u32| (1..=16).contains(n);
    text.parse()
        .ok()
        .filter(fits)
        .ok_or_else(|| "it has to be a whole number from 1 to 16".into())
}

fn usd(text: &str) -> Result<f64, String> {
    text.trim_start_matches('$')
        .parse()
        .ok()
        .filter(|d: &f64| d.is_finite() && *d > 0.0)
        .ok_or_else(|| "it has to be an amount in dollars, such as 0.50".into())
}

fn step(text: &str) -> Result<u32, String> {
    text.parse()
        .map_err(|_| "it has to be the number of a step".into())
}

#[cfg(test)]
mod tests {
    use super::*;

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
            &["run", "x", "--max-cost", "0"],
            &["run", "x", "--max-cost", "much"],
            &["run", "x", "--schema", "f", "--json"],
            &["run", "x", "--schema", "f", "--race", "2"],
            &["--max-turns", "0"],
            &["--new", "--session", "x"],
            &["-c", "--session", "x"],
            &["--nope"],
        ] {
            assert_eq!(parse(bad).unwrap_err().exit_code(), 2, "{bad:?}");
        }
    }

    #[test]
    fn typos() {
        for (typed, meant) in [
            ("sesions", Some("sessions")),
            ("Doctor", Some("doctor")),
            ("setpu", Some("setup")),
            ("key", Some("keys")),
            ("docs", None),
            ("fix the sessions", None),
            ("rum", None),
        ] {
            assert_eq!(meant_command(typed).as_deref(), meant, "{typed}");
        }
    }

    #[test]
    fn prompts_without_quotes() {
        let said = |line: &str| unquoted(&line.split(' ').map(OsString::from).collect::<Vec<_>>());
        assert!(
            said("rewind fix the tests")
                .unwrap()
                .ends_with("quotes: rewind \"fix the tests\"")
        );
        assert!(
            said("rewind run fix the tests")
                .unwrap()
                .ends_with("quotes: rewind run \"fix the tests\"")
        );
        assert!(
            said("rewind sesions now")
                .unwrap()
                .contains("`rewind sessions`")
        );
        for other in [
            "rewind",
            "rewind fix",
            "rewind run",
            "rewind run x",
            "rewind sessions now",
            "rewind fix --nope x",
        ] {
            assert_eq!(said(other), None, "{other}");
        }
        for (line, quotes) in [
            ("rewind --model demo fix it", true),
            ("rewind run --json fix it", true),
            ("rewind sessions now", false),
            ("rewind keys ad", false),
            ("rewind run x --nope", false),
            ("rewind sessions --all", false),
        ] {
            let given: Vec<_> = line.split(' ').map(OsString::from).collect();
            let e = Cli::try_parse_from(&given).unwrap_err();
            assert_eq!(stray(&given, &e).is_some(), quotes, "{line}: {e}");
        }
        // Only a suggestion that is close to what was typed.
        for (line, own) in [
            ("rewind sessions --all", true),
            ("rewind run x --aply", false),
        ] {
            let given: Vec<_> = line.split(' ').map(OsString::from).collect();
            let e = Cli::try_parse_from(&given).unwrap_err();
            assert_eq!(unknown(&e).is_some(), own, "{line}: {e}");
        }
    }
}
