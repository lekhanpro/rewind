//! `rewind plugin` and what `rewind mcp` can do besides showing: adding, removing, signing in.

use crate::{
    args::{MarketCmd, McpCmd, PluginAdd, PluginCmd},
    mcp::confirm,
    servers::Servers,
    setup::hidden,
    shelf::{self, plain, sheet},
};
use anyhow::{Context, Result, bail, ensure};
use rw_ext::Places;
use rw_llm::keys::Keys;
use rw_mcp::ServerConfig;
use rw_plugins::{
    Offer, Shop, Source, Yes,
    mcp::{self, Access, Client, Import, from_text, from_words},
};
use rw_tui::clean;
use std::{
    collections::BTreeMap,
    io::{IsTerminal, Read, Write},
    time::Duration,
};

fn shown(text: &str) -> String {
    clean(text).replace('\n', " ")
}

fn ask(question: &str) -> Result<String> {
    print!("{question} ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(line.trim().to_string())
}

/// A secret from the terminal, or from standard input for a script.
fn secret(name: &str) -> Result<String> {
    let value = if std::io::stdin().is_terminal() {
        hidden(&format!("Paste {name} here. It does not show:"))?
    } else {
        let mut text = String::new();
        std::io::stdin().take(64 << 10).read_to_string(&mut text)?;
        text.trim().to_string()
    };
    ensure!(!value.is_empty(), "nothing was given for {name}");
    Ok(value)
}

// ---------------------------------------------------------------- plugins

pub fn plugin(
    what: Option<&PluginCmd>,
    places: &Places,
    rt: &tokio::runtime::Runtime,
) -> Result<()> {
    let shop = shelf::shop(places)?;
    match what {
        None | Some(PluginCmd::List) => list(&shop),
        Some(PluginCmd::Add(args)) => add(&shop, args, places, rt),
        Some(PluginCmd::Show { plugin }) => {
            let offer = match shop.list()?.iter().any(|p| p.name == *plugin) {
                true => shop.review(plugin)?,
                false => rt.block_on(shop.look(&source(plugin)?))?,
            };
            print!("{}", plain(&sheet(&offer)));
            Ok(())
        }
        Some(PluginCmd::Update { plugin, answers }) => {
            let names = match plugin {
                Some(name) => vec![name.clone()],
                None => shop.list()?.into_iter().map(|p| p.name).collect(),
            };
            for name in names {
                match rt.block_on(shop.update(&name))? {
                    Some(offer) => settle(&shop, &offer, answers, places)?,
                    None => println!("{} is the newest version.", shown(&name)),
                }
            }
            Ok(())
        }
        Some(PluginCmd::Remove { plugin }) => {
            shop.remove(plugin)?;
            println!("{} is gone, with everything it had stored.", shown(plugin));
            Ok(())
        }
        Some(PluginCmd::On { plugin, yes }) => {
            let offer = shop.review(plugin)?;
            print!("{}", plain(&sheet(&offer)));
            let answers = offer.answers();
            let mut may = answers.servers.clone();
            if answers.hooks {
                may.insert(0, "its hooks".into());
            }
            println!(
                "\nYou agreed that this may run: {}",
                if may.is_empty() {
                    "nothing".into()
                } else {
                    shown(&may.join(", "))
                }
            );
            if !*yes && !confirm("Switch it on?")? {
                println!("Nothing has changed.");
                return Ok(());
            }
            shop.switch(plugin, true)?;
            println!("{} is on.", shown(plugin));
            Ok(())
        }
        Some(PluginCmd::Off { plugin }) => {
            shop.switch(plugin, false)?;
            println!("{} is off.", shown(plugin));
            Ok(())
        }
        Some(PluginCmd::Search { words }) => {
            let found = shop.search(&words.join(" "))?;
            if found.is_empty() {
                println!(
                    "Nothing was found. This looks in the marketplaces you have: rewind plugin market"
                );
            }
            for l in found {
                let problem = l
                    .problem
                    .map_or(String::new(), |p| format!("  (cannot be added: {p})"));
                let line = format!("{}@{}  {}{problem}", l.name, l.market, l.about);
                println!("{}", shown(&line));
            }
            Ok(())
        }
        Some(PluginCmd::Market { what }) => market(&shop, what.as_ref(), rt),
    }
}

fn source(text: &str) -> Result<Source> {
    Source::parse(text, &std::env::current_dir()?)
}

fn list(shop: &Shop) -> Result<()> {
    let all = shop.list()?;
    if all.is_empty() {
        println!(
            "No plugins yet. Add one from a folder or a repository: rewind plugin add owner/repo"
        );
    }
    for p in all {
        let state = if p.on { "on " } else { "off" };
        let version = p.version.map_or(String::new(), |v| format!(" {v}"));
        println!(
            "{state}  {}",
            shown(&format!("{}{version}  {}", p.name, p.about))
        );
        println!("     from {}", shown(&p.source.to_string()));
        let mut may = p.servers;
        if p.hooks {
            may.insert(0, "its hooks".into());
        }
        if !may.is_empty() {
            println!("     may run: {}", shown(&may.join(", ")));
        }
    }
    Ok(())
}

fn add(shop: &Shop, args: &PluginAdd, places: &Places, rt: &tokio::runtime::Runtime) -> Result<()> {
    let source = source(&args.source)?;
    match rt.block_on(shop.look(&source)) {
        Ok(offer) => settle(shop, &offer, &args.answers, places),
        Err(e) if format!("{e:#}").contains("this is a marketplace") => {
            let m = rt.block_on(shop.add_market(&source))?;
            println!(
                "{} is a marketplace with {} plugins, and you have it now. To see them: rewind plugin search",
                shown(&m.name),
                m.plugins
            );
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// Shows the page, asks about each thing that would run, and does what was agreed to.
fn settle(
    shop: &Shop,
    offer: &Offer,
    given: &crate::args::PluginYes,
    places: &Places,
) -> Result<()> {
    let page = offer.page();
    let sheet = sheet(offer);
    print!("{}", plain(&sheet));
    println!();
    let there = std::io::stdin().is_terminal();
    let before = offer.answers();
    let mut yes = Yes {
        on: !given.off,
        hooks: given.hooks,
        servers: given.server.clone(),
        settings: before.settings.clone(),
    };
    for pair in &given.set {
        let (key, value) = pair
            .split_once('=')
            .with_context(|| format!("\"{}\" is not like NAME=VALUE", shown(pair)))?;
        ensure!(
            page.settings.iter().any(|s| s.key == key),
            "it does not ask for {}",
            shown(key)
        );
        yes.settings.insert(key.into(), value.into());
    }
    if !given.yes {
        ensure!(
            there,
            "nothing was added, because nobody can agree here. Add --yes, and --hooks or --server for what may run"
        );
        if page.has_hooks() && !yes.hooks {
            yes.hooks = confirm("May its hooks run?")?;
        }
        for p in &page.programs {
            if let Some(server) = p.server.as_ref().filter(|s| !yes.servers.contains(s))
                && confirm(&format!("May the MCP server {} run?", shown(server)))?
            {
                yes.servers.push(server.clone());
            }
        }
        for s in &page.settings {
            if yes.settings.contains_key(&s.key) || offer.kept_secrets().contains(&s.key) {
                continue;
            }
            let value = match s.secret {
                true => hidden(&format!("{} (it does not show):", shown(&s.title)))?,
                false => ask(&format!("{}:", shown(&s.title)))?,
            };
            if !value.is_empty() {
                yes.settings.insert(s.key.clone(), value);
            }
        }
        let question = if yes.on {
            "Add it and switch it on?"
        } else {
            "Add it, switched off?"
        };
        if !confirm(question)? {
            println!("Nothing has changed.");
            return Ok(());
        }
    }
    let notes = shop.accept(offer, &yes, places)?;
    println!(
        "{} is {}.",
        shown(&page.name),
        if yes.on { "on" } else { "there, and off" }
    );
    for n in notes {
        println!("{}", shown(&n));
    }
    Ok(())
}

fn market(shop: &Shop, what: Option<&MarketCmd>, rt: &tokio::runtime::Runtime) -> Result<()> {
    match what {
        None => {
            let all = shop.markets()?;
            if all.is_empty() {
                println!("No marketplaces yet. Add one: rewind plugin market add owner/repo");
            }
            for m in all {
                let line = format!(
                    "{}  {} plugins  {}  from {}",
                    m.name, m.plugins, m.about, m.source
                );
                println!("{}", shown(&line));
            }
        }
        Some(MarketCmd::Add { source: from }) => {
            let m = rt.block_on(shop.add_market(&source(from)?))?;
            println!("{} has {} plugins.", shown(&m.name), m.plugins);
        }
        Some(MarketCmd::Update { name }) => {
            let names = match name {
                Some(n) => vec![n.clone()],
                None => shop.markets()?.into_iter().map(|m| m.name).collect(),
            };
            for name in names {
                let m = rt.block_on(shop.update_market(&name))?;
                println!("{} has {} plugins.", shown(&m.name), m.plugins);
            }
        }
        Some(MarketCmd::Remove { name }) => {
            shop.remove_market(name)?;
            println!("{} is forgotten. Plugins from it stay.", shown(name));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- MCP servers

/// Everything but showing them, allowing and denying.
pub fn servers(what: &McpCmd, places: &Places, rt: &tokio::runtime::Runtime) -> Result<()> {
    match what {
        McpCmd::Allow { .. } | McpCmd::Deny { .. } => bail!("internal error: not for here"),
        McpCmd::Add { name, server, yes } => {
            let config = match &server[..] {
                // The whole line in quotes.
                [line] => from_text(name, line)?,
                words => from_words(name, words.to_vec())?,
            };
            offer(places, config, vec![], *yes)
        }
        McpCmd::Remove { name } => {
            rt.block_on(shelf::remove_server(places, name))?;
            println!("{} is out of your config.", shown(name));
            Ok(())
        }
        McpCmd::Search { words } => {
            let found =
                rt.block_on(async { shelf::registry()?.search(&words.join(" "), None).await })?;
            if found.hits.is_empty() {
                println!("Nothing was found.");
            }
            for h in found.hits {
                println!(
                    "{}",
                    shown(&format!("{} {}  {}", h.name, h.version, h.about))
                );
                for c in h.choices {
                    let problem = c
                        .problem
                        .map_or(String::new(), |p| format!("  (not usable: {p})"));
                    println!("     {}", shown(&format!("{}{problem}", c.title)));
                }
                if let Some(d) = h.deprecated {
                    println!("     its publisher advises against it: {}", shown(&d));
                }
            }
            println!(
                "\nAnybody can publish there; it proves who owns a name, not that a server is good. To add one: rewind mcp \
                 get <name>"
            );
            Ok(())
        }
        McpCmd::Get { name, yes } => get(places, name, *yes, rt),
        McpCmd::Import { names, yes } => import(places, names, *yes),
        McpCmd::Login {
            name,
            client_id,
            client_secret,
            port,
        } => {
            let config = agreed(places, name)?;
            let secret = match client_secret {
                true => Some(secret("the client secret")?),
                false => None,
            };
            let client = client_id.as_ref().map(|id| Client {
                id: id.clone(),
                secret,
                port: *port,
            });
            rt.block_on(shelf::login(
                places,
                &config,
                client.as_ref(),
                |link, service, opened| {
                    println!(
                        "{} {}, which asks for your password. Rewind never sees it.\n\n  {}\n",
                        if opened {
                            "Your browser shows the page of"
                        } else {
                            "Open this page on this computer. It belongs to"
                        },
                        shown(service),
                        shown(link)
                    );
                    println!("Waiting for you. ctrl+c gives up.");
                },
            ))?;
            println!("You are signed in to {}.", shown(name));
            Ok(())
        }
        McpCmd::Logout { name } => {
            let url = agreed(places, name)?.url.context("it has no login")?;
            let was =
                rt.block_on(async { shelf::access(places).await?.sign_ins.sign_out(&url).await })?;
            println!(
                "{}",
                if was {
                    "You are signed out."
                } else {
                    "You were not signed in there."
                }
            );
            Ok(())
        }
        McpCmd::Key { name } => {
            let fine = |c: char| c.is_ascii_alphanumeric() || c == '_';
            ensure!(
                !name.is_empty() && name.chars().all(fine),
                "a key has the name of a variable, such as GITHUB_TOKEN"
            );
            let value = secret(name)?;
            let place = Keys::open()?.store(name, &value)?;
            println!("{} is kept in {}.", shown(name), shown(&place.to_string()));
            Ok(())
        }
    }
}

/// A server that may run, from the config or from a plugin.
fn agreed(places: &Places, name: &str) -> Result<ServerConfig> {
    let trust = rw_ext::Trust::open(places);
    let own = shelf::own_servers()?.0.into_iter();
    let own = own.filter(|s| trust.answer(&s.trust().fingerprint) == Some(true));
    let mut all = own.chain(shelf::activate(places).servers);
    all.find(|s| s.name == name).with_context(|| {
        format!(
            "there is no server {} that may run. `rewind mcp` shows them",
            shown(name)
        )
    })
}

/// Shows exactly what would run, but no secret that is in it, and adds it after a yes.
fn offer(
    places: &Places,
    config: ServerConfig,
    secrets: Vec<(String, String)>,
    yes: bool,
) -> Result<()> {
    let t = mcp::shown(&config);
    println!("{}  {}", shown(&t.name), clean(&t.what));
    for line in &t.shares {
        println!("  it gets {}", shown(line));
    }
    for line in &t.warnings {
        println!("  {}", shown(line));
    }
    if !yes {
        ensure!(
            std::io::stdin().is_terminal(),
            "nothing was added, because nobody can agree here. Add --yes if you do"
        );
        if !confirm("Add it, and let it start now and in the future?")? {
            println!("Nothing has changed.");
            return Ok(());
        }
    }
    let there = shelf::add_server(places, config, &secrets)?;
    println!(
        "{} is in your config. To try it: rewind mcp",
        shown(&there.name)
    );
    Ok(())
}

fn get(places: &Places, name: &str, yes: bool, rt: &tokio::runtime::Runtime) -> Result<()> {
    let hit = rt.block_on(async { shelf::registry()?.server(name).await })?;
    if let Some(d) = &hit.deprecated {
        println!("Its publisher advises against it: {}", shown(d));
    }
    let choice = hit.choices.iter().find(|c| c.problem.is_none());
    let choice = choice.context("Rewind cannot use it in any of the ways it offers")?;
    println!("{}  {}", shown(&hit.name), shown(&choice.title));
    for w in &choice.warnings {
        println!("  {}", shown(w));
    }
    let mut answers = BTreeMap::new();
    for a in &choice.asks {
        if !std::io::stdin().is_terminal() {
            ensure!(
                !a.required || a.default.is_some(),
                "it needs {}, and nobody can be asked here",
                shown(&a.name)
            );
            continue;
        }
        let about = shown(&a.about);
        let need = if a.required {
            "needed"
        } else {
            "enter for none"
        };
        let question = format!("{} ({need}) {about}\n>", shown(&a.name));
        let value = if a.secret {
            hidden(&question)?
        } else {
            ask(&question)?
        };
        if !value.is_empty() {
            answers.insert(a.name.clone(), value);
        }
    }
    let (config, secrets) = choice.server(&hit.short_name(), &answers)?;
    offer(places, config, secrets, yes)
}

fn import(places: &Places, names: &[String], yes: bool) -> Result<()> {
    let (found, problems) = shelf::import(places);
    for p in problems {
        eprintln!("rewind: {}", shown(&p));
    }
    if names.is_empty() {
        if found.is_empty() {
            println!("No servers were found in the settings of other agents.");
        }
        for i in &found {
            let from = if i.project {
                "this project, for"
            } else {
                "the settings of"
            };
            println!("{}  from {from} {}", shown(&i.config.name), i.from);
            println!("     {}", shown(&mcp::shown(&i.config).what));
        }
        if !found.is_empty() {
            println!("\nTo take one over: rewind mcp import <name>");
        }
        return Ok(());
    }
    let access = Access::open(&places.data)?;
    for name in names {
        let one: &Import = found
            .iter()
            .find(|i| i.config.name == *name)
            .with_context(|| format!("there is no server {} to take over", shown(name)))?;
        let mut secrets = vec![];
        // Not what is there already: a file of somebody else must not make the user put a key again.
        for need in &access.missing(&one.config)? {
            if std::io::stdin().is_terminal() {
                println!("{} was not taken over from {}.", shown(need), one.from);
                secrets.push((need.clone(), secret(need)?));
            } else {
                println!("It needs {}: rewind mcp key {}", shown(need), shown(need));
            }
        }
        offer(places, one.config.clone(), secrets, yes)?;
    }
    Ok(())
}

/// Starts everything that may run and says how it is doing. False when there is nothing.
pub fn try_all(
    places: &Places,
    own: Vec<ServerConfig>,
    rt: &tokio::runtime::Runtime,
) -> Result<bool> {
    let active = shelf::activate(places);
    for w in active.warnings {
        eprintln!("rewind: {}", shown(&w));
    }
    if own.is_empty() && active.servers.is_empty() {
        return Ok(false);
    }
    rt.block_on(async {
        let all = Servers::start(own, &[], Some(places.data.clone()));
        all.of_plugins(active.servers);
        let _ = tokio::time::timeout(Duration::from_secs(180), all.settled()).await;
        println!("{}", all.describe());
        all.shutdown().await;
    });
    Ok(true)
}
