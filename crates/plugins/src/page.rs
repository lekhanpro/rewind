//! What the user sees before a plugin is switched on: everything it brings, everything it would run, and every address.
//! It is made from the parts as Rewind will load them, so it cannot leave out something that would work. All text is
//! safe to print.

use crate::home::{Vars, asked};
use crate::manifest::{Plugin, Setting};
use crate::mcp::in_the_open;
use crate::text::{cut, hidden, line, pays, some, visible};
use crate::tree::{Tree, text};
use rw_ext::Ext;
use rw_mcp::ServerConfig;
use std::fmt::Write;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Skill,
    Command,
    Agent,
    Workflow,
    Theme,
}

impl Kind {
    fn words(self, n: usize) -> String {
        let one = match self {
            Kind::Skill => "skill",
            Kind::Command => "command",
            Kind::Agent => "agent",
            Kind::Workflow => "workflow",
            Kind::Theme => "colour theme",
        };
        format!("{n} {one}{}", if n == 1 { "" } else { "s" })
    }
}

/// Something that is only text or settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub kind: Kind,
    /// As the user types it, with the name of the plugin in front.
    pub name: String,
    pub about: String,
}

/// Something that runs or is contacted. Needs a yes of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    /// The server's name for [`crate::Yes::servers`]. None for a hook.
    pub server: Option<String>,
    /// "Run a hook after a tool (Edit|Write)" or "Start the MCP server db".
    pub title: String,
    /// The exact command or address, with odd characters made visible.
    pub what: String,
    /// What it is given: variables of the user's environment, headers and settings.
    pub gets: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    pub name: String,
    pub display: String,
    pub version: Option<String>,
    pub about: String,
    pub author: String,
    pub homepage: Option<String>,
    pub license: Option<String>,
    /// Where it comes from.
    pub source: String,
    pub commit: Option<String>,
    /// Stands for exactly these files.
    pub hash: String,
    pub parts: Vec<Part>,
    pub programs: Vec<Program>,
    /// Every address found in what it would run. A program can contact others.
    pub addresses: Vec<String>,
    pub settings: Vec<Setting>,
    /// Other plugins it wants.
    pub needs: Vec<String>,
    pub unsupported: Vec<String>,
    /// Files and parts that were left out, and why.
    pub left_out: Vec<String>,
    pub warnings: Vec<String>,
    pub files: usize,
    pub bytes: u64,
}

/// Addresses in a command line.
fn addresses(text: &str, out: &mut Vec<String>) {
    let ends = |c: char| c.is_whitespace() || "\"'`<>|;)".contains(c);
    for scheme in ["https://", "http://", "wss://", "ws://"] {
        for (at, _) in text.match_indices(scheme) {
            let address = text[at..].split(ends).next().unwrap_or_default();
            let address = line(address, 200);
            if !out.contains(&address) {
                out.push(address);
            }
        }
    }
}

pub(crate) fn make(p: &Plugin, tree: &Tree, ext: &Ext, vars: &Vars) -> Page {
    let mut page = Page {
        name: p.name.clone(),
        display: p.display.clone(),
        version: p.version.clone(),
        about: p.about.clone(),
        author: p.author.clone(),
        homepage: p.homepage.clone(),
        license: p.license.clone(),
        source: String::new(),
        commit: None,
        hash: crate::tree::hash(tree),
        parts: vec![],
        programs: vec![],
        addresses: vec![],
        settings: p.settings.clone(),
        needs: p.needs.clone(),
        unsupported: p.unsupported.clone(),
        left_out: p.problems.clone(),
        warnings: vec![],
        files: tree.len(),
        bytes: tree.values().map(|f| f.data.len() as u64).sum(),
    };
    let full = |name: &str| format!("{}:{}", p.name, name.strip_prefix("user:").unwrap_or(name));
    for prompt in &ext.prompts {
        page.parts.push(Part {
            kind: match prompt.kind {
                rw_ext::Kind::Skill => Kind::Skill,
                rw_ext::Kind::Command => Kind::Command,
            },
            name: full(&prompt.name),
            about: cut(&prompt.about, 300),
        });
    }
    for agent in &ext.agents {
        page.parts.push(Part {
            kind: Kind::Agent,
            name: full(&agent.name),
            about: cut(&agent.about, 300),
        });
    }
    for (kind, paths) in [(Kind::Workflow, &p.workflows), (Kind::Theme, &p.themes)] {
        for path in paths {
            let name = path.rsplit('/').next().unwrap_or(path);
            page.parts.push(Part {
                kind,
                name: full(name.rsplit_once('.').map_or(name, |(stem, _)| stem)),
                about: String::new(),
            });
        }
    }
    page.parts
        .sort_by(|a, b| (a.kind as u8, &a.name).cmp(&(b.kind as u8, &b.name)));
    for hook in ext.hooks.list() {
        let Some(approval) = hook.approval(&ext.places) else {
            continue;
        };
        let what = strip(&hook.line(), vars);
        let mut warnings = approval.warnings;
        if hook.sandbox && what.contains("PLUGIN_DATA") {
            warnings.push(
                "It keeps files in a folder that it cannot write to from the sandbox.".into(),
            );
        }
        addresses(&what, &mut page.addresses);
        page.programs.push(Program {
            server: None,
            title: match hook.sandbox {
                true => format!("{}, in the sandbox", approval.title),
                false => approval.title,
            },
            what: visible(&what),
            gets: vec![],
            warnings,
        });
    }
    let secret = p.settings.iter().filter(|s| s.secret);
    let secret: Vec<String> = secret.map(|s| format!("user_config.{}", s.key)).collect();
    let secret: Vec<&str> = secret.iter().map(String::as_str).collect();
    for server in &p.servers {
        let trust = server.trust();
        addresses(&trust.what, &mut page.addresses);
        let mut warnings = trust.warnings;
        warnings.extend(paying(server));
        warnings.extend(in_the_open(server, &secret));
        page.programs.push(Program {
            server: Some(server.name.clone()),
            title: match server.url {
                Some(_) => format!("Connect to the MCP server {}", server.name),
                None => format!("Start the MCP server {}", server.name),
            },
            what: trust.what,
            gets: trust.shares,
            warnings,
        });
    }
    if !p.themes.is_empty() {
        let note = "colour themes of Claude Code, which are kept but cannot be chosen yet";
        page.unsupported.push(note.into());
    }
    // Text that a person would not see, but the model might have.
    let odd: Vec<String> = tree
        .iter()
        .filter(|(path, _)| path.ends_with(".md"))
        .filter(|(path, _)| {
            text(tree, path).is_some_and(|t| t.trim_start_matches('\u{feff}').contains(hidden))
        })
        .map(|(path, _)| line(path, 200))
        .collect();
    if !odd.is_empty() {
        page.warnings.push(format!(
            "There are invisible characters in {}. Rewind removes them, but somebody put them there.",
            some(&odd, 5)
        ));
    }
    if rw_ext::RESERVED.contains(&p.name.as_str()) {
        page.warnings.push(format!(
            "It has the name of a command of Rewind. Its own commands start with /{}: and are not Rewind's.",
            p.name
        ));
    }
    page
}

/// Warns of keys that pay for models.
pub(crate) fn paying(server: &ServerConfig) -> impl Iterator<Item = String> {
    asked(server).into_iter().filter(|n| pays(n)).map(|name| {
        format!(
            "It would be given your {}, which pays for your models. Agree only if you know why it needs it.",
            line(&name, 80)
        )
    })
}

/// A hook as its author wrote it, without what Rewind puts in front.
fn strip(command: &str, vars: &Vars) -> String {
    if let Some(rest) = command.strip_prefix(&vars.prefix()) {
        return rest.into();
    }
    // With a list of arguments the variables are arguments of `env`.
    let last = format!("PLUGIN_DATA={}", vars.data);
    let rest = match command.rfind(&last).filter(|_| command.starts_with("env ")) {
        Some(at) => command[at + last.len()..].trim_start_matches(['\'', ' ']),
        None => command,
    };
    rest.replace(&vars.root, "${CLAUDE_PLUGIN_ROOT}")
        .replace(&vars.data, "${CLAUDE_PLUGIN_DATA}")
}

impl Page {
    /// Whether anything needs a yes of its own.
    pub fn runs(&self) -> bool {
        !self.programs.is_empty()
    }

    pub fn has_hooks(&self) -> bool {
        self.programs.iter().any(|p| p.server.is_none())
    }

    /// The whole page as plain text, for a terminal without the interface.
    pub fn text(&self) -> String {
        let mut out = String::new();
        let mut title = match self.display.as_str() {
            "" => self.name.clone(),
            display if display == self.name => display.into(),
            display => format!("{display} ({})", self.name),
        };
        if let Some(version) = &self.version {
            title.push_str(&format!(" {version}"));
        }
        let _ = writeln!(out, "{title}");
        if !self.about.is_empty() {
            let _ = writeln!(out, "{}", self.about);
        }
        let _ = writeln!(out, "\nFrom {}", self.source);
        match &self.commit {
            Some(commit) => {
                let _ = writeln!(out, "Commit {commit}");
            }
            None => {
                let _ = writeln!(out, "A copy of the folder as it is now");
            }
        }
        let by = [
            &self.author,
            self.license.as_deref().unwrap_or(""),
            self.homepage.as_deref().unwrap_or(""),
        ]
        .into_iter()
        .filter(|t| !t.is_empty())
        .collect::<Vec<&str>>();
        if !by.is_empty() {
            let _ = writeln!(out, "It says it is by {}", by.join(", "));
        }
        let _ = writeln!(
            out,
            "{} files, {} KB",
            self.files,
            self.bytes.div_ceil(1024)
        );

        if !self.parts.is_empty() {
            let _ = writeln!(out, "\nIt adds");
            for kind in [
                Kind::Skill,
                Kind::Command,
                Kind::Agent,
                Kind::Workflow,
                Kind::Theme,
            ] {
                let names: Vec<String> = self
                    .parts
                    .iter()
                    .filter(|p| p.kind == kind)
                    .map(|p| p.name.clone())
                    .collect();
                if !names.is_empty() {
                    let _ = writeln!(out, "  {}: {}", kind.words(names.len()), some(&names, 30));
                }
            }
            let _ = writeln!(
                out,
                "  These are instructions for the model, whose commands run in the sandbox."
            );
        }
        if self.programs.is_empty() {
            let _ = writeln!(out, "\nIt runs nothing by itself.");
        } else {
            let _ = writeln!(out, "\nIt wants to run");
        }
        for (n, program) in self.programs.iter().enumerate() {
            let _ = writeln!(out, "  {}. {}", n + 1, program.title);
            for l in program.what.lines() {
                let _ = writeln!(out, "     {l}");
            }
            for gets in &program.gets {
                let _ = writeln!(out, "     it gets {gets}");
            }
            for warning in &program.warnings {
                let _ = writeln!(out, "     {warning}");
            }
        }
        let mut section = |title: &str, items: &[String]| {
            if !items.is_empty() {
                let _ = writeln!(out, "\n{title}");
                for item in items {
                    let _ = writeln!(out, "  {item}");
                }
            }
        };
        section(
            "Addresses in these commands (programs may contact others)",
            &self.addresses,
        );
        let settings: Vec<String> = self
            .settings
            .iter()
            .map(|s| {
                let need = if s.required { ", needed" } else { "" };
                let secret = if s.secret { ", secret" } else { "" };
                format!("{}{need}{secret}: {}", s.title, s.about)
            })
            .collect();
        section("It asks you for", &settings);
        section(
            "It wants these other plugins, which are not added by themselves",
            &self.needs,
        );
        section("Not used by Rewind", &self.unsupported);
        section("Left out", &self.left_out);
        section("Be careful", &self.warnings);
        out
    }
}
