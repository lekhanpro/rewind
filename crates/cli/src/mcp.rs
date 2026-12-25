//! MCP servers from the user's config: asking before one runs for the first time, and handing their tools to the
//! engine.

use crate::config::Settings;
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use rw_core::{CancellationToken, ToolSpec};
use rw_engine::{Approval, ExtraTools, Places};
use rw_ext::Trust;
use rw_mcp::{Hub, ServerConfig, State};
use rw_tui::clean;
use serde_json::Value;
use std::{
    io::{BufRead, IsTerminal, Write},
    path::Path,
    sync::Arc,
};

pub struct Servers {
    pub hub: Hub,
    /// Tools the user allows without being asked. A `*` at the end stands for anything.
    allowed: Vec<String>,
}

impl Servers {
    /// Must be called inside a tokio runtime. Slow ones go on starting in the background.
    pub fn start(configs: Vec<ServerConfig>, allowed: &[String]) -> Option<Arc<Self>> {
        (!configs.is_empty()).then(|| {
            Arc::new(Self {
                hub: Hub::start(configs),
                allowed: allowed.to_vec(),
            })
        })
    }
}

pub fn allows(patterns: &[String], tool: &str) -> bool {
    patterns.iter().any(|p| match p.strip_suffix('*') {
        Some(start) => tool.starts_with(start),
        None => p == tool,
    })
}

#[async_trait]
impl ExtraTools for Servers {
    fn specs(&self) -> Vec<ToolSpec> {
        self.hub.tools()
    }

    fn about(&self) -> String {
        self.hub.prompt()
    }

    fn approval(&self, tool: &str) -> Option<Approval> {
        if allows(&self.allowed, tool) {
            return None;
        }
        let info = self.hub.tool(tool);
        let (name, server) = match &info {
            Some(i) => (one_line(&i.tool), one_line(&i.server)),
            None => (one_line(tool), "?".into()),
        };
        Some(Approval {
            key: tool.into(),
            question: format!(
                "Allow the tool {name} of the MCP server {server} for this session? It runs outside the sandbox and \
                 cannot be undone."
            ),
        })
    }

    fn report(&self, args: &str) -> String {
        if let Some(name) = args.strip_prefix("restart ").map(str::trim) {
            return match self.hub.restart(name) {
                true => format!("{name} is starting again."),
                false => format!("There is no server {name} that could be started."),
            };
        }
        describe(&self.hub)
    }

    async fn call(
        &self,
        tool: &str,
        args: &Value,
        cancel: CancellationToken,
    ) -> Result<(String, bool)> {
        self.hub.call(tool, args, cancel).await
    }
}

fn one_line(text: &str) -> String {
    clean(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

fn describe(hub: &Hub) -> String {
    let tools = hub.tools();
    let mut out = String::new();
    for s in hub.status() {
        let state = match &s.state {
            State::Starting => "starting".into(),
            State::Ready => format!("ready, {} tools", s.tools),
            State::Restarting => "starting again".into(),
            State::Failed(why) => format!("failed: {why}"),
            State::Stopped => "stopped".into(),
        };
        out.push_str(&format!("{}  {state}\n", s.name));
        let start = format!("mcp__{}__", s.name);
        let names = tools.iter().filter_map(|t| t.name.strip_prefix(&start));
        let names: Vec<_> = names.collect();
        if !names.is_empty() {
            out.push_str(&format!("    {}\n", names.join(", ")));
        }
        for note in s.notes {
            out.push_str(&format!("    note: {note}\n"));
        }
    }
    clean(out.trim_end())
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

fn record(trust: &Trust, server: &ServerConfig, yes: bool) -> Result<()> {
    let t = server.trust();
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
                let t = server.trust();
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
    if settings.user.mcp_servers.is_empty() {
        println!("No MCP servers are set up. Add them to your config under [mcp_servers.<name>].");
        return Ok(());
    }
    let configs = agreed(settings, places, std::io::stdin().is_terminal())?;
    let trust = Trust::open(places);
    for (server, answer) in answered(settings, &trust) {
        if answer == Some(false) {
            let name = clean(&server.name);
            println!("{name}  off, as you said no. To change that: rewind mcp allow {name}");
        }
    }
    if configs.is_empty() {
        return Ok(());
    }
    rt.block_on(async {
        let hub = Hub::start(configs);
        hub.settled().await;
        println!("{}", describe(&hub));
        hub.shutdown().await;
    });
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
        clean(&server.trust().what)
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
