//! Looking at plugins, adding them, and what is active.
//!
//! Two steps, always: [`Shop::look`] or [`Shop::update`] fetches into memory and gives an [`Offer`] with a page to show.
//! [`Shop::accept`] writes exactly that offer, with the user's answers. In between nothing is installed, and nothing of
//! a plugin runs in either. What is installed lies in a folder named by its content; [`Shop::active`] compares the
//! content again, and a plugin whose files have changed is off until the user has looked at it.

use crate::disk::{self, Temp};
use crate::git::Repo;
use crate::home::{self, Vars};
use crate::manifest::{self, Plugin};
use crate::market::{self, Catalog, Listing, Place};
use crate::mcp::grant;
use crate::page::{self, Page};
use crate::source::{GitAt, Source};
use crate::text::{cut, good_name, line, visible};
use crate::tree::{self, Index, Tree};
use anyhow::{Context, Result, anyhow, bail, ensure};
use rw_ext::{Ext, Places, Trust};
use rw_llm::keys::Keys;
use rw_mcp::ServerConfig;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const MAX_STATE: u64 = 32 << 20;
const MAX_DIFF: usize = 200_000;
/// Other sessions may still use the version before this one.
const KEEP_OLD: Duration = Duration::from_secs(24 * 3600);

/// Where plugins and what the user said about them are kept.
#[derive(Clone, Debug)]
pub struct Shop {
    root: PathBuf,
    keys: Keys,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct State {
    version: u32,
    #[serde(default)]
    markets: BTreeMap<String, Market>,
    #[serde(default)]
    plugins: BTreeMap<String, Installed>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Market {
    source: Source,
    /// The folder of the repository below `markets`, and its commit. None for a marketplace in a folder.
    #[serde(default)]
    repo: Option<(String, String)>,
    at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Installed {
    source: Source,
    commit: Option<String>,
    version: Option<String>,
    about: String,
    /// Of the files the user agreed to.
    hash: String,
    /// The folder with the parts for `rw-ext`, which depends on the answers.
    home: String,
    /// What the marketplace says about it, which can bring parts of its own.
    entry: Option<Value>,
    at_root: bool,
    on: bool,
    hooks: bool,
    servers: BTreeSet<String>,
    settings: BTreeMap<String, String>,
    secrets: Vec<String>,
    at: u64,
}

/// A plugin that is installed, for a list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    pub name: String,
    pub version: Option<String>,
    pub about: String,
    pub source: Source,
    pub commit: Option<String>,
    pub on: bool,
    /// The user has agreed to its hooks.
    pub hooks: bool,
    /// The servers the user has agreed to.
    pub servers: Vec<String>,
    /// Milliseconds since the Unix epoch.
    pub at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarketInfo {
    pub name: String,
    pub source: Source,
    pub commit: Option<String>,
    pub about: String,
    pub plugins: usize,
}

/// What the user answered to a page. The default is no to everything that runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Yes {
    /// Switch it on now.
    pub on: bool,
    pub hooks: bool,
    /// Names of servers, from [`page::Program::server`].
    pub servers: Vec<String>,
    /// Answers to [`Page::settings`], secret ones too.
    pub settings: BTreeMap<String, String>,
}

/// A plugin that was fetched but not installed. Its content cannot change any more.
#[derive(Debug)]
pub struct Offer {
    page: Page,
    plugin: Plugin,
    tree: Tree,
    source: Source,
    entry: Option<Value>,
    at_root: bool,
    before: Option<Before>,
}

#[derive(Debug)]
struct Before {
    installed: Installed,
    page: Option<Page>,
    tree: Tree,
}

/// What is switched on, ready to be used.
#[derive(Clone, Debug, Default)]
pub struct Active {
    /// Name of each plugin and the home folder it is read from, for [`rw_ext::Packs::set`].
    pub packs: Vec<(String, PathBuf)>,
    /// Servers the user has agreed to. They need no other question.
    pub servers: Vec<ServerConfig>,
    /// Folders to show read-only in the sandbox, for the scripts of skills and hooks.
    pub expose: Vec<PathBuf>,
    /// Full name such as `plugin:audit`, and the file. Those of one plugin are in one folder, with nothing else in it.
    pub workflows: Vec<(String, PathBuf)>,
    pub themes: Vec<(String, PathBuf)>,
    /// Plugins that are not active although they are on, and why. Safe to print.
    pub warnings: Vec<String>,
}

/// Where the files of a plugin are, and what is known about it already.
struct Found {
    index: Index,
    sub: String,
    commit: Option<String>,
    entry: Option<Value>,
    at_root: bool,
    usual: String,
    /// For the page.
    from: String,
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(work).await?
}

impl Shop {
    /// `data` is Rewind's data folder, as in [`Places::data`]. Nothing is read yet.
    pub fn open(data: &Path) -> Result<Shop> {
        Ok(Shop::with_keys(data, Keys::open()?))
    }

    pub fn with_keys(data: &Path, keys: Keys) -> Shop {
        Shop {
            root: data.join("plugins"),
            keys,
        }
    }

    // ------------------------------------------------------------ state

    fn load(&self) -> Result<State> {
        let file = self.root.join("plugins.json");
        let Some(text) = disk::read(&file, MAX_STATE)? else {
            return Ok(State {
                version: 1,
                ..Default::default()
            });
        };
        let state: State = serde_json::from_str(&text).with_context(|| {
            format!(
                "{} is damaged; move it away and add your plugins again",
                file.display()
            )
        })?;
        ensure!(
            state.version == 1,
            "{} is from a newer Rewind",
            file.display()
        );
        Ok(state)
    }

    fn change<T>(&self, change: impl FnOnce(&mut State) -> Result<T>) -> Result<T> {
        let _lock = disk::lock(&self.root.join("plugins.lock"))?;
        let mut state = self.load()?;
        let out = change(&mut state)?;
        let text = serde_json::to_vec_pretty(&state)?;
        disk::replace(&self.root.join("plugins.json"), &text)?;
        Ok(out)
    }

    fn store(&self, name: &str) -> PathBuf {
        self.root.join("store").join(name)
    }

    fn files(&self, name: &str, hash: &str) -> PathBuf {
        self.store(name).join(&hash[..32]).join("files")
    }

    fn vars(
        &self,
        name: &str,
        hash: &str,
        settings: &BTreeMap<String, String>,
        secrets: &[String],
    ) -> Vars {
        let text = |p: PathBuf| p.to_string_lossy().into_owned();
        Vars {
            root: text(self.files(name, hash)),
            data: text(self.root.join("data").join(name)),
            settings: settings.clone(),
            secrets: secrets.to_vec(),
        }
    }

    // ------------------------------------------------------------ looking

    /// Fetches a plugin and makes its page. Installs nothing. Dropping the future stops the download.
    pub async fn look(&self, source: &Source) -> Result<Offer> {
        let mut found = match source {
            Source::Market { plugin, market } => self.in_market(plugin, market).await?,
            Source::Folder(path) => {
                let root = path.clone();
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                Found {
                    index: blocking(move || Index::folder(&root)).await?,
                    sub: String::new(),
                    commit: None,
                    entry: None,
                    at_root: false,
                    usual: name.into_owned(),
                    from: source.to_string(),
                }
            }
            Source::Git(at) => self.fetch(at).await?,
        };
        if found.entry.is_none() && found.sub.is_empty() {
            self.not_a_market(&found).await?;
        }
        let (tree, left_out) = found.index.take(&found.sub).await?;
        let entry = found.entry.take();
        let (this, source, state) = (self.clone(), source.clone(), self.load()?);
        let (commit, at_root, usual, from) = (found.commit, found.at_root, found.usual, found.from);
        blocking(move || {
            let plugin = manifest::read(&tree, entry.as_ref(), at_root, &usual)?;
            let mut page = this.page(&plugin, &tree)?;
            page.source = from;
            page.commit = commit;
            page.left_out.extend(left_out);
            ensure!(
                !matches!(
                    plugin.name.to_ascii_lowercase().as_str(),
                    "user" | "project" | "rewind"
                ),
                "{} is a name that Rewind uses itself, so it cannot be a plugin",
                plugin.name
            );
            this.compare_names(&mut page, &source);
            let mut others = state.plugins.iter();
            let same = others.find(|(n, _)| n.eq_ignore_ascii_case(&plugin.name));
            if let Some((name, there)) = same.filter(|(_, p)| p.source != source) {
                page.warnings.push(format!(
                    "You already have a plugin {name}, from {}. Remove it first, if you want this one.",
                    there.source
                ));
            }
            let before = match state.plugins.get(&plugin.name) {
                Some(old) if old.source == source => Some(this.before(&plugin.name, old)),
                _ => None,
            };
            Ok(Offer {
                page,
                plugin,
                tree,
                source,
                entry,
                at_root,
                before,
            })
        })
        .await
    }

    /// The page and answers of an installed plugin, to change the answers.
    pub fn review(&self, name: &str) -> Result<Offer> {
        let state = self.load()?;
        let old = state.plugins.get(name).with_context(|| missing(name))?;
        let before = self.before(name, old);
        let tree = disk::read_tree(&self.files(name, &old.hash))
            .context("its files are damaged; add it again")?;
        let plugin = manifest::read(&tree, old.entry.as_ref(), old.at_root, name)?;
        let mut page = self.page(&plugin, &tree)?;
        page.source = old.source.to_string();
        page.commit = old.commit.clone();
        Ok(Offer {
            page,
            plugin,
            tree,
            source: old.source.clone(),
            entry: old.entry.clone(),
            at_root: old.at_root,
            before: Some(before),
        })
    }

    /// Looks for a newer version where the plugin came from. None when there is none.
    pub async fn update(&self, name: &str) -> Result<Option<Offer>> {
        let state = self.load()?;
        let old = state.plugins.get(name).with_context(|| missing(name))?;
        if let Source::Market { market, .. } = &old.source {
            self.update_market(market).await?;
        }
        let offer = self.look(&old.source).await?;
        ensure!(
            offer.page.name == name,
            "the plugin now calls itself {}. Remove {name} and add the other one, if you want it",
            offer.page.name
        );
        Ok((offer.page.hash != old.hash || offer.entry != old.entry).then_some(offer))
    }

    async fn fetch(&self, at: &GitAt) -> Result<Found> {
        let repo = Repo::fetch(at, &self.root.join("tmp")).await;
        let repo = repo.with_context(|| format!("cannot get {at}"))?;
        Ok(Found {
            commit: Some(repo.commit.clone()),
            index: Index::repo(repo).await?,
            sub: at.sub.clone(),
            entry: None,
            at_root: false,
            usual: at.name(),
            from: at.to_string(),
        })
    }

    async fn in_market(&self, plugin: &str, market: &str) -> Result<Found> {
        let state = self.load()?;
        let known = state.markets.get(market).with_context(|| {
            format!("there is no marketplace {market}. Add it first, by its folder or git address")
        })?;
        let catalog = self.catalog(market, known)?;
        let entry = catalog.entries.iter().find(|e| e.name == plugin);
        let entry = entry.with_context(|| format!("{market} has no plugin {plugin}"))?;
        let place = entry.place.clone();
        let place = place.map_err(|e| anyhow!("{plugin} cannot be added: {e}"))?;
        let mut found = match place {
            Place::Git(at) => {
                let mut found = self.fetch(&at).await?;
                found.from = format!("{at}, as listed by {market}");
                found
            }
            Place::Inside(sub) => {
                let (index, commit) = self.market_files(known).await?;
                Found {
                    index,
                    at_root: sub.is_empty(),
                    sub,
                    commit,
                    entry: None,
                    usual: String::new(),
                    from: format!("the marketplace {market}, {}", known.source),
                }
            }
        };
        found.usual = plugin.into();
        found.entry = Some(market::matters(&entry.raw));
        Ok(found)
    }

    async fn not_a_market(&self, found: &Found) -> Result<()> {
        let plugins = [
            ".rewind-plugin/plugin.json",
            ".claude-plugin/plugin.json",
            "plugin.json",
        ];
        let has = |files: &[&str]| files.iter().any(|f| found.index.has(f));
        ensure!(
            !has(&market::FILES) || has(&plugins),
            "this is a marketplace, not a plugin. Add it as a marketplace, then choose from its plugins"
        );
        Ok(())
    }

    /// Loads the parts the way they will be loaded, from a folder that is gone afterwards.
    fn page(&self, plugin: &Plugin, tree: &Tree) -> Result<Page> {
        let hash = tree::hash(tree);
        let vars = self.vars(&plugin.name, &hash, &BTreeMap::new(), &[]);
        let (home, notes) = home::build(plugin, tree, &vars, true)?;
        let temp = Temp::new(&self.root.join("tmp"))?;
        for (path, data) in [("project", &Tree::new()), ("home", &home)] {
            disk::write_tree(&temp.0.join(path), data)?;
        }
        let ext = load(
            &temp.0.join("home"),
            &temp.0.join("project"),
            &temp.0.join("data"),
        )?;
        let mut page = page::make(plugin, tree, &ext, &vars);
        page.left_out.extend(notes);
        let place = temp.0.to_string_lossy().into_owned();
        let clean = |w: &String| w.replace(&format!("{place}/home/.claude/"), "");
        page.left_out.extend(ext.warnings.iter().map(clean));
        Ok(page)
    }

    /// Names that promise something they are not.
    fn compare_names(&self, page: &mut Page, source: &Source) {
        if let Source::Market { plugin, market } = source
            && *plugin != page.name
        {
            page.warnings.push(format!(
                "{market} lists it as {plugin}, but it calls itself {}.",
                page.name
            ));
        }
        let name = page.name.to_ascii_lowercase();
        let shown = page.display.to_lowercase();
        for (word, owner) in [
            ("anthropic", "anthropics"),
            ("claude", "anthropics"),
            ("openai", "openai"),
            ("google", "google"),
            ("microsoft", "microsoft"),
            ("official", ""),
            ("rewind", ""),
        ] {
            let theirs = !owner.is_empty() && market::owned_by(source, owner);
            if (name.contains(word) || shown.contains(word)) && !theirs {
                page.warnings.push(format!(
                    "Its name has \"{word}\" in it. That says nothing about who made it; it comes from {}.",
                    page.source
                ));
            }
        }
    }

    fn before(&self, name: &str, old: &Installed) -> Before {
        let tree = disk::read_tree(&self.files(name, &old.hash)).unwrap_or_default();
        let plugin = manifest::read(&tree, old.entry.as_ref(), old.at_root, name).ok();
        Before {
            installed: old.clone(),
            page: plugin.and_then(|p| self.page(&p, &tree).ok()),
            tree,
        }
    }

    // ------------------------------------------------------------ answers

    /// Installs what was offered, with these answers. Reads and writes files, so call it where blocking is fine.
    /// `places` are those of the session. Returns what the user should know.
    pub fn accept(&self, offer: &Offer, yes: &Yes, places: &Places) -> Result<Vec<String>> {
        let p = &offer.plugin;
        let name = &p.name;
        let hash = &offer.page.hash;
        ensure!(
            tree::hash(&offer.tree) == *hash,
            "internal error: the offer has changed"
        );
        for server in &yes.servers {
            ensure!(
                p.servers.iter().any(|s| s.name == *server),
                "it has no server {}",
                line(server, 80)
            );
        }
        let mut old = offer.before.as_ref().map(|b| b.installed.clone());
        let (settings, secrets) = self.settings(p, yes, old.as_ref())?;
        let vars = self.vars(name, hash, &settings, &secrets.known);
        for server in p.servers.iter().filter(|s| yes.servers.contains(&s.name)) {
            vars.server(name, server, &places.project)?;
        }
        let (parts, mut notes) = home::build(p, &offer.tree, &vars, yes.hooks)?;
        // Said on the page already.
        notes.clear();
        let home = tree::hash(&parts)[..32].to_string();

        let _lock = disk::lock(&self.root.join("store.lock"))?;
        let dir = self
            .files(name, hash)
            .parent()
            .map(Path::to_path_buf)
            .context("no folder")?;
        self.put(&dir, "files", hash, &offer.tree)?;
        self.put(&dir, &format!("home-{home}"), &tree::hash(&parts), &parts)?;
        disk::folder(Path::new(&vars.data))?;
        for (key, value) in &secrets.new {
            self.keys.store(&home::secret(name, key), value)?;
        }
        if yes.hooks {
            // `rw-ext` asks about every hook of a file like this one. The user has just answered.
            let project = &places.project;
            let ext = load(&dir.join(format!("home-{home}")), project, &places.data)?;
            let trust = Trust::open(&ext.places);
            for approval in ext
                .hooks
                .list()
                .iter()
                .filter_map(|h| h.approval(&ext.places))
            {
                trust.record(&approval, true)?;
            }
        }
        self.change(|state| {
            let same = state
                .plugins
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name));
            if let Some((other, there)) = same {
                ensure!(
                    other == name && there.source == offer.source,
                    "there is a plugin {other} already, from {}. Remove it first",
                    there.source
                );
                // Another session may have updated it meanwhile, but never to something the user did not agree to.
                old.get_or_insert_with(|| there.clone());
            }
            let installed = Installed {
                source: offer.source.clone(),
                commit: offer.page.commit.clone(),
                version: p.version.clone(),
                about: cut(&p.about, 300),
                hash: hash.clone(),
                home,
                entry: offer.entry.clone(),
                at_root: offer.at_root,
                on: yes.on,
                hooks: yes.hooks,
                servers: yes.servers.iter().cloned().collect(),
                settings,
                secrets: secrets.known,
                at: rw_core::now_ms(),
            };
            state.plugins.insert(name.clone(), installed);
            Ok(())
        })?;
        self.tidy(name, hash);
        if yes.on && offer.page.has_hooks() && !yes.hooks {
            notes.push("Its hooks are off.".into());
        }
        let off = p.servers.iter().filter(|s| !yes.servers.contains(&s.name));
        let off: Vec<String> = off.map(|s| s.name.clone()).collect();
        if yes.on && !off.is_empty() {
            notes.push(format!("These servers are off: {}.", off.join(", ")));
        }
        Ok(notes)
    }

    /// Writes a folder in one step, or checks that it is there as it should be.
    fn put(&self, dir: &Path, name: &str, hash: &str, tree: &Tree) -> Result<()> {
        let to = dir.join(name);
        if to.symlink_metadata().is_ok() {
            if disk::read_tree(&to).is_ok_and(|t| tree::hash(&t) == hash) {
                return Ok(());
            }
            disk::remove(&to)?;
        }
        disk::folder(dir)?;
        let temp = Temp::new(&self.root.join("tmp"))?;
        let new = temp.0.join("new");
        disk::write_tree(&new, tree)?;
        std::fs::rename(&new, &to).with_context(|| format!("cannot write {}", to.display()))?;
        disk::seal(&to);
        Ok(())
    }

    fn settings(
        &self,
        p: &Plugin,
        yes: &Yes,
        old: Option<&Installed>,
    ) -> Result<(BTreeMap<String, String>, Secrets)> {
        let mut plain = BTreeMap::new();
        let mut secrets = Secrets::default();
        for s in &p.settings {
            let given = yes
                .settings
                .get(&s.key)
                .map(|v| v.trim())
                .filter(|v| !v.is_empty());
            if let Some(value) = given {
                ensure!(
                    value.len() <= 4000
                        && !value.chars().any(char::is_control)
                        && !value.contains("${"),
                    "the value for {} has odd characters in it",
                    s.title
                );
                ensure!(
                    s.choices.is_empty() || s.choices.iter().any(|c| c == value),
                    "{} must be one of: {}",
                    s.title,
                    s.choices.join(", ")
                );
            }
            if s.secret {
                let had = old.is_some_and(|o| o.secrets.contains(&s.key));
                match given {
                    Some(value) => secrets.new.push((s.key.clone(), value.into())),
                    None if had => {}
                    None if s.required && yes.on => bail!("it needs a value for {}", s.title),
                    None => continue,
                }
                secrets.known.push(s.key.clone());
                continue;
            }
            let had = old.and_then(|o| o.settings.get(&s.key));
            let value = given.or(had.map(String::as_str)).or(s.default.as_deref());
            match value {
                Some(value) => {
                    plain.insert(s.key.clone(), value.to_string());
                }
                None if s.required && yes.on => bail!("it needs a value for {}", s.title),
                None => {
                    plain.insert(s.key.clone(), String::new());
                }
            }
        }
        Ok((plain, secrets))
    }

    /// Removes versions that nobody uses any more.
    fn tidy(&self, name: &str, now: &str) {
        let entries = std::fs::read_dir(self.store(name))
            .into_iter()
            .flatten()
            .flatten();
        for entry in entries.filter(|e| e.file_name().to_string_lossy() != now[..32]) {
            let age = entry.metadata().and_then(|m| m.modified()).ok();
            let age = age.and_then(|t| SystemTime::now().duration_since(t).ok());
            if age.is_some_and(|a| a > KEEP_OLD) {
                let _ = disk::remove(&entry.path());
            }
        }
        // What a crash left behind.
        for entry in std::fs::read_dir(self.root.join("tmp"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let age = entry.metadata().and_then(|m| m.modified()).ok();
            let age = age.and_then(|t| SystemTime::now().duration_since(t).ok());
            if age.is_some_and(|a| a > KEEP_OLD) {
                let _ = disk::remove(&entry.path());
            }
        }
    }

    // ------------------------------------------------------------ what is there

    pub fn list(&self) -> Result<Vec<Info>> {
        let state = self.load()?;
        let info = |(name, i): (String, Installed)| Info {
            name,
            version: i.version,
            about: i.about,
            source: i.source,
            commit: i.commit,
            on: i.on,
            hooks: i.hooks,
            servers: i.servers.into_iter().collect(),
            at: i.at,
        };
        Ok(state.plugins.into_iter().map(info).collect())
    }

    /// Switches a plugin on or off. What the user agreed to stays as it was.
    pub fn switch(&self, name: &str, on: bool) -> Result<()> {
        self.change(|state| {
            let plugin = state.plugins.get_mut(name).with_context(|| missing(name))?;
            plugin.on = on;
            Ok(())
        })
    }

    /// Removes a plugin with everything it has stored, its secrets included.
    pub fn remove(&self, name: &str) -> Result<()> {
        let _lock = disk::lock(&self.root.join("store.lock"))?;
        let gone =
            self.change(|state| state.plugins.remove(name).with_context(|| missing(name)))?;
        for key in &gone.secrets {
            self.keys.remove(&home::secret(name, key))?;
        }
        disk::remove(&self.store(name))?;
        disk::remove(&self.root.join("data").join(name))
    }

    /// Everything that is switched on, for a session in `project`. Reads and checks the files of these plugins, a few
    /// milliseconds for each, so call it away from the interface. One that is broken does not keep the others away.
    pub fn active(&self, project: &Path) -> Active {
        let mut out = Active::default();
        let state = match self.load() {
            Ok(s) => s,
            Err(e) => {
                out.warnings.push(format!("No plugin is active: {e:#}"));
                return out;
            }
        };
        for (name, plugin) in state.plugins.iter().filter(|(_, p)| p.on) {
            if let Err(e) = self.activate(name, plugin, project, &mut out) {
                out.warnings
                    .push(format!("The plugin {name} is not active: {e:#}"));
            }
        }
        out
    }

    fn activate(&self, name: &str, i: &Installed, project: &Path, out: &mut Active) -> Result<()> {
        ensure!(
            good_name(name) && i.hash.len() == 64 && i.home.len() == 32,
            "its record is damaged"
        );
        let files = self.files(name, &i.hash);
        let home = files.with_file_name(format!("home-{}", i.home));
        let changed = "its files are not the ones you agreed to. Look at it again with /plugins";
        let tree = disk::read_tree(&files).context(changed)?;
        ensure!(tree::hash(&tree) == i.hash, changed);
        let parts = disk::read_tree(&home).context(changed)?;
        ensure!(tree::hash(&parts)[..32] == i.home, changed);
        let p = manifest::read(&tree, i.entry.as_ref(), i.at_root, name)?;
        ensure!(p.name == name, "its record is damaged");
        let vars = self.vars(name, &i.hash, &i.settings, &i.secrets);
        for server in p
            .servers
            .iter()
            .filter(|s| i.servers.contains(&s.name) && !s.disabled)
        {
            let config = vars.server(name, server, project)?;
            // The page has shown that it gets them.
            grant(&config);
            out.servers.push(config);
        }
        let named = |path: &String| {
            let last = path.rsplit('/').next().unwrap_or(path);
            let stem = last.rsplit_once('.').map_or(last, |(stem, _)| stem);
            (format!("{name}:{stem}"), files.join(path))
        };
        for path in parts.keys() {
            if let Some(file) = path.strip_prefix(home::WORKFLOWS) {
                let stem = file.trim_start_matches('/');
                let stem = stem.rsplit_once('.').map_or(stem, |(stem, _)| stem);
                out.workflows
                    .push((format!("{name}:{stem}"), home.join(path)));
            }
        }
        out.themes.extend(p.themes.iter().map(named));
        if !parts.is_empty() {
            out.packs.push((name.into(), home.clone()));
            out.expose.push(files);
            out.expose.push(home);
        }
        Ok(())
    }

    // ------------------------------------------------------------ marketplaces

    /// Adds a marketplace, or gets the present state of one. Its plugins are only listed; none is added.
    pub async fn add_market(&self, source: &Source) -> Result<MarketInfo> {
        self.fetch_market(source, None).await
    }

    pub async fn update_market(&self, name: &str) -> Result<MarketInfo> {
        let state = self.load()?;
        let market = state.markets.get(name);
        let market =
            market.with_context(|| format!("there is no marketplace {}", line(name, 80)))?;
        self.fetch_market(&market.source, Some(name)).await
    }

    async fn fetch_market(&self, source: &Source, known: Option<&str>) -> Result<MarketInfo> {
        let repo = match source {
            Source::Market { .. } => bail!("a marketplace is a folder or a git address"),
            Source::Folder(_) => None,
            Source::Git(at) => {
                let repo = Repo::fetch(at, &self.root.join("tmp")).await;
                Some(repo.with_context(|| format!("cannot get {at}"))?)
            }
        };
        let index = match (&repo, source) {
            (Some(repo), _) => Index::repo(repo.clone()).await?,
            (None, Source::Folder(path)) => {
                let path = path.clone();
                blocking(move || Index::folder(&path)).await?
            }
            _ => bail!("internal error: no files"),
        };
        let file = market::FILES.into_iter().find(|f| index.has(f));
        let file = file.context(
            "there is no marketplace here: it needs a .claude-plugin/marketplace.json. For a single plugin, add it directly",
        )?;
        let text = index.file(file).await?;
        let catalog = market::read(&text, source)?;
        let name = catalog.name.clone();
        ensure!(
            known.is_none_or(|k| k == name),
            "the marketplace now calls itself {name}. Remove the old one and add it again, if you want it"
        );
        let folder = self.root.join("markets");
        let kept = repo.as_ref().map(|r| r.keep(&folder)).transpose()?;
        let commit = repo.map(|r| r.commit);
        let entry = Market {
            source: source.clone(),
            repo: kept.zip(commit.clone()),
            at: rw_core::now_ms(),
        };
        let old = self.change(|state| {
            let same = state
                .markets
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(&name));
            if let Some((other, there)) = same {
                ensure!(
                    *other == name && there.source == *source,
                    "there is a marketplace {other} already, from {}. Remove it first",
                    there.source
                );
            }
            disk::replace(
                &self.root.join("markets").join(format!("{name}.json")),
                text.as_bytes(),
            )?;
            Ok(state.markets.insert(name.clone(), entry.clone()))
        });
        let old = old.inspect_err(|_| self.drop_repo(&entry))?;
        if let Some(old) = old {
            self.drop_repo(&old);
        }
        Ok(MarketInfo {
            name,
            source: source.clone(),
            commit,
            about: catalog.about,
            plugins: catalog.entries.len(),
        })
    }

    fn drop_repo(&self, market: &Market) {
        if let Some((dir, _)) = &market.repo
            && good_name(dir)
        {
            let _ = disk::remove(&self.root.join("markets").join(dir));
        }
    }

    pub fn markets(&self) -> Result<Vec<MarketInfo>> {
        let state = self.load()?;
        let info = |(name, m): (&String, &Market)| {
            let catalog = self.catalog(name, m).ok();
            MarketInfo {
                name: name.clone(),
                source: m.source.clone(),
                commit: m.repo.as_ref().map(|r| r.1.clone()),
                about: catalog
                    .as_ref()
                    .map(|c| c.about.clone())
                    .unwrap_or_default(),
                plugins: catalog.map_or(0, |c| c.entries.len()),
            }
        };
        Ok(state.markets.iter().map(info).collect())
    }

    /// Forgets a marketplace. Plugins that came from it stay, but can no longer be updated.
    pub fn remove_market(&self, name: &str) -> Result<()> {
        let gone = self.change(|state| {
            let gone = state.markets.remove(name);
            gone.with_context(|| format!("there is no marketplace {}", line(name, 80)))
        })?;
        self.drop_repo(&gone);
        let _ = std::fs::remove_file(self.root.join("markets").join(format!("{name}.json")));
        Ok(())
    }

    /// Plugins of all marketplaces in which every word is found. Contacts nobody.
    pub fn search(&self, words: &str) -> Result<Vec<Listing>> {
        let state = self.load()?;
        let words: Vec<String> = words.split_whitespace().map(str::to_lowercase).collect();
        let mut out = vec![];
        for (name, market) in &state.markets {
            // One that cannot be read does not hide the others; `markets` shows it with no plugins.
            let Ok(catalog) = self.catalog(name, market) else {
                continue;
            };
            for listing in catalog.listings() {
                let text = format!("{} {} {}", listing.name, listing.about, listing.category)
                    .to_lowercase();
                if words.iter().all(|w| text.contains(w)) {
                    out.push(listing);
                }
            }
        }
        // Best first: those that have it in their name.
        out.sort_by_cached_key(|l| {
            let name = l.name.to_lowercase();
            let hits = words.iter().filter(|w| name.contains(*w)).count();
            (std::cmp::Reverse(hits), name)
        });
        Ok(out)
    }

    fn catalog(&self, name: &str, market: &Market) -> Result<Catalog> {
        ensure!(good_name(name), "its record is damaged");
        let file = self.root.join("markets").join(format!("{name}.json"));
        let text = disk::read(&file, tree::MAX_FILE)?;
        market::read(
            &text.context("its list is gone; add the marketplace again")?,
            &market.source,
        )
    }

    async fn market_files(&self, market: &Market) -> Result<(Index, Option<String>)> {
        match (&market.repo, &market.source) {
            (Some((dir, commit)), _) => {
                ensure!(good_name(dir), "its record is damaged");
                let repo = Repo::at(&self.root.join("markets").join(dir), commit)?;
                Ok((Index::repo(repo).await?, Some(commit.clone())))
            }
            (None, Source::Folder(path)) => {
                let path = path.clone();
                Ok((blocking(move || Index::folder(&path)).await?, None))
            }
            _ => bail!("its files are gone; add the marketplace again"),
        }
    }
}

#[derive(Default)]
struct Secrets {
    new: Vec<(String, String)>,
    known: Vec<String>,
}

fn missing(name: &str) -> String {
    format!("there is no plugin {}", line(name, 80))
}

/// Reads one plugin's home folder and nothing of the user's.
fn load(home: &Path, project: &Path, data: &Path) -> Result<Ext> {
    let places = Places::new(project, home, home.join("no-config"), data)?;
    let mut ext = Ext::load(places);
    // The project's own files are not part of it.
    let own = home.canonicalize().unwrap_or_else(|_| home.into());
    ext.prompts.retain(|p| p.origin == rw_ext::Origin::User);
    ext.agents.retain(|a| a.origin == rw_ext::Origin::User);
    ext.warnings.retain(|w| w.contains(&*own.to_string_lossy()));
    Ok(ext)
}

// ---------------------------------------------------------------- offers

/// How one file differs from the version that is installed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileChange {
    Added,
    Changed,
    Removed,
}

impl Offer {
    pub fn page(&self) -> &Page {
        &self.page
    }

    /// Whether this version is installed already, so that only the answers can change.
    pub fn is_update(&self) -> bool {
        self.before
            .as_ref()
            .is_some_and(|b| b.installed.hash != self.page.hash)
    }

    /// The user's answers so far, as a start for the next ones. After a change of any file the hooks and servers are
    /// off in it: the user agreed to other content.
    pub fn answers(&self) -> Yes {
        let Some(before) = &self.before else {
            return Yes::default();
        };
        let old = &before.installed;
        let same = old.hash == self.page.hash && old.entry == self.entry;
        Yes {
            on: old.on,
            hooks: old.hooks && same,
            servers: old.servers.iter().filter(|_| same).cloned().collect(),
            settings: old.settings.clone(),
        }
    }

    /// Secret settings that have a value already. Leaving them empty in the answers keeps it.
    pub fn kept_secrets(&self) -> Vec<String> {
        self.before
            .as_ref()
            .map_or(vec![], |b| b.installed.secrets.clone())
    }

    /// Whether the commands of hooks and servers read the same as in the installed version. The programs they start may
    /// still have changed, so a yes is needed all the same.
    pub fn same_commands(&self) -> bool {
        let before = self.before.as_ref().and_then(|b| b.page.as_ref());
        before.is_some_and(|b| b.programs == self.page.programs)
    }

    /// The files that differ from the installed version.
    pub fn changes(&self) -> Vec<(String, FileChange)> {
        let empty = Tree::new();
        let old = self.before.as_ref().map_or(&empty, |b| &b.tree);
        let mut out = vec![];
        for (path, file) in &self.tree {
            match old.get(path) {
                None => out.push((path.clone(), FileChange::Added)),
                Some(f) if f != file => out.push((path.clone(), FileChange::Changed)),
                _ => {}
            }
        }
        let gone = old.keys().filter(|p| !self.tree.contains_key(*p));
        out.extend(gone.map(|p| (p.clone(), FileChange::Removed)));
        out.sort();
        out
    }

    /// What it brings that the installed version did not, and what is gone.
    pub fn news(&self) -> Vec<String> {
        let Some(old) = self.before.as_ref().and_then(|b| b.page.as_ref()) else {
            return vec![];
        };
        let mut out = vec![];
        for part in &self.page.parts {
            if !old
                .parts
                .iter()
                .any(|p| (p.kind, &p.name) == (part.kind, &part.name))
            {
                out.push(format!("new: {}", part.name));
            }
        }
        for part in &old.parts {
            if !self
                .page
                .parts
                .iter()
                .any(|p| (p.kind, &p.name) == (part.kind, &part.name))
            {
                out.push(format!("gone: {}", part.name));
            }
        }
        let shown = |p: &page::Program| format!("{}: {}", p.title, line(&p.what, 300));
        for program in self
            .page
            .programs
            .iter()
            .filter(|p| !old.programs.contains(p))
        {
            out.push(format!("new or changed: {}", shown(program)));
        }
        for program in old
            .programs
            .iter()
            .filter(|p| !self.page.programs.contains(p))
        {
            out.push(format!("no longer: {}", shown(program)));
        }
        for address in self
            .page
            .addresses
            .iter()
            .filter(|a| !old.addresses.contains(a))
        {
            out.push(format!("new address: {address}"));
        }
        out
    }

    /// The change of all text files as a unified diff, safe to print, cut when it is very long. For a new plugin these
    /// are all its files.
    pub fn diff(&self) -> String {
        let empty = Tree::new();
        let old = self.before.as_ref().map_or(&empty, |b| &b.tree);
        let mut out = String::new();
        for (path, _) in self.changes() {
            if out.len() > MAX_DIFF {
                out.push_str("\nThere is more, which is not shown.\n");
                break;
            }
            let side = |tree: &Tree| match tree.get(&path) {
                Some(f) if f.data.contains(&0) || f.data.len() > MAX_DIFF => {
                    let kind = if f.data.contains(&0) {
                        "not text"
                    } else {
                        "long"
                    };
                    format!(
                        "[{kind}, {} bytes, {}]\n",
                        f.data.len(),
                        &blake3::hash(&f.data).to_hex()[..16]
                    )
                }
                Some(f) => visible(&String::from_utf8_lossy(&f.data)),
                None => String::new(),
            };
            let (before, after) = (side(old), side(&self.tree));
            let runs = |tree: &Tree| tree.get(&path).map(|f| f.exec);
            if before == after && runs(old) != runs(&self.tree) {
                let _ = writeln!(
                    out,
                    "{path} can {} be run",
                    if runs(&self.tree) == Some(true) {
                        "now"
                    } else {
                        "no longer"
                    }
                );
                continue;
            }
            let diff = similar::TextDiff::configure()
                .timeout(Duration::from_millis(200))
                .diff_lines(&before, &after);
            let _ = write!(
                out,
                "{}",
                diff.unified_diff()
                    .header(&format!("a/{path}"), &format!("b/{path}"))
            );
        }
        out
    }
}

impl PartialOrd for FileChange {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for FileChange {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (*self as u8).cmp(&(*other as u8))
    }
}
