//! What a shell and `man` want to know, made from the definition of the command line so that it cannot go stale.

use anyhow::Result;
use clap::{Arg, Command, CommandFactory};
use clap_complete::Shell;
use std::fmt::Write as _;
use std::io::{IsTerminal, Write};

/// The name of the program. Texts in this file, `setup`, `keys` and `update` take it from here.
pub const NAME: &str = env!("CARGO_PKG_NAME");

/// Prints the completions for `shell`.
pub fn print(shell: Shell) -> Result<()> {
    let mut out = vec![];
    clap_complete::generate(shell, &mut crate::args::Cli::command(), NAME, &mut out);
    std::io::stdout().write_all(&out)?;
    Ok(())
}

/// Prints the manual, or shows it when there is somebody to read it.
pub fn man() -> Result<()> {
    let page = page(crate::args::Cli::command());
    if std::io::stdout().is_terminal() && show(&page) {
        return Ok(());
    }
    std::io::stdout().write_all(page.as_bytes())?;
    Ok(())
}

/// False if there is no `man` that can do it.
fn show(page: &str) -> bool {
    use std::process::{Command, Stdio};
    let Ok(mut man) = Command::new("man")
        .args(["-l", "-"])
        .stdin(Stdio::piped())
        .spawn()
    else {
        return false;
    };
    if let Some(mut to) = man.stdin.take() {
        // It may be left before it has read everything.
        let _ = to.write_all(page.as_bytes());
    }
    man.wait().is_ok_and(|s| s.success())
}

const MORE: &[(&str, &[(&str, &str)])] = &[
    (
        "FILES",
        &[
            (
                "~/.config/{}/config.toml",
                "Your settings. `{} init-config` writes one with every setting explained.",
            ),
            (
                "rewind.toml",
                "Settings of a project: instructions, check and max_turns only.",
            ),
            (
                "~/.local/share/{}",
                "Sessions with all their files, notes, and what you agreed to.",
            ),
        ],
    ),
    (
        "ENVIRONMENT",
        &[
            (
                "ANTHROPIC_API_KEY, OPENAI_API_KEY, OPENROUTER_API_KEY, DEEPSEEK_API_KEY, GEMINI_API_KEY, GROQ_API_KEY",
                "The key for a provider. It wins over one kept by `{} keys`.",
            ),
            (
                "ANTHROPIC_BASE_URL, OPENAI_BASE_URL",
                "Another address for that provider. OPENAI_BASE_URL is also how to reach a model on your own machine.",
            ),
            (
                "XDG_CONFIG_HOME, XDG_DATA_HOME",
                "Folders to use instead of ~/.config and ~/.local/share.",
            ),
            ("NO_COLOR", "If set, nothing is coloured."),
        ],
    ),
];

/// One page for the program and all its commands.
fn page(mut cli: Command) -> String {
    cli.build();
    let version = cli.get_version().unwrap_or_default().to_string();
    let mut out = String::new();
    let _ = writeln!(
        out,
        ".TH {} 1 \"\" \"{NAME} {version}\"",
        text(NAME).to_uppercase()
    );
    // No hyphens at the ends of lines, and nothing stretched: both spoil options and commands.
    out += ".nh\n.ad l\n";
    let about = cli.get_about().map(|a| a.to_string()).unwrap_or_default();
    let _ = writeln!(out, ".SH NAME\n{} \\- {}", text(NAME), text(&about));
    let _ = writeln!(out, ".SH SYNOPSIS\n{}", usage(&mut cli));
    if let Some(help) = cli.get_after_help() {
        let _ = writeln!(out, ".SH DESCRIPTION\n{}", text(&help.to_string()));
    }
    out += ".SH OPTIONS\n";
    options(&mut out, &cli, true);
    out += ".SH COMMANDS\n";
    commands(&mut out, &mut cli);
    for (title, entries) in MORE {
        let _ = writeln!(out, ".SH {title}");
        for (name, about) in *entries {
            let [name, about] = [name, about].map(|s| text(&s.replace("{}", NAME)));
            let _ = writeln!(out, ".TP\n\\fB{name}\\fR\n{about}");
        }
    }
    out
}

fn commands(out: &mut String, parent: &mut Command) {
    for c in parent
        .get_subcommands_mut()
        .filter(|c| !c.is_hide_set() && c.get_name() != "help")
    {
        let _ = writeln!(out, ".SS {}", usage(c));
        if let Some(about) = c.get_long_about().or(c.get_about()) {
            let _ = writeln!(out, "{}", text(&about.to_string()));
        }
        options(out, c, false);
        if let Some(help) = c.get_after_help() {
            let _ = writeln!(out, ".PP\n.nf\n{}\n.fi", text(&help.to_string()));
        }
        commands(out, c);
    }
}

fn usage(c: &mut Command) -> String {
    let line = c.render_usage().to_string();
    text(line.trim_start_matches("Usage:").trim())
}

fn options(out: &mut String, c: &Command, global: bool) {
    let shown =
        |a: &&Arg| !a.is_hide_set() && (global || !a.is_global_set()) && a.get_id() != "help";
    for a in c.get_arguments().filter(shown) {
        let mut name = a.to_string();
        if let (Some(short), Some(_)) = (a.get_short(), a.get_long()) {
            name = format!("-{short}, {name}");
        }
        let help = a
            .get_long_help()
            .or(a.get_help())
            .map(|h| h.to_string())
            .unwrap_or_default();
        let _ = writeln!(out, ".TP\n\\fB{}\\fR\n{}", text(&name), text(&help));
    }
}

/// Plain text for a page: no backslash, leading dot, dash or quote means anything special.
fn text(s: &str) -> String {
    let s = s.trim_end().replace('\\', "\\e").replace('-', "\\-");
    let s = s.replace('`', "\\(ga").replace('\'', "\\(aq");
    let line = |l: &str| {
        if l.starts_with('.') {
            format!("\\&{l}")
        } else {
            l.to_string()
        }
    };
    s.lines().map(line).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::ValueEnum;

    #[test]
    fn every_shell_gets_every_command() {
        for shell in Shell::value_variants() {
            let mut out = vec![];
            clap_complete::generate(*shell, &mut crate::args::Cli::command(), NAME, &mut out);
            let out = String::from_utf8(out).unwrap();
            for c in crate::args::Cli::command()
                .get_subcommands()
                .filter(|c| !c.is_hide_set())
            {
                assert!(out.contains(c.get_name()), "{} for {shell}", c.get_name());
            }
        }
    }

    #[test]
    fn the_page_holds_everything_and_means_it() {
        let page = page(crate::args::Cli::command());
        for wanted in [
            "\\-\\-race",
            "init\\-config",
            "ANTHROPIC_API_KEY",
            "\\-c, \\-\\-continue",
            ".SS rewind run",
        ] {
            assert!(page.contains(wanted), "{wanted} in\n{page}");
        }
        // Only the requests written above. A line of text that began with a dot would vanish.
        let known = [
            ".TH", ".SH", ".SS", ".TP", ".PP", ".nf", ".fi", ".nh", ".ad",
        ];
        for line in page.lines().filter(|l| l.starts_with(['.', '\''])) {
            assert!(known.iter().any(|k| line.starts_with(k)), "{line}");
        }
        assert_eq!(text(".x\n'y \\ a-b"), "\\&.x\n\\(aqy \\e a\\-b");
    }
}
