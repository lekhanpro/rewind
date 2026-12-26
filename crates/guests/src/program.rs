//! Which programs can be guests, and what each may and needs. Facts come from the makers' own pages, read on
//! 2026-12-25; `source` names the page.

use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// How a program talks when it has no terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Speaks {
    /// The Agent Client Protocol, version 1.
    Acp,
    /// `claude -p` with JSON lines in both directions.
    Claude,
    /// `codex app-server`.
    Codex,
}

/// A file or folder of the program's own, where it keeps its settings and that the user is signed in. Only what is named
/// here is there for the guest. Everything else around it is an empty place in memory: what the guest puts there is gone
/// when it ends, and never reaches the user's real folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    /// `~` is the home folder, and `PROJECT` a folder of its own for each project.
    pub usual: String,
    /// The variable that moves it, and what follows its value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_by: Option<(String, String)>,
    /// What in it the guest can read but not change, because it can make the program run commands or follow
    /// instructions the next time, when it is not in our sandbox. A dot stands for all of it.
    #[serde(default)]
    pub locked: Vec<String>,
    /// For a folder of which its maker does not say what lies where, so that nobody can tell what in it could run
    /// something the next time. The guest can do there what it likes, but on top of the real one, and that is thrown
    /// away with the sandbox.
    #[serde(default)]
    pub thrown_away: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Program {
    /// Short and stable, for settings and marks.
    pub id: String,
    /// As its maker writes it, in plain text.
    pub name: String,
    /// The first one found is used.
    pub commands: Vec<String>,
    pub args: Vec<String>,
    pub speaks: Speaks,
    pub places: Vec<Place>,
    /// Files it needs to change that could also make it run something the next time. It gets a copy, which is thrown
    /// away with the sandbox. The copy is made inside; Rewind does not read them.
    #[serde(default)]
    pub copies: Vec<Place>,
    /// Variables it gets when they are set in the user's shell, as it would there. One may end in a star.
    pub vars: Vec<String>,
    /// More for those who use it in some other way.
    #[serde(default)]
    pub with: Vec<With>,
    /// Arguments that start its own sign-in, in the user's terminal.
    pub sign_in: Vec<String>,
    /// What to know about that inside the sandbox. Empty when there is nothing.
    pub sign_in_note: String,
    /// What else the user has to know before agreeing.
    #[serde(default)]
    pub says: Vec<String>,
    /// Whether somebody has done a turn with the real program. If not, only its maker's documentation is behind what we
    /// do, and that is said.
    #[serde(default)]
    pub tried: bool,
    /// One honest line: what it costs, and what the maker may do with what it reads.
    pub cost: String,
    pub source: String,
}

/// What comes on top when one of the variables `when` is set and not switched off.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct With {
    pub when: Vec<String>,
    pub vars: Vec<String>,
    pub places: Vec<Place>,
}

/// Stands for the name that Claude Code and Qoder give the folder of a project, see `slug`.
pub const PROJECT: &str = "{project}";

/// Every program gets these, so that it reaches the network where the user's shell does.
const NETWORK: &[&str] = &[
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "https_proxy",
    "http_proxy",
    "all_proxy",
    "no_proxy",
    "NODE_EXTRA_CA_CERTS",
];

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn place(usual: &str, moved_by: Option<(&str, &str)>, locked: &[&str]) -> Place {
    Place {
        usual: usual.into(),
        moved_by: moved_by.map(|(a, b)| (a.into(), b.into())),
        locked: strings(locked),
        thrown_away: false,
    }
}

fn thrown_away(usual: &str, moved_by: (&str, &str)) -> Place {
    Place {
        thrown_away: true,
        ..place(usual, Some(moved_by), &[])
    }
}

/// Each of `names` in the folder `dir`, to be read but not changed.
fn read_only(dir: &str, var: Option<&str>, names: &[&str]) -> Vec<Place> {
    let one = |name: &&str| {
        let usual = format!("{dir}/{name}");
        place(&usual, var.map(|v| (v, *name)), &["."])
    };
    names.iter().map(one).collect()
}

fn with(when: &[&str], vars: &[&str], places: Vec<Place>) -> With {
    With {
        when: strings(when),
        vars: strings(vars),
        places,
    }
}

/// The sign-in to Google Cloud that every program of the user's may use.
fn google_cloud() -> Place {
    let file = "application_default_credentials.json";
    let usual = format!("~/.config/gcloud/{file}");
    place(&usual, Some(("CLOUDSDK_CONFIG", file)), &["."])
}

/// The programs Rewind knows. Others that speak the Agent Client Protocol come in with `Program::custom`.
pub fn known() -> Vec<Program> {
    vec![claude(), codex(), antigravity(), opencode(), qoder()]
}

fn claude() -> Program {
    let dir = "CLAUDE_CONFIG_DIR";
    Program {
        id: "claude".into(),
        name: "Claude Code".into(),
        commands: strings(&["claude"]),
        args: strings(&[
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
        ]),
        speaks: Speaks::Claude,
        places: [
            // Its own sign-in, which it renews from time to time, and what was said in this project.
            vec![
                place(
                    "~/.claude/.credentials.json",
                    Some((dir, ".credentials.json")),
                    &[],
                ),
                place(
                    "~/.claude/projects/{project}",
                    Some((dir, "projects/{project}")),
                    // It would follow these notes outside of Rewind, too.
                    &["memory"],
                ),
            ],
            read_only(
                "~/.claude",
                Some(dir),
                &[
                    "settings.json",
                    "CLAUDE.md",
                    "agent-memory",
                    "agents",
                    "commands",
                    "hooks",
                    "output-styles",
                    "plugins",
                    "rules",
                    "skills",
                    "workflows",
                    // What the user's organization has set.
                    "policy-limits.json",
                    "remote-settings.json",
                    "remote-settings-consent.json",
                ],
            ),
            // A Console account without a key, and other profiles.
            vec![place(
                "~/.config/anthropic/credentials",
                Some(("ANTHROPIC_CONFIG_DIR", "credentials")),
                &[],
            )],
            read_only(
                "~/.config/anthropic",
                Some("ANTHROPIC_CONFIG_DIR"),
                &["configs", "active_config"],
            ),
        ]
        .concat(),
        // It names servers that Claude Code starts without a question.
        copies: vec![place(
            "~/.claude.json",
            Some((dir, ".claude.json")),
            &[],
        )],
        // Not CLAUDE_CODE_OAUTH_TOKEN: that is a token of a claude.ai account, and those we never pass on. `find` says so
        // when it is set, and then does not start it.
        vars: strings(&[
            "ANTHROPIC_*",
            "CLAUDE_CODE_CLIENT_*",
            "CLAUDE_CODE_SKIP_*",
            "CLAUDE_CODE_USE_*",
        ]),
        with: vec![
            with(
                &[
                    "CLAUDE_CODE_USE_ANTHROPIC_AWS",
                    "CLAUDE_CODE_USE_BEDROCK",
                    "CLAUDE_CODE_USE_MANTLE",
                ],
                &["AWS_*"],
                vec![place("~/.aws", None, &["."])],
            ),
            with(
                &[
                    "CLAUDE_CODE_USE_ANTHROPIC_GOOGLE_CLOUD",
                    "CLAUDE_CODE_USE_VERTEX",
                ],
                &[
                    "CLOUD_ML_REGION",
                    "GCLOUD_PROJECT",
                    "GOOGLE_*",
                    "VERTEX_REGION_*",
                ],
                vec![google_cloud()],
            ),
            with(
                &["CLAUDE_CODE_USE_FOUNDRY"],
                &["AZURE_*"],
                vec![place("~/.azure", Some(("AZURE_CONFIG_DIR", "")), &["."])],
            ),
        ],
        sign_in: strings(&["auth", "login"]),
        sign_in_note: String::new(),
        says: strings(&[
            "Scripts elsewhere on your computer that its settings start, for a key or a status line, are not there for it. If \
             you use it with Bedrock, Google Cloud or Foundry, set that in your shell and not only in its settings, or it \
             will not get the sign-in it needs.",
        ]),
        tried: false,
        cost: "It uses the account you signed in to in Claude Code: the limits of your plan, or the bill of your API key."
            .into(),
        source: "https://code.claude.com/docs/en/legal-and-compliance".into(),
    }
}

fn codex() -> Program {
    let dir = "CODEX_HOME";
    Program {
        id: "codex".into(),
        name: "Codex".into(),
        commands: strings(&["codex"]),
        args: strings(&["app-server"]),
        speaks: Speaks::Codex,
        places: [
            vec![
                place("~/.codex/auth.json", Some((dir, "auth.json")), &[]),
                // All its conversations lie there by date, whatever project they were about.
                place("~/.codex/sessions", Some((dir, "sessions")), &[]),
            ],
            read_only(
                "~/.codex",
                Some(dir),
                &[
                    "config.toml",
                    "AGENTS.md",
                    "AGENTS.override.md",
                    "agents",
                    "hooks",
                    "hooks.json",
                    "plugins",
                    "prompts",
                    "rules",
                    "skills",
                ],
            ),
        ]
        .concat(),
        copies: vec![],
        vars: vec![],
        with: vec![],
        sign_in: strings(&["login"]),
        sign_in_note: "If Codex keeps your sign-in in the desktop's keyring, it cannot reach it from Rewind's sandbox. \
                       Set cli_auth_credentials_store = \"file\" in ~/.codex/config.toml and sign in once more."
            .into(),
        says: strings(&[
            "Codex runs commands in Rewind's sandbox without asking you first, whatever guest_trust says. It is told to ask \
             before it uses the network, but Rewind cannot make it.",
            "The folder with its conversations holds those about your other projects, too.",
            "It gets no keys from your shell, also when its settings name one.",
        ]),
        tried: false,
        cost: "It uses the account you signed in to in Codex: the limits of your ChatGPT plan, or the bill of your API key."
            .into(),
        source: "https://developers.openai.com/codex/auth".into(),
    }
}

fn antigravity() -> Program {
    Program {
        id: "antigravity".into(),
        name: "Antigravity".into(),
        commands: strings(&["agy"]),
        args: strings(&["acp"]),
        speaks: Speaks::Acp,
        // The folder belongs to Gemini CLI as well, whose sign-in and extensions are none of a guest's business. So only
        // what Antigravity's pages name is shown, and it writes to none of it.
        places: [
            read_only(
                "~/.gemini",
                None,
                &[
                    "AGENTS.md",
                    "GEMINI.md",
                    "antigravity-cli/settings.json",
                    "antigravity-cli/skills",
                    "config",
                    "skills",
                ],
            ),
            read_only("~/.agents", None, &["skills"]),
        ]
        .concat(),
        copies: vec![],
        vars: strings(&["GEMINI_API_KEY", "GOOGLE_GEMINI_BASE_URL"]),
        with: vec![with(
            &["AGY_ADC_AUTH"],
            &["AGY_ADC_AUTH", "GOOGLE_APPLICATION_CREDENTIALS", "GOOGLE_CLOUD_*"],
            vec![google_cloud()],
        )],
        sign_in: strings(&["login"]),
        sign_in_note: "Antigravity keeps a Google sign-in in the desktop's keyring. Rewind's sandbox does not open the \
                       keyring, because all your other passwords are in there too. What works inside is a Gemini API key: \
                       set \"modelProvider\": \"gemini\" in ~/.gemini/antigravity-cli/settings.json and GEMINI_API_KEY in \
                       your shell. Or, for a Google Cloud project, `gcloud auth application-default login` and \
                       AGY_ADC_AUTH=true."
            .into(),
        says: strings(&[
            "Antigravity shares the folder ~/.gemini with Gemini CLI. What else is in there, such as the sign-in and the \
             extensions of Gemini CLI, it does not see.",
            "It keeps nothing from one start to the next. Rewind then tells it in words what was said.",
        ]),
        tried: false,
        cost: "It uses your Antigravity account or Gemini key. Unless you turn that off in its settings, Google may read \
               what you send and use it to improve its products."
            .into(),
        source: "https://antigravity.google/terms".into(),
    }
}

fn opencode() -> Program {
    Program {
        id: "opencode".into(),
        name: "OpenCode".into(),
        commands: strings(&["opencode"]),
        args: strings(&["acp"]),
        speaks: Speaks::Acp,
        // Not the folder for its state: the address of the OpenCode that may run in the background is in there, which would
        // do anything for the guest outside of the sandbox. `opencode acp` does not use it. The same goes for service.json
        // among the settings.
        places: [
            // It has git repositories, whose settings can name programs, and a database that can lead it to settings
            // elsewhere.
            vec![thrown_away(
                "~/.local/share/opencode",
                ("XDG_DATA_HOME", "opencode"),
            )],
            [
                "opencode.json",
                "opencode.jsonc",
                "AGENTS.md",
                "agent",
                "agents",
                "command",
                "commands",
                "mode",
                "modes",
                "node_modules",
                "package.json",
                "plugin",
                "plugins",
                "skill",
                "skills",
                "tool",
                "tools",
            ]
            .map(|name| {
                let usual = format!("~/.config/opencode/{name}");
                let moved = format!("opencode/{name}");
                place(&usual, Some(("XDG_CONFIG_HOME", &moved)), &["."])
            })
            .into(),
        ]
        .concat(),
        copies: vec![],
        vars: strings(&[
            "ANTHROPIC_API_KEY",
            "GEMINI_API_KEY",
            "OPENAI_API_KEY",
            "OPENROUTER_API_KEY",
        ]),
        with: vec![],
        sign_in: strings(&["auth", "login"]),
        sign_in_note: String::new(),
        says: vec![],
        tried: false,
        cost: "It uses the providers you connected in OpenCode. What a model costs, and who may keep what you send, \
               depends on the one you chose there."
            .into(),
        source: "https://opencode.ai/docs/acp".into(),
    }
}

fn qoder() -> Program {
    Program {
        id: "qoder".into(),
        name: "Qoder CLI".into(),
        // The first cannot be mistaken for the launcher of the editor with the same name.
        commands: strings(&["qodercli", "qoder"]),
        args: strings(&["--acp"]),
        speaks: Speaks::Acp,
        places: vec![thrown_away("~/.qoder", ("QODER_CONFIG_DIR", ""))],
        copies: vec![],
        vars: strings(&["QODER_PERSONAL_ACCESS_TOKEN", "QODER_SERVICE_ACCOUNT_KEY"]),
        with: vec![],
        sign_in: strings(&["login"]),
        sign_in_note: "If you have to sign in to Qoder again too often, set QODER_PERSONAL_ACCESS_TOKEN in your shell: then there is \
                       no sign-in to renew."
            .into(),
        says: vec![],
        tried: false,
        cost: "It uses your Qoder account and what that includes.".into(),
        source: "https://docs.qoder.com/cli/acp".into(),
    }
}

impl Program {
    /// Any other program that speaks the Agent Client Protocol. `own` are files and folders it keeps for itself.
    pub fn custom(name: &str, command: &[String], own: &[String]) -> Result<Program> {
        let name = name.trim();
        ensure!(!name.is_empty(), "a guest needs a name");
        let Some((program, args)) = command.split_first().filter(|(p, _)| !p.trim().is_empty())
        else {
            bail!("the guest {name} has no command");
        };
        let mentions = |what: &str| command.iter().any(|w| w.to_lowercase().contains(what));
        if ["claude-agent-acp", "claude-code-acp", "claude-acp"]
            .iter()
            .any(|w| mentions(w))
        {
            bail!(
                "{name} is an adapter built on the Claude Agent SDK. Anthropic does not allow such programs to use a \
                 Claude plan. Choose Claude Code itself, which Rewind can start as it is."
            );
        }
        if mentions("copilot") {
            bail!(
                "GitHub says nowhere whether Copilot may be started by other programs, so Rewind leaves it out for now."
            );
        }
        let id = name.to_lowercase();
        let id: Vec<&str> = id
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|p| !p.is_empty())
            .collect();
        let id = format!("own-{}", id.join("-"));
        for path in own {
            whole(path)?;
        }
        Ok(Program {
            id,
            name: name.into(),
            commands: vec![program.clone()],
            args: args.to_vec(),
            speaks: Speaks::Acp,
            places: own.iter().map(|p| place(p, None, &[])).collect(),
            copies: vec![],
            vars: vec![],
            with: vec![],
            sign_in: vec![],
            sign_in_note: String::new(),
            says: match own.is_empty() {
                true => vec![],
                false => vec![format!(
                    "Rewind does not know what {name} does with these files. If it runs something that is named in them, a \
                     guest that was misled could make it run anything the next time you start it yourself."
                )],
            },
            tried: false,
            cost: format!(
                "What it costs, and what happens with what you send, is between you and the maker of {name}."
            ),
            source: String::new(),
        })
    }

    /// The same with files and folders that it may read as well, such as the one that the program lies in.
    pub fn reading(mut self, paths: &[String]) -> Result<Program> {
        for path in paths {
            whole(path)?;
            self.places.push(place(path, None, &["."]));
        }
        Ok(self)
    }

    /// Whether it comes from the user's own settings.
    pub fn is_own(&self) -> bool {
        self.id.starts_with("own-")
    }

    /// Its places and those that come with a variable that is set.
    pub fn all_places<'a>(&'a self, around: &'a Around) -> impl Iterator<Item = &'a Place> {
        let more = self.active(around).flat_map(|w| &w.places);
        self.places.iter().chain(more)
    }

    pub(crate) fn active<'a>(&'a self, around: &'a Around) -> impl Iterator<Item = &'a With> {
        let is_on = |w: &&With| w.when.iter().any(|v| around.is_on(v));
        self.with.iter().filter(is_on)
    }

    /// What it gets of the user's variables.
    pub fn env(&self, around: &Around) -> Vec<(String, String)> {
        let places = self.all_places(around).chain(&self.copies);
        let moves = places.filter_map(|p| Some(p.moved_by.as_ref()?.0.as_str()));
        let own = self.active(around).flat_map(|w| &w.vars).chain(&self.vars);
        let names: Vec<&str> = own
            .map(String::as_str)
            .chain(moves)
            .chain(NETWORK.iter().copied())
            .collect();
        let gets = |var: &str| {
            names.iter().any(|name| match name.strip_suffix('*') {
                Some(start) => var.starts_with(start),
                None => var == *name,
            })
        };
        let set = around.vars.iter().filter(|(k, v)| !v.is_empty() && gets(k));
        set.cloned().collect()
    }
}

fn whole(path: &str) -> Result<()> {
    ensure!(
        path.starts_with("~/") || Path::new(path).is_absolute(),
        "{path}: give a whole path, or one that starts with ~/"
    );
    Ok(())
}

/// How Claude Code names the folder of a project (code.claude.com/docs/en/sessions). None for a very long path, whose
/// name ends in something we cannot work out.
pub fn slug(project: &Path) -> Option<String> {
    let units = project.to_str()?.encode_utf16();
    let one = |u: u16| match u8::try_from(u) {
        Ok(b) if b.is_ascii_alphanumeric() => b as char,
        _ => '-',
    };
    let name: String = units.map(one).collect();
    (name.len() <= 200).then_some(name)
}

/// The user's home folder and variables, given so that tests need not change ours.
#[derive(Clone, Debug, Default)]
pub struct Around {
    pub home: PathBuf,
    pub vars: Vec<(String, String)>,
}

impl Around {
    pub fn here() -> Self {
        Around {
            home: std::env::home_dir().unwrap_or_default(),
            vars: std::env::vars_os()
                .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
                .collect(),
        }
    }

    pub fn var(&self, name: &str) -> Option<&str> {
        let found = self.vars.iter().find(|(k, _)| k == name);
        found.map(|(_, v)| v.as_str()).filter(|v| !v.is_empty())
    }

    /// Whether a switch is set, and not to no.
    pub fn is_on(&self, name: &str) -> bool {
        let off = ["0", "false", "no", "off"];
        self.var(name)
            .is_some_and(|v| !off.contains(&v.to_lowercase().as_str()))
    }

    fn expand(&self, path: &str) -> PathBuf {
        match path.strip_prefix("~/") {
            Some(rest) => self.home.join(rest),
            None => path.into(),
        }
    }
}

impl Place {
    pub fn path(&self, around: &Around) -> PathBuf {
        let moved = self.moved_by.as_ref().and_then(|(var, rest)| {
            let base = Path::new(around.var(var)?);
            base.is_absolute().then(|| match rest.as_str() {
                "" => base.to_path_buf(),
                rest => base.join(rest),
            })
        });
        moved.unwrap_or_else(|| around.expand(&self.usual))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn around(vars: &[(&str, &str)]) -> Around {
        let vars = vars.iter().map(|(k, v)| (k.to_string(), v.to_string()));
        Around {
            home: "/home/u".into(),
            vars: vars.collect(),
        }
    }

    #[test]
    fn places_move_with_their_variable() {
        let paths = |a: &Around| -> Vec<PathBuf> {
            let claude = claude();
            let all = claude.places.iter().take(1).chain(&claude.copies);
            all.map(|p| p.path(a)).collect()
        };
        assert_eq!(
            paths(&around(&[])),
            [
                Path::new("/home/u/.claude/.credentials.json"),
                Path::new("/home/u/.claude.json")
            ]
        );
        assert_eq!(
            paths(&around(&[("CLAUDE_CONFIG_DIR", "/work/c")])),
            [
                Path::new("/work/c/.credentials.json"),
                Path::new("/work/c/.claude.json")
            ]
        );
        let bad = around(&[("CLAUDE_CONFIG_DIR", "relative")]);
        assert_eq!(paths(&bad), paths(&around(&[])));
    }

    #[test]
    fn tokens_of_claude_accounts_are_not_passed_on() {
        let set = around(&[
            ("CLAUDE_CODE_OAUTH_TOKEN", "x"),
            ("CLAUDE_CODE_OAUTH_REFRESH_TOKEN", "x"),
            ("ANTHROPIC_API_KEY", "x"),
        ]);
        let got = claude().env(&set);
        assert_eq!(got, [("ANTHROPIC_API_KEY".to_string(), "x".to_string())]);
        assert!(!claude().args.iter().any(|a| a.contains("skip-permissions")));
    }

    /// Whatever way to sign in the user has chosen for Claude Code, it works in here or it is said that it does not.
    #[test]
    fn a_cloud_comes_with_its_variables_and_only_then() {
        let vars = [
            ("AWS_REGION", "eu"),
            ("AWS_SECRET_ACCESS_KEY", "k"),
            ("GOOGLE_CLOUD_PROJECT", "p"),
            ("ANTHROPIC_PROFILE", "work"),
            ("CLAUDE_CODE_USE_BEDROCK", "0"),
        ];
        let names =
            |a: &Around| -> Vec<String> { claude().env(a).into_iter().map(|(k, _)| k).collect() };
        let places = |a: &Around| claude().all_places(a).any(|p| p.usual == "~/.aws");
        let mut around = around(&vars);
        assert_eq!(
            names(&around),
            ["ANTHROPIC_PROFILE", "CLAUDE_CODE_USE_BEDROCK"]
        );
        assert!(!places(&around));
        around.vars[4].1 = "1".into();
        assert_eq!(
            names(&around),
            [
                "AWS_REGION",
                "AWS_SECRET_ACCESS_KEY",
                "ANTHROPIC_PROFILE",
                "CLAUDE_CODE_USE_BEDROCK"
            ]
        );
        assert!(places(&around));
    }

    #[test]
    fn a_project_has_the_name_that_claude_code_gives_it() {
        let of = |p: &str| slug(Path::new(p));
        assert_eq!(of("/home/u/my_app.x").unwrap(), "-home-u-my-app-x");
        assert_eq!(of("/é😀").unwrap(), "----");
        assert_eq!(of(&"/a".repeat(150)), None);
    }

    /// The rule for every program: what it may change is short, and never what tells it what to run.
    #[test]
    fn nothing_that_starts_programs_can_be_changed() {
        let runs = [
            "settings.json",
            "config.toml",
            "hooks",
            "plugins",
            "skills",
            "extensions",
            ".claude.json",
        ];
        for program in known() {
            for place in program.places.iter().filter(|p| !p.thrown_away) {
                let all = place.locked.iter().any(|l| l == ".");
                let ends = runs.iter().any(|r| place.usual.ends_with(r));
                assert!(all || !ends, "{} in {}", place.usual, program.id);
                let folder = [
                    "~/.claude",
                    "~/.codex",
                    "~/.gemini",
                    "~/.config/anthropic",
                    "~/.local/share/opencode",
                    "~/.qoder",
                ];
                assert!(all || !folder.contains(&place.usual.as_str()));
            }
        }
    }

    #[test]
    fn some_programs_are_refused_with_the_reason() {
        let of = |words: &[&str]| {
            Program::custom("My Agent", &strings(words), &[]).map_err(|e| e.to_string())
        };
        assert!(
            of(&["npx", "@agentclientprotocol/claude-agent-acp"])
                .unwrap_err()
                .contains("Anthropic")
        );
        assert!(of(&["copilot", "--acp"]).unwrap_err().contains("GitHub"));
        assert!(of(&[]).unwrap_err().contains("no command"));
        let ours = of(&["goose", "acp"]).unwrap();
        assert_eq!(
            (ours.id.as_str(), ours.speaks),
            ("own-my-agent", Speaks::Acp)
        );
        assert!(Program::custom("x", &strings(&["x"]), &strings(&["rel"])).is_err());
        assert!(ours.reading(&strings(&["rel"])).is_err());
    }

    #[test]
    fn known_ones_are_complete() {
        for p in known() {
            assert!(
                !p.cost.is_empty() && p.source.starts_with("https://"),
                "{}",
                p.id
            );
            assert!(!p.sign_in.is_empty() && !p.places.is_empty());
        }
    }
}
