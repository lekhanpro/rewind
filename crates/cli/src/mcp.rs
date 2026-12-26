//! MCP servers from the user's config: asking before one runs for the first time, and handing their tools to the
//! engine.

use crate::config::Settings;
use anyhow::{Context, Result, ensure};
use rw_engine::Places;
use rw_ext::Trust;
use rw_mcp::ServerConfig;
use rw_plugins::mcp::shown;
use rw_tui::clean;
use std::{
    io::{BufRead, IsTerminal, Write},
    path::Path,
};

pub use crate::servers::Servers;

pub fn allows(patterns: &[String], tool: &str) -> bool {
    patterns.iter().any(|p| match p.strip_suffix('*') {
        Some(start) => tool.starts_with(start),
        None => p == tool,
    })
}

/// The configured servers with the user's answer to each, None for those never asked about.
fn answered(settings: &Settings, trust: &Trust) -> Vec<(ServerConfig, Option<bool>)> {
    let (servers, problems) = settings.servers();
    for p in problems {
        eprintln!("rewind: {}", clean(&p));
    }
    let answer = |s: &ServerConfig| trust.answer(&s.trust().fingerprint);
    let all = servers.into_iter().map(|s| (answer(&s), s));
    all.map(|(a, s)| (s, a)).collect()
}

/// What to show about a server before it runs for the first time.
pub fn question(server: &ServerConfig) -> rw_tui::Approval {
    let t = shown(server);
    rw_tui::Approval {
        title: format!("Start the MCP server {}", t.name),
        what: t.what,
        from: "your own config.toml".into(),
        facts: t.shares.iter().map(|s| format!("It gets {s}")).collect(),
        warnings: t.warnings,
    }
}

pub fn record(trust: &Trust, server: &ServerConfig, yes: bool) -> Result<()> {
    let t = shown(server);
    let approval = rw_ext::Approval {
        title: format!("Run the MCP server {}", t.name),
        what: t.what,
        from: "config.toml".into(),
        files: vec![],
        warnings: t.warnings,
        fingerprint: t.fingerprint,
    };
    trust.record(&approval, yes)
}

/// Those that may run, and the names of those the user was never asked about. Prints nothing to standard output.
pub fn sort(settings: &Settings, places: &Places) -> (Vec<ServerConfig>, Vec<String>) {
    let (mut agreed, mut new) = (vec![], vec![]);
    if settings.user.mcp_servers.is_empty() {
        return (agreed, new);
    }
    for (server, answer) in answered(settings, &Trust::open(places)) {
        match answer {
            Some(true) => agreed.push(server),
            Some(false) => {}
            None => new.push(clean(&server.name)),
        }
    }
    (agreed, new)
}

/// Those that may run. With `ask`, the user is asked about new ones on the terminal; else they are left out and
/// named.
pub fn agreed(settings: &Settings, places: &Places, ask: bool) -> Result<Vec<ServerConfig>> {
    if settings.user.mcp_servers.is_empty() {
        return Ok(vec![]);
    }
    let trust = Trust::open(places);
    let mut out = vec![];
    for (server, answer) in answered(settings, &trust) {
        let yes = match answer {
            Some(yes) => yes,
            None if ask => {
                let t = shown(&server);
                println!("Your config has a new MCP server: {}", clean(&t.name));
                println!("  {}", clean(&t.what));
                for line in &t.shares {
                    println!("  it gets {}", clean(line));
                }
                for line in &t.warnings {
                    println!("  {}", clean(line));
                }
                let yes = confirm("Start it, now and in the future?")?;
                record(&trust, &server, yes)?;
                yes
            }
            None => {
                eprintln!(
                    "rewind: the MCP server {} was left out, because you have not agreed to it yet. Do so with: rewind mcp",
                    clean(&server.name)
                );
                false
            }
        };
        if yes {
            out.push(server);
        }
    }
    Ok(out)
}

/// Only a plain yes is one. Without a terminal it is a no.
pub fn confirm(question: &str) -> Result<bool> {
    if !std::io::stdin().is_terminal() {
        return Ok(false);
    }
    print!("{question} [y/N] ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(matches!(line.trim().to_lowercase().as_str(), "y" | "yes"))
}

/// `rewind mcp`: what is configured, what was agreed to, and whether it works.
pub fn show(settings: &Settings, places: &Places, rt: &tokio::runtime::Runtime) -> Result<()> {
    let configs = agreed(settings, places, std::io::stdin().is_terminal())?;
    let trust = Trust::open(places);
    for (server, answer) in answered(settings, &trust) {
        if answer == Some(false) {
            let name = clean(&server.name);
            println!("{name}  off, as you said no. To change that: rewind mcp allow {name}");
        }
    }
    // Those of plugins too.
    let any = crate::plugin::try_all(places, configs, rt)?;
    if settings.user.mcp_servers.is_empty() && !any {
        println!(
            "No MCP servers are set up. Add one: rewind mcp add <name> <address or command>, or look for one: rewind mcp \
             search <words>"
        );
    }
    Ok(())
}

/// `rewind mcp allow` and `rewind mcp deny`.
pub fn answer(settings: &Settings, places: &Places, name: &str, yes: bool) -> Result<()> {
    let trust = Trust::open(places);
    let all = answered(settings, &trust);
    let server = all.iter().find(|(s, _)| s.name == name);
    let (server, _) =
        server.with_context(|| format!("there is no MCP server {name} in your config"))?;
    record(&trust, server, yes)?;
    println!(
        "{} {}: {}",
        clean(name),
        if yes { "may run" } else { "will not run" },
        clean(&shown(server).what)
    );
    Ok(())
}

pub fn places(project: &Path) -> Result<Places> {
    let places = Places::from_env(project)?;
    ensure!(
        places.data == crate::config::data_dir()?,
        "internal error: two data folders"
    );
    Ok(places)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns() {
        let list = ["mcp__a__*".to_string(), "mcp__b__get".into()];
        assert!(allows(&list, "mcp__a__x") && allows(&list, "mcp__b__get"));
        assert!(!allows(&list, "mcp__b__get_all") && !allows(&list, "mcp__ab__x"));
        assert!(!allows(&[], "x"));
    }
}
