//! Plugins and MCP servers for the interface and for `rewind plugin` and `rewind mcp`: what is there, what something
//! brings before it is switched on, and doing what the user agreed to.

use crate::{
    config, mcp,
    servers::{Doing, Health, Servers},
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use rw_core::CancellationToken;
use rw_ext::{Places, Trust};
use rw_mcp::ServerConfig;
use rw_plugins::{
    Active, Kind as Part, Offer, Page, Shop, Source, Yes,
    mcp::{Access, Client, Hit, Import, Registry, from_text, shown, suggest_name},
};
use rw_tui::{
    clean,
    connect::Secret,
    shelf::{Answer, Ask, Field, Item, Kind, Look, Mark, Mood, Sheet, Tell},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

/// Lists longer than this are cut, and say so.
const MOST: usize = 200;

/// The plugins that are on, for a session with these places. Reads and checks their files, so call it where blocking is
/// fine. Costs nothing for somebody who has none.
pub fn activate(places: &Places) -> Active {
    if !places.data.join("plugins/plugins.json").exists() {
        places.packs.set(vec![], vec![]);
        return Active::default();
    }
    let active = match shop(places) {
        Ok(shop) => shop.active(&places.project),
        Err(e) => Active {
            warnings: vec![format!("No plugin is active: {e:#}")],
            ..Default::default()
        },
    };
    let mut folders: Vec<(String, PathBuf)> = vec![];
    for (name, file) in &active.workflows {
        let plugin = name.split(':').next().unwrap_or(name).to_string();
        if let Some(dir) = file.parent() {
            let folder = (plugin, dir.to_path_buf());
            if !folders.contains(&folder) {
                folders.push(folder);
            }
        }
    }
    places.packs.set(active.packs.clone(), folders);
    active
}

pub fn shop(places: &Places) -> Result<Shop> {
    Shop::open(&places.data)
}

/// The folder that holds all installed plugins, for the sandbox. Made here, so that one that is added later is seen by
/// commands of a session that is open.
pub fn store(places: &Places) -> Option<PathBuf> {
    let dir = places.data.join("plugins/store");
    std::fs::create_dir_all(&dir).ok().map(|_| dir)
}

/// The servers in the user's own file as it is now, and what is wrong with others.
pub fn own_servers() -> Result<(Vec<ServerConfig>, Vec<String>)> {
    Ok(rw_mcp::parse(&serde_json::to_value(
        config::mine()?.mcp_servers,
    )?))
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(work).await?
}

// ---------------------------------------------------------------- pages

/// Everything a plugin brings, with a box for each thing that would run.
pub fn sheet(offer: &Offer) -> Sheet {
    let page = offer.page();
    let mut text = vec![];
    let mut quiet = |s: String| text.push((Look::Quiet, s));
    quiet(format!("From {}", page.source));
    quiet(match &page.commit {
        Some(commit) => format!("Commit {commit}"),
        None => "A copy of the folder as it is now".into(),
    });
    let by = [
        page.author.as_str(),
        page.license.as_deref().unwrap_or(""),
        page.homepage.as_deref().unwrap_or(""),
    ];
    let by: Vec<&str> = by.into_iter().filter(|s| !s.is_empty()).collect();
    if !by.is_empty() {
        quiet(format!("It says it is by {}", by.join(", ")));
    }
    quiet(format!(
        "{} files, {} KB",
        page.files,
        page.bytes.div_ceil(1024)
    ));
    if !page.about.is_empty() {
        text.insert(0, (Look::Plain, page.about.clone()));
    }
    let gap = |text: &mut Vec<(Look, String)>, head: &str| {
        text.push((Look::Plain, String::new()));
        text.push((Look::Head, head.into()));
    };
    if offer.is_update() {
        gap(&mut text, "What is new");
        let news = offer.news();
        if news.is_empty() {
            text.push((Look::Quiet, "It brings the same things as before.".into()));
        }
        text.extend(news.into_iter().map(|n| (Look::Plain, n)));
        let files = offer.changes();
        let list = files
            .iter()
            .take(MOST)
            .map(|(path, how)| format!("{}  {path}", format!("{how:?}").to_lowercase()));
        text.push((
            Look::Quiet,
            format!("{} files differ from the installed version:", files.len()),
        ));
        text.push((Look::Quiet, list.collect::<Vec<_>>().join("\n")));
    }
    if page.parts.is_empty() {
        gap(&mut text, "It adds no skills, commands or agents");
    } else {
        gap(&mut text, "It adds");
        for p in page.parts.iter().take(MOST) {
            let word = match p.kind {
                Part::Skill => "skill",
                Part::Command => "command",
                Part::Agent => "agent",
                Part::Workflow => "workflow",
                Part::Theme => "theme",
            };
            text.push((Look::Plain, format!("{word}  {}  {}", p.name, p.about)));
        }
        if page.parts.len() > MOST {
            text.push((Look::Warn, format!("and {} more", page.parts.len() - MOST)));
        }
        let note =
            "These are instructions for the model, whose commands run in the sandbox.".to_string();
        text.push((Look::Quiet, note));
    }
    let answers = offer.answers();
    let marks = marks(page, &answers);
    text.push((Look::Plain, String::new()));
    text.push(match marks.is_empty() {
        true => (Look::Head, "It runs nothing by itself.".into()),
        false => (
            Look::Head,
            "It wants to run what follows, and may do so only where you say yes:".into(),
        ),
    });
    let mut after = vec![];
    for (head, list, look) in [
        (
            "Addresses in these commands (programs may contact others)",
            &page.addresses,
            Look::Plain,
        ),
        (
            "It wants these other plugins, which are not added by themselves",
            &page.needs,
            Look::Plain,
        ),
        ("Not used by Rewind", &page.unsupported, Look::Quiet),
        ("Left out", &page.left_out, Look::Quiet),
        ("Be careful", &page.warnings, Look::Warn),
    ] {
        if !list.is_empty() {
            if !after.is_empty() {
                after.push((Look::Plain, String::new()));
            }
            after.push((Look::Head, head.into()));
            after.extend(list.iter().map(|l| (look, l.clone())));
        }
    }
    let kept = offer.kept_secrets();
    let fields = page.settings.iter().map(|s| {
        let need = if s.required { ", needed" } else { "" };
        let mut about = s.about.clone();
        if !s.choices.is_empty() {
            about.push_str(&format!(" One of: {}", s.choices.join(", ")));
        }
        let value = answers.settings.get(&s.key).or(s.default.as_ref());
        Field {
            key: s.key.clone(),
            title: format!("{}{need}", s.title),
            about: about.trim().into(),
            secret: s.secret,
            value: Secret(value.cloned().unwrap_or_default()),
            kept: kept.contains(&s.key),
        }
    });
    let fields = fields.collect();
    let marked = if marks.is_empty() {
        ""
    } else {
        ", with what is marked"
    };
    let buttons = match offer.is_update() {
        true => vec![
            (
                "on".to_string(),
                format!("Take this version and switch it on{marked}"),
            ),
            ("off".into(), "Take this version, but leave it off".into()),
        ],
        false => vec![
            ("on".into(), format!("Switch it on{marked}")),
            ("off".into(), "Keep it, but switched off".into()),
        ],
    };
    let name = match page.display.as_str() {
        "" => page.name.clone(),
        d if d == page.name => d.into(),
        d => format!("{d} ({})", page.name),
    };
    let version = page
        .version
        .as_ref()
        .map_or(String::new(), |v| format!(" {v}"));
    Sheet {
        title: format!("{name}{version}"),
        text,
        marks,
        after,
        fields,
        buttons,
    }
}

/// The hooks are one question, and each server is one.
fn marks(page: &Page, answers: &Yes) -> Vec<Mark> {
    let mut out = vec![];
    let text = |p: &rw_plugins::Program| {
        let mut text = vec![(Look::Exact, p.what.clone())];
        text.extend(p.gets.iter().map(|g| (Look::Quiet, format!("It gets {g}"))));
        text.extend(p.warnings.iter().map(|w| (Look::Warn, w.clone())));
        text
    };
    let hooks: Vec<_> = page
        .programs
        .iter()
        .filter(|p| p.server.is_none())
        .collect();
    if !hooks.is_empty() {
        let mut all = vec![];
        for h in &hooks {
            all.push((Look::Plain, h.title.clone()));
            all.extend(text(h));
        }
        out.push(Mark {
            id: "hooks".into(),
            title: match hooks.len() {
                1 => "Its hook, a program that runs at a certain moment".into(),
                n => format!("Its {n} hooks, programs that run at certain moments"),
            },
            text: all,
            on: answers.hooks,
        });
    }
    for p in &page.programs {
        if let Some(server) = &p.server {
            out.push(Mark {
                id: format!("server:{server}"),
                title: p.title.clone(),
                text: text(p),
                on: answers.servers.contains(server),
            });
        }
    }
    out
}

/// What the user agreed to on that page.
pub fn yes(on: bool, marked: &[String], fields: Vec<(String, Secret)>) -> Yes {
    let servers = marked.iter().filter_map(|m| m.strip_prefix("server:"));
    Yes {
        on,
        hooks: marked.iter().any(|m| m == "hooks"),
        servers: servers.map(String::from).collect(),
        settings: fields
            .into_iter()
            .filter(|(_, v)| !v.0.trim().is_empty())
            .map(|(k, v)| (k, v.0))
            .collect(),
    }
}

/// Exactly what a server is, without the secrets in it, before it is added or starts for the first time.
fn server_sheet(config: &ServerConfig, named: bool, buttons: [(&str, &str); 2]) -> Sheet {
    let t = shown(config);
    let mut text = vec![(Look::Exact, t.what)];
    text.extend(
        t.shares
            .iter()
            .map(|s| (Look::Quiet, format!("It gets {s}"))),
    );
    text.extend(t.warnings.into_iter().map(|w| (Look::Warn, w)));
    if config.url.is_some() {
        text.push((
            Look::Quiet,
            "If it wants a login, you can sign in once it is there.".into(),
        ));
    }
    let field = Field {
        key: "name".into(),
        title: "Name".into(),
        about: "Its tools get this name: letters, digits, - and _".into(),
        value: Secret(config.name.clone()),
        ..Default::default()
    };
    Sheet {
        title: match config.url {
            Some(_) => format!("Connect to the MCP server {}?", config.name),
            None => format!("Start the MCP server {}?", config.name),
        },
        text,
        fields: if named { vec![field] } else { vec![] },
        buttons: buttons.map(|(a, b)| (a.into(), b.into())).to_vec(),
        ..Default::default()
    }
}

// ---------------------------------------------------------------- servers in the user's file

/// Puts a server into the user's file, its secrets into the key store, and remembers that the user agreed. Returns it as
/// it is in the file.
pub fn add_server(
    places: &Places,
    config: ServerConfig,
    secrets: &[(String, String)],
) -> Result<ServerConfig> {
    let access = Access::open(&places.data)?;
    let name = config.name.clone();
    // Before anything is kept: it asks for nothing that it may not have, and no server loses its key to this one.
    access.missing(&config)?;
    ensure!(
        own_servers()?.0.iter().all(|s| s.name != name),
        "there is a server {name} already"
    );
    access.keep(&given(secrets))?;
    let config = access.tuck(config)?;
    rw_plugins::mcp::add(&config::user_file()?, config::TEMPLATE, &config, false)?;
    let (all, _) = own_servers()?;
    let there = all.into_iter().find(|s| s.name == name);
    let there = there.context("it is in your config, but cannot be read back")?;
    mcp::record(&Trust::open(places), &there, true)?;
    Ok(there)
}

/// What was filled in, without spaces around it.
fn given(values: &[(String, String)]) -> Vec<(String, String)> {
    let some = values.iter().filter(|(_, v)| !v.trim().is_empty());
    some.map(|(k, v)| (k.clone(), v.trim().into())).collect()
}

/// Takes it out of the file. Its login ends too.
pub async fn remove_server(places: &Places, name: &str) -> Result<()> {
    let url = own_servers()?.0.into_iter().find(|s| s.name == name);
    let url = url.and_then(|s| s.url);
    let file = config::user_file()?;
    let wanted = name.to_string();
    blocking(move || rw_plugins::mcp::remove(&file, &wanted)).await?;
    if let Some(url) = url {
        let access = access(places).await?;
        if access.sign_ins.signed(&url).is_some() {
            access.sign_ins.sign_out(&url).await?;
        }
    }
    Ok(())
}

pub async fn access(places: &Places) -> Result<Access> {
    let data = places.data.clone();
    blocking(move || Access::open(&data)).await
}

/// Signs in to a server in the browser. `show` gets the address, the name of the login service, and whether the browser
/// was opened.
pub async fn login(
    places: &Places,
    config: &ServerConfig,
    client: Option<&Client>,
    show: impl FnOnce(&str, &str, bool),
) -> Result<()> {
    let access = access(places).await?;
    let login = access.sign_ins.begin(config, client, &[]).await?;
    let opened = login.open_browser().is_ok();
    show(login.address(), &login.service(), opened);
    login.finish().await
}

pub fn registry() -> Result<Registry> {
    match std::env::var("REWIND_MCP_REGISTRY") {
        Ok(base) if !base.is_empty() => Registry::at(&base),
        _ => Registry::open(),
    }
}

// ---------------------------------------------------------------- the screen

/// What stands behind the page that is shown.
enum Pending {
    Plugin(Box<Offer>),
    /// Something to say first, before the exact command is known.
    Choice(Box<Hit>, usize),
    /// A server that is not in the file yet, with the values that belong into the key store.
    Server(ServerConfig, Vec<(String, String)>),
    Import(Box<Import>),
    /// One in the file that the user has to agree to.
    Agree(ServerConfig),
    Keys(String),
    /// The login service of this server wants an app that the user has registered.
    Client(String),
}

pub struct Shelf {
    places: Places,
    servers: Arc<Servers>,
    pending: Mutex<Option<Pending>>,
    hits: Mutex<Vec<Hit>>,
    imports: Mutex<Vec<Import>>,
    stop: Mutex<CancellationToken>,
}

impl Shelf {
    pub fn new(places: Places, servers: Arc<Servers>) -> Arc<Shelf> {
        Arc::new(Shelf {
            places,
            servers,
            pending: Mutex::default(),
            hits: Mutex::default(),
            imports: Mutex::default(),
            stop: Mutex::default(),
        })
    }

    pub fn serve(self: Arc<Self>, ask: Ask, tell: Tell) {
        let stop = match &ask {
            Ask::Stop => {
                lock(&self.stop).cancel();
                return;
            }
            // Looking at the list does not end what is under way.
            Ask::List(_) => CancellationToken::new(),
            _ => {
                let mut now = lock(&self.stop);
                now.cancel();
                *now = CancellationToken::new();
                now.clone()
            }
        };
        tokio::spawn(async move {
            let done = tokio::select! {
                _ = stop.cancelled() => return,
                done = self.answer(ask, &tell) => done,
            };
            if let Err(e) = done {
                tell(Answer::Wrong(format!("{e:#}")));
            }
        });
    }

    async fn answer(self: &Arc<Self>, ask: Ask, tell: &Tell) -> Result<()> {
        match ask {
            Ask::Stop => {}
            Ask::List(Kind::Plugins) => self.show_plugins(tell).await?,
            Ask::List(Kind::Servers) => {
                let mut changes = self.servers.changes();
                loop {
                    self.show_servers(tell).await?;
                    let starts = |h: &Health| h.state == Doing::Starting;
                    if !self.servers.health().iter().any(starts) {
                        break;
                    }
                    // Not at every little step.
                    let _ = tokio::time::timeout(Duration::from_secs(60), changes.changed()).await;
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
            Ask::Find {
                kind: Kind::Plugins,
                words,
            } => {
                let this = self.clone();
                let found = blocking(move || shop(&this.places)?.search(&words)).await?;
                if found.is_empty() && blocking_markets(&self.places).await? == 0 {
                    bail!(
                        "You have no marketplaces yet. Type the address of one, such as owner/repo, to add it"
                    );
                }
                tell(Answer::Found(
                    Kind::Plugins,
                    found.iter().take(MOST).map(listing).collect(),
                ));
            }
            Ask::Find {
                kind: Kind::Servers,
                words,
            } => {
                let hits = registry()?.search(&words, None).await?.hits;
                let items = hits.iter().enumerate().flat_map(|(n, h)| hit_items(n, h));
                let items = items.collect();
                *lock(&self.hits) = hits;
                tell(Answer::Found(Kind::Servers, items));
            }
            Ask::Import => {
                let places = self.places.clone();
                let (found, problems) = blocking(move || Ok(import(&places))).await?;
                let items = found.iter().enumerate().map(|(n, i)| Item {
                    id: format!("import:{n}"),
                    name: i.config.name.clone(),
                    state: format!("in {}", i.from),
                    tone: Mood::Quiet,
                    about: shown(&i.config).what,
                    facts: vec![format!("Written in {}", i.file.display())],
                    deeds: vec![("import".into(), "Look at it and add it".into())],
                });
                let items: Vec<Item> = items.collect();
                *lock(&self.imports) = found;
                if items.is_empty() && !problems.is_empty() {
                    bail!("{}", problems.join("\n"));
                }
                tell(Answer::Found(Kind::Servers, items));
            }
            Ask::Add {
                kind: Kind::Plugins,
                text,
            } => {
                let source = Source::parse(&text, &self.places.project)?;
                self.look(source, tell).await?;
            }
            Ask::Add {
                kind: Kind::Servers,
                text,
            } => {
                let config = from_text(&suggest_name(&text), &text)?;
                self.offer_server(config, vec![], tell);
            }
            Ask::Do { kind, id, deed } => self.deed(kind, id, &deed, tell).await?,
            Ask::Press {
                button,
                marked,
                fields,
            } => self.press(&button, marked, fields, tell).await?,
        }
        Ok(())
    }

    fn show(&self, pending: Pending, sheet: Sheet, tell: &Tell) {
        *lock(&self.pending) = Some(pending);
        tell(Answer::Sheet(Box::new(sheet)));
    }

    fn offer_server(&self, config: ServerConfig, secrets: Vec<(String, String)>, tell: &Tell) {
        let sheet = server_sheet(
            &config,
            true,
            [("add", "Add it and start it"), ("no", "Do nothing")],
        );
        self.show(Pending::Server(config, secrets), sheet, tell);
    }

    /// A plugin, or a marketplace that is then added.
    async fn look(self: &Arc<Self>, source: Source, tell: &Tell) -> Result<()> {
        tell(Answer::Progress(format!("Getting {source}")));
        let places = self.places.clone();
        let shop = blocking(move || shop(&places)).await?;
        match shop.look(&source).await {
            Ok(offer) => {
                let sheet = sheet(&offer);
                self.show(Pending::Plugin(Box::new(offer)), sheet, tell);
            }
            Err(e) if format!("{e:#}").contains("this is a marketplace") => {
                let market = shop.add_market(&source).await?;
                self.show_plugins(tell).await?;
                let all = blocking(move || shop.search("")).await?;
                let ours = all.iter().filter(|l| l.market == market.name);
                tell(Answer::Found(
                    Kind::Plugins,
                    ours.take(MOST).map(listing).collect(),
                ));
            }
            Err(e) => return Err(e),
        }
        Ok(())
    }

    async fn show_plugins(self: &Arc<Self>, tell: &Tell) -> Result<()> {
        let places = self.places.clone();
        let items = blocking(move || {
            let shop = shop(&places)?;
            let mut items: Vec<Item> = shop.list()?.iter().map(plugin_item).collect();
            items.extend(shop.markets()?.iter().map(|m| Item {
                id: format!("market:{}", m.name),
                name: m.name.clone(),
                state: format!("marketplace, {} plugins", m.plugins),
                tone: Mood::Quiet,
                about: m.about.clone(),
                facts: vec![format!("From {}", m.source)],
                deeds: vec![
                    ("market-show".into(), "Show its plugins".into()),
                    ("market-update".into(), "Get its newest list".into()),
                    (
                        "market-remove".into(),
                        "Forget it; plugins from it stay".into(),
                    ),
                ],
            }));
            Ok(items)
        });
        tell(Answer::Items(Kind::Plugins, items.await?));
        Ok(())
    }

    async fn show_servers(self: &Arc<Self>, tell: &Tell) -> Result<()> {
        let this = self.clone();
        let items = blocking(move || {
            let access = Access::open(&this.places.data)?;
            let signed = |url: &Option<String>| {
                url.as_ref()
                    .is_some_and(|u| access.sign_ins.signed(u).is_some())
            };
            let trust = Trust::open(&this.places);
            let health = this.servers.health();
            let (own, problems) = own_servers()?;
            let mut items = vec![];
            for s in &own {
                let agreed = trust.answer(&s.trust().fingerprint);
                let h = health.iter().find(|h| h.name == s.name && !h.plugin);
                items.push(server_item(s, agreed, h, signed(&s.url), false));
            }
            for h in health.iter().filter(|h| h.plugin) {
                if let Some((s, _)) = this.servers.config(&h.name) {
                    items.push(server_item(&s, Some(true), Some(h), signed(&s.url), true));
                }
            }
            items.extend(problems.into_iter().map(|p| Item {
                id: p.clone(),
                name: "cannot be used".into(),
                state: "a mistake in your config".into(),
                tone: Mood::Bad,
                about: p,
                ..Default::default()
            }));
            Ok(items)
        });
        tell(Answer::Items(Kind::Servers, items.await?));
        Ok(())
    }

    /// After anything about plugins has changed. Returns what the user should know.
    async fn refresh(self: &Arc<Self>) -> Result<Vec<String>> {
        let places = self.places.clone();
        let active = blocking(move || Ok(activate(&places))).await?;
        self.servers.of_plugins(active.servers);
        Ok(active.warnings)
    }

    async fn done(self: &Arc<Self>, kind: Kind, text: String, tell: &Tell) -> Result<()> {
        let mut text = text;
        if kind == Kind::Plugins {
            for w in self.refresh().await? {
                text = format!("{text}. {w}");
            }
            self.show_plugins(tell).await?;
        }
        tell(Answer::Done {
            text,
            reload: kind == Kind::Plugins,
        });
        if kind == Kind::Servers {
            // It goes on while the server starts.
            Box::pin(self.answer(Ask::List(kind), tell)).await?;
        }
        Ok(())
    }

    async fn deed(self: &Arc<Self>, kind: Kind, id: String, deed: &str, tell: &Tell) -> Result<()> {
        let places = self.places.clone();
        let name = id.clone();
        match deed {
            // Plugins.
            "add" => {
                let source = Source::parse(&id, &self.places.project)?;
                self.look(source, tell).await?;
            }
            "look" => {
                let offer = blocking(move || shop(&places)?.review(&name)).await?;
                let sheet = sheet(&offer);
                self.show(Pending::Plugin(Box::new(offer)), sheet, tell);
            }
            "update" => {
                tell(Answer::Progress(format!(
                    "Looking for a newer version of {id}"
                )));
                let shop = blocking(move || shop(&places)).await?;
                match shop.update(&id).await? {
                    Some(offer) => {
                        let sheet = sheet(&offer);
                        self.show(Pending::Plugin(Box::new(offer)), sheet, tell);
                    }
                    None => {
                        self.done(kind, format!("{id} is the newest version"), tell)
                            .await?
                    }
                }
            }
            "off" => {
                blocking(move || shop(&places)?.switch(&name, false)).await?;
                self.done(kind, format!("{id} is off"), tell).await?;
            }
            "remove" => {
                blocking(move || shop(&places)?.remove(&name)).await?;
                self.done(kind, format!("{id} is gone"), tell).await?;
            }
            "market-show" | "market-update" | "market-remove" => {
                let name = id.trim_start_matches("market:").to_string();
                let shop = blocking(move || shop(&places)).await?;
                if deed == "market-remove" {
                    let gone = name.clone();
                    blocking(move || shop.remove_market(&gone)).await?;
                    return self
                        .done(kind, format!("The marketplace {name} is forgotten"), tell)
                        .await;
                }
                if deed == "market-update" {
                    shop.update_market(&name).await?;
                    self.show_plugins(tell).await?;
                }
                let all = blocking(move || shop.search("")).await?;
                let ours = all.iter().filter(|l| l.market == name);
                tell(Answer::Found(kind, ours.take(MOST).map(listing).collect()));
            }

            // Servers.
            "hit" => {
                let (n, c) = id
                    .strip_prefix("hit:")
                    .and_then(|r| r.split_once(':'))
                    .and_then(|(n, c)| Some((n.parse::<usize>().ok()?, c.parse::<usize>().ok()?)))
                    .context("that is not in the list any more")?;
                let hit = lock(&self.hits).get(n).cloned();
                let hit = hit.context("that is not in the list any more")?;
                self.choose(hit, c, tell)?;
            }
            "import" => {
                let n = id.strip_prefix("import:").and_then(|n| n.parse().ok());
                let found = n.and_then(|n: usize| lock(&self.imports).get(n).cloned());
                let found = found.context("that is not in the list any more")?;
                let mut sheet = server_sheet(
                    &found.config,
                    true,
                    [("add", "Add it and start it"), ("no", "Do nothing")],
                );
                if found.project {
                    let from =
                        "This is written in a file of the project, which may be from anyone.";
                    sheet.text.push((Look::Warn, from.into()));
                }
                // Not what is there already: a file of somebody else must not make the user put a key again.
                let (data, config) = (places.data.clone(), found.config.clone());
                let missing = blocking(move || Access::open(&data)?.missing(&config)).await?;
                sheet.fields.extend(missing.iter().map(|n| Field {
                    key: n.clone(),
                    title: n.clone(),
                    about: format!(
                        "A secret that was not taken over from {}. It is kept with your keys.",
                        found.from
                    ),
                    secret: true,
                    ..Default::default()
                }));
                self.show(Pending::Import(Box::new(found)), sheet, tell);
            }
            "allow" => {
                let all = blocking(|| Ok(own_servers()?.0)).await?;
                let server = all.into_iter().find(|s| s.name == id);
                let server = server.with_context(|| format!("there is no server {id}"))?;
                let buttons = [("yes", "Yes, now and in the future"), ("deny", "No")];
                let sheet = server_sheet(&server, false, buttons);
                self.show(Pending::Agree(server), sheet, tell);
            }
            "deny" => {
                blocking(move || agree(&places, &name, false)).await?;
                self.servers.drop_named(&id);
                self.done(kind, format!("{id} is off"), tell).await?;
            }
            "delete" => {
                remove_server(&self.places, &id).await?;
                self.servers.drop_named(&id);
                self.done(kind, format!("{id} is gone"), tell).await?;
            }
            "restart" => {
                ensure!(self.servers.restart(&id), "there is no server {id}");
                self.done(kind, format!("{id} is starting again"), tell)
                    .await?;
            }
            "key" => {
                let missing = self.servers.health().into_iter().find(|h| h.name == id);
                let Some(Doing::Missing(names)) = missing.map(|h| h.state) else {
                    bail!("{id} needs no key any more");
                };
                let fields = names.iter().map(|n| Field {
                    key: n.clone(),
                    title: n.clone(),
                    about: "It is kept with your keys, and only this server and others that name it get it.".into(),
                    secret: true,
                    ..Default::default()
                });
                let sheet = Sheet {
                    title: format!("What {id} needs"),
                    fields: fields.collect(),
                    buttons: vec![
                        ("add".into(), "Keep it and start the server".into()),
                        ("no".into(), "Do nothing".into()),
                    ],
                    ..Default::default()
                };
                self.show(Pending::Keys(id), sheet, tell);
            }
            "login" => match self.sign_in(&id, None, tell).await {
                // Then the user registers Rewind there, and tells what the service gave them.
                Err(e) if wants_client(&e) => {
                    let sheet = client_sheet(&id, &format!("{e:#}"));
                    self.show(Pending::Client(id), sheet, tell);
                }
                done => done?,
            },
            "logout" => {
                let (config, _) = self
                    .servers
                    .config(&id)
                    .with_context(|| format!("there is no server {id}"))?;
                let url = config.url.context("it has no login")?;
                let there = access(&self.places).await?.sign_ins.sign_out(&url).await;
                self.servers.restart(&id);
                there?;
                self.done(kind, format!("You are signed out of {id}"), tell)
                    .await?;
            }
            _ => bail!("internal error: {deed} is not known"),
        }
        Ok(())
    }

    async fn sign_in(
        self: &Arc<Self>,
        id: &str,
        client: Option<&Client>,
        tell: &Tell,
    ) -> Result<()> {
        let (config, _) = self
            .servers
            .config(id)
            .with_context(|| format!("there is no server {id}"))?;
        tell(Answer::Progress(format!("Asking {id} where to sign in")));
        let show = |link: &str, service: &str, opened| {
            tell(Answer::Link {
                link: link.into(),
                service: service.into(),
                opened,
            });
        };
        login(&self.places, &config, client, show).await?;
        self.servers.restart(id);
        self.done(Kind::Servers, format!("You are signed in to {id}"), tell)
            .await
    }

    /// Asks what a server of the registry has to know, or shows it right away.
    fn choose(self: &Arc<Self>, hit: Hit, c: usize, tell: &Tell) -> Result<()> {
        let choice = hit
            .choices
            .get(c)
            .context("there is no such way to use it")?;
        if let Some(problem) = &choice.problem {
            bail!("It cannot be used that way: {problem}");
        }
        if choice.asks.is_empty() {
            let (config, secrets) = choice.server(&hit.short_name(), &BTreeMap::new())?;
            self.offer_server(config, secrets, tell);
            return Ok(());
        }
        let fields = choice.asks.iter().map(|a| {
            let mut about = a.about.clone();
            if !a.choices.is_empty() {
                about.push_str(&format!(" One of: {}", a.choices.join(", ")));
            }
            Field {
                key: a.name.clone(),
                title: format!("{}{}", a.name, if a.required { ", needed" } else { "" }),
                about: about.trim().into(),
                secret: a.secret,
                value: Secret(a.default.clone().unwrap_or_default()),
                kept: false,
            }
        });
        let mut text = vec![(Look::Plain, hit.about.clone())];
        text.extend(choice.warnings.iter().map(|w| (Look::Warn, w.clone())));
        let sheet = Sheet {
            title: format!("What {} has to know", hit.name),
            text,
            fields: fields.collect(),
            buttons: vec![
                ("next".into(), "Go on, and show what would run".into()),
                ("no".into(), "Do nothing".into()),
            ],
            ..Default::default()
        };
        self.show(Pending::Choice(Box::new(hit), c), sheet, tell);
        Ok(())
    }

    async fn press(
        self: &Arc<Self>,
        button: &str,
        marked: Vec<String>,
        fields: Vec<(String, Secret)>,
        tell: &Tell,
    ) -> Result<()> {
        let pending = lock(&self.pending).take();
        let pending = pending.context("this page is out of date. Open it again")?;
        let quiet = Answer::Done {
            text: "Nothing has changed".into(),
            reload: false,
        };
        let value = |key: &str| {
            let found = fields.iter().find(|(k, _)| k == key);
            found.map(|(_, v)| v.0.trim().to_string())
        };
        let secrets = || -> Vec<(String, String)> {
            let mine = fields.iter().filter(|(k, _)| k != "name");
            mine.map(|(k, v)| (k.clone(), v.0.clone())).collect()
        };
        match pending {
            _ if button == "no" => tell(quiet),
            Pending::Plugin(offer) => {
                let yes = yes(button == "on", &marked, fields);
                let places = self.places.clone();
                let done = tokio::task::spawn_blocking(move || {
                    let done = shop(&places).and_then(|s| s.accept(&offer, &yes, &places));
                    (offer, yes, done)
                });
                let (offer, yes, done) = done.await?;
                let name = offer.page().name.clone();
                match done {
                    Ok(notes) => {
                        let mut text = format!(
                            "{name} is {}",
                            if yes.on { "on" } else { "installed and off" }
                        );
                        for n in notes {
                            text = format!(
                                "{}. {}",
                                text.trim_end_matches('.'),
                                n.trim_end_matches('.')
                            );
                        }
                        self.done(Kind::Plugins, text, tell).await?;
                    }
                    Err(e) => {
                        // The page stays, so that a value can be put right.
                        *lock(&self.pending) = Some(Pending::Plugin(offer));
                        return Err(e);
                    }
                }
            }
            Pending::Choice(hit, c) => {
                let given: BTreeMap<String, String> = fields
                    .iter()
                    .filter(|(_, v)| !v.0.trim().is_empty())
                    .map(|(k, v)| (k.clone(), v.0.trim().to_string()))
                    .collect();
                match hit.choices[c].server(&hit.short_name(), &given) {
                    Ok((config, secrets)) => self.offer_server(config, secrets, tell),
                    Err(e) => {
                        *lock(&self.pending) = Some(Pending::Choice(hit, c));
                        return Err(e);
                    }
                }
            }
            Pending::Server(mut config, secrets) => {
                let old = config.clone();
                config.name = value("name").unwrap_or(config.name);
                let again = Pending::Server(old, secrets.clone());
                self.add(config, secrets, again, tell).await?;
            }
            Pending::Import(found) => {
                let mut config = found.config.clone();
                config.name = value("name").unwrap_or(config.name);
                self.add(config, secrets(), Pending::Import(found), tell)
                    .await?;
            }
            Pending::Agree(server) => {
                let (places, name, yes) =
                    (self.places.clone(), server.name.clone(), button == "yes");
                blocking(move || agree(&places, &name, yes)).await?;
                if yes {
                    self.servers.add(server.clone(), false);
                }
                let text = format!(
                    "{} {}",
                    server.name,
                    if yes { "is starting" } else { "stays off" }
                );
                self.done(Kind::Servers, text, tell).await?;
            }
            Pending::Client(name) => {
                let filled = |key: &str| value(key).filter(|v| !v.is_empty());
                let port = filled("port").map(|p| p.parse::<u16>()).transpose();
                let client = match (filled("id"), port) {
                    (Some(id), Ok(port)) => Ok(Client {
                        id,
                        secret: filled("secret"),
                        port,
                    }),
                    (None, _) => Err(anyhow!("the client id is needed. Nothing has changed")),
                    _ => Err(anyhow!(
                        "a port is a number up to 65535. Nothing has changed"
                    )),
                };
                let done = match client {
                    Ok(client) => self.sign_in(&name, Some(&client), tell).await,
                    Err(e) => Err(e),
                };
                if done.is_err() {
                    // The page stays, so that a value can be put right.
                    *lock(&self.pending) = Some(Pending::Client(name));
                }
                done?;
            }
            Pending::Keys(name) => {
                let all = secrets();
                ensure!(
                    all.iter().all(|(_, v)| !v.trim().is_empty()),
                    "every value is needed. Nothing has changed"
                );
                let data = self.places.data.clone();
                blocking(move || Access::open(&data)?.keep(&given(&all))).await?;
                self.servers.restart(&name);
                self.done(Kind::Servers, format!("{name} is starting"), tell)
                    .await?;
            }
        }
        Ok(())
    }

    async fn add(
        self: &Arc<Self>,
        config: ServerConfig,
        secrets: Vec<(String, String)>,
        again: Pending,
        tell: &Tell,
    ) -> Result<()> {
        let places = self.places.clone();
        match blocking(move || add_server(&places, config, &secrets)).await {
            Ok(there) => {
                let name = there.name.clone();
                self.servers.add(there, false);
                self.done(Kind::Servers, format!("{name} is starting"), tell)
                    .await
            }
            Err(e) => {
                *lock(&self.pending) = Some(again);
                Err(e)
            }
        }
    }
}

/// Whether signing in failed only because nobody has registered Rewind with the login service yet.
fn wants_client(e: &anyhow::Error) -> bool {
    let e = format!("{e:#}");
    e.contains("does not let programs register") || e.contains("also wants the secret")
}

fn client_sheet(id: &str, why: &str) -> Sheet {
    let field = |key: &str, title: &str, about: &str, secret| Field {
        key: key.into(),
        title: title.into(),
        about: about.into(),
        secret,
        ..Default::default()
    };
    Sheet {
        title: format!("Sign in to {id} with an app of your own"),
        text: vec![(Look::Plain, why.into())],
        fields: vec![
            field("id", "Client id", "What the service calls your app.", false),
            field(
                "secret",
                "Client secret",
                "Only if the service gave you one. It is kept with your keys.",
                true,
            ),
            field(
                "port",
                "Port",
                "The one in the address that you registered, http://127.0.0.1:<port>/callback.",
                false,
            ),
        ],
        buttons: vec![
            ("go".into(), "Sign in with the browser".into()),
            ("no".into(), "Do nothing".into()),
        ],
        ..Default::default()
    }
}

async fn blocking_markets(places: &Places) -> Result<usize> {
    let places = places.clone();
    blocking(move || Ok(shop(&places)?.markets()?.len())).await
}

/// The user's answer to a server in the config.
fn agree(places: &Places, name: &str, yes: bool) -> Result<()> {
    let (all, _) = own_servers()?;
    let server = all.iter().find(|s| s.name == name);
    let server = server.ok_or_else(|| anyhow!("there is no server {name} in your config"))?;
    mcp::record(&Trust::open(places), server, yes)
}

pub fn import(places: &Places) -> (Vec<Import>, Vec<String>) {
    let config = places.config.parent().unwrap_or(Path::new("/nowhere"));
    rw_plugins::mcp::find(&places.home, config, &places.project)
}

fn plugin_item(p: &rw_plugins::Info) -> Item {
    let version = p
        .version
        .as_ref()
        .map_or(String::new(), |v| format!(", {v}"));
    let mut facts = vec![format!("From {}", p.source)];
    if let Some(commit) = &p.commit {
        facts.push(format!("Commit {commit}"));
    }
    facts.push(match (p.hooks, p.servers.is_empty()) {
        (false, true) => "It may run nothing by itself.".into(),
        (true, true) => "Its hooks may run.".into(),
        (hooks, false) => format!(
            "{}These servers may run: {}.",
            if hooks { "Its hooks may run. " } else { "" },
            p.servers.join(", ")
        ),
    });
    let deed = |a: &str, b: &str| (a.to_string(), b.to_string());
    let mut deeds = vec![];
    if p.on {
        deeds.push(deed(
            "look",
            "Look at what it brings, and change what may run",
        ));
        deeds.push(deed("off", "Switch it off"));
    } else {
        // The page comes first here too: nothing is switched on unseen.
        deeds.push(deed("look", "Look at what it brings, and switch it on"));
    }
    deeds.push(deed("update", "Look for a newer version"));
    deeds.push(deed("remove", "Remove it, with everything it has stored"));
    Item {
        id: p.name.clone(),
        name: p.name.clone(),
        state: format!("{}{version}", if p.on { "on" } else { "off" }),
        tone: if p.on { Mood::Good } else { Mood::Quiet },
        about: p.about.clone(),
        facts,
        deeds,
    }
}

fn listing(l: &rw_plugins::Listing) -> Item {
    let version = l
        .version
        .as_ref()
        .map_or(String::new(), |v| format!(" {v}"));
    Item {
        id: format!("{}@{}", l.name, l.market),
        name: l.name.clone(),
        state: format!("{}{version}", l.market),
        tone: if l.problem.is_some() {
            Mood::Bad
        } else {
            Mood::Quiet
        },
        about: l.about.clone(),
        facts: std::iter::once(format!("From {}", l.from))
            .chain(l.problem.iter().map(|p| format!("It cannot be added: {p}")))
            .collect(),
        deeds: match l.problem {
            Some(_) => vec![],
            None => vec![("add".into(), "Look at it, then add it".into())],
        },
    }
}

/// One line for each way to use it.
fn hit_items(n: usize, h: &Hit) -> impl Iterator<Item = Item> {
    h.choices.iter().enumerate().map(move |(c, choice)| {
        let mut facts = vec![format!("Version {}", h.version)];
        facts.extend(h.repository.iter().map(|r| format!("Its code is at {r}, it says")));
        facts.extend(h.deprecated.iter().map(|d| format!("Its publisher advises against it: {d}")));
        facts.extend(choice.problem.iter().map(|p| format!("It cannot be used that way: {p}")));
        facts.push("Anybody can publish in the registry. It proves who owns the name, not that a server is good.".into());
        Item {
            id: format!("hit:{n}:{c}"),
            name: h.name.clone(),
            state: choice.title.clone(),
            tone: match choice.problem.is_some() || h.deprecated.is_some() {
                true => Mood::Bad,
                false => Mood::Quiet,
            },
            about: h.about.clone(),
            facts,
            deeds: match choice.problem {
                Some(_) => vec![],
                None => vec![("hit".into(), "Look at it, then add it".into())],
            },
        }
    })
}

fn server_item(
    s: &ServerConfig,
    agreed: Option<bool>,
    health: Option<&Health>,
    signed: bool,
    plugin: bool,
) -> Item {
    let deed = |a: &str, b: &str| (a.to_string(), b.to_string());
    let mut deeds = vec![];
    let mut facts = vec![shown(s).what];
    let (state, tone) = match (agreed, health) {
        (None, _) => {
            deeds.push(deed("allow", "Look at it, and let it start"));
            ("waits for your yes".into(), Mood::Wants)
        }
        (Some(false), _) => {
            deeds.push(deed("allow", "Look at it, and let it start"));
            ("off".into(), Mood::Quiet)
        }
        (_, None) => ("off".into(), Mood::Quiet),
        (_, Some(h)) => {
            facts.extend(h.notes.iter().map(|n| format!("Note: {n}")));
            match &h.state {
                Doing::Starting => ("starting".into(), Mood::Quiet),
                Doing::Ready => {
                    if !h.tools.is_empty() {
                        facts.push(format!("Tools: {}", h.tools.join(", ")));
                    }
                    let n = h.tools.len();
                    let s = if n == 1 { "" } else { "s" };
                    (format!("ready, {n} tool{s}"), Mood::Good)
                }
                Doing::SignIn { again } => {
                    deeds.push(deed("login", "Sign in with your browser"));
                    let words = if *again {
                        "your login has ended"
                    } else {
                        "wants you to sign in"
                    };
                    (words.into(), Mood::Wants)
                }
                Doing::Missing(names) => {
                    deeds.push(deed("key", &format!("Give it {}", names.join(" and "))));
                    (format!("needs {}", names.join(" and ")), Mood::Wants)
                }
                Doing::Failed(why) => {
                    facts.push(why.clone());
                    ("does not work".into(), Mood::Bad)
                }
                Doing::Stopped => ("stopped".into(), Mood::Quiet),
            }
        }
    };
    if health.is_some() && agreed == Some(true) {
        deeds.push(deed("restart", "Start it again"));
        if signed {
            facts.push("You are signed in.".into());
            deeds.push(deed("logout", "Sign out"));
        }
        if !plugin {
            deeds.push(deed("deny", "Switch it off"));
        }
    }
    if plugin {
        facts.push("It belongs to a plugin. What that may run is decided there.".into());
    } else {
        deeds.push(deed("delete", "Take it out of your config"));
    }
    Item {
        id: s.name.clone(),
        name: s.name.clone(),
        state,
        tone,
        about: shown(s).what,
        facts,
        deeds,
    }
}

/// A sheet as plain lines, for a terminal without the interface.
pub fn plain(sheet: &Sheet) -> String {
    let mut out = format!("{}\n", sheet.title);
    let mut add = |list: &[(Look, String)], indent: &str| {
        for (_, text) in list {
            for l in text.split('\n') {
                out.push_str(&format!("{indent}{l}\n"));
            }
        }
    };
    add(&sheet.text, "");
    for m in &sheet.marks {
        add(&[(Look::Head, m.title.clone())], "\n  ");
        add(&m.text, "    ");
    }
    if !sheet.after.is_empty() {
        add(&[(Look::Plain, String::new())], "");
    }
    add(&sheet.after, "");
    clean(&out)
}
