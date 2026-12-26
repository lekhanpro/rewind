//! Accounts and models, as `/connect` and `/model` in the interface and `rewind connect` need them. What a provider allows
//! and costs is in `rw_connect`; this puts it into words and lists, and does what the user asks for.

use crate::{
    accounts,
    config::{self, Provider as Server, Settings},
    interface::{chats, choice},
    models,
    setup::tilde,
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use rw_connect::{
    Account as Person, Connect, LocalServer, LoginWith, Problem, Provider, SignedOut, State,
    WELCOME, Way,
    catalogue::{CHATGPT, DATA_UNKNOWN, OLLAMA, OPENROUTER, OWN, PRICES_CHANGE},
    provider,
};
use rw_core::CancellationToken;
use rw_llm::{Config, keys};
use rw_tui::connect::{self as ui, Account, Answer, Ask, Model, Tell};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[derive(Clone)]
pub struct Hub(Arc<Inner>);

struct Inner {
    settings: Settings,
    connect: Connect,
    /// Servers on this machine, or where `OLLAMA_HOST` leads, that answered the last time.
    near: Mutex<Vec<LocalServer>>,
    /// The address and key that were not sent, because the way there is not encrypted.
    held_back: Mutex<Option<(String, String)>>,
    accounts: Mutex<Vec<Account>>,
    /// What runs now, and can be stopped: a sign-in, a test or a download.
    work: Mutex<Option<CancellationToken>>,
    paste: Mutex<Option<rw_connect::Paste>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a finished sign-in, key or address gave.
pub struct Gained {
    /// For people.
    pub said: String,
    /// Goes before the names of its models.
    pub id: String,
}

impl Hub {
    /// Reads and contacts nothing yet.
    pub fn new(settings: Settings) -> Result<Self> {
        Ok(Self(Arc::new(Inner {
            settings,
            connect: accounts::connect()?,
            near: Mutex::default(),
            held_back: Mutex::default(),
            accounts: Mutex::default(),
            work: Mutex::default(),
            paste: Mutex::default(),
        })))
    }

    pub fn connect(&self) -> &Connect {
        &self.0.connect
    }

    // ------------------------------------------------------------ what there is

    /// Every provider and server, as far as this is known without asking anybody.
    pub fn accounts(&self) -> Result<Vec<Account>> {
        let status = self.0.connect.status()?;
        let mut all: Vec<_> = status
            .iter()
            .filter(|s| s.provider.id != rw_connect::catalogue::LOCAL)
            .map(|s| account(s.provider, &s.state))
            .collect();
        let near = lock(&self.0.near);
        for a in &mut all {
            if a.id == OLLAMA && !near.iter().any(|s| accounts::local_id(s) == OLLAMA) {
                a.note = "not running here; get it at ollama.com".into();
            }
        }
        for server in near.iter() {
            let n = server.models.len();
            let models = format!("{n} model{}", if n == 1 { "" } else { "s" });
            let note = match server.here() {
                true => format!("running here, {models}"),
                false => format!("at {}, {models}", server.host()),
            };
            let facts = vec![match server.here() {
                true => (
                    "Costs".to_string(),
                    "Nothing: the model runs on this machine, and nothing leaves it.".to_string(),
                ),
                false => ("Content".into(), server.privacy(&Default::default())),
            }];
            let id = accounts::local_id(server);
            match all.iter_mut().find(|a| a.id == id) {
                Some(a) => {
                    (a.on, a.note) = (true, note);
                    if !server.here() {
                        a.facts = facts;
                    }
                }
                None => all.insert(
                    0,
                    Account {
                        id,
                        name: server.program.name().into(),
                        on: true,
                        note,
                        ways: vec![],
                        facts,
                        ..Account::default()
                    },
                ),
            }
        }
        for (name, server) in self.own() {
            // It was found by itself as well.
            if all.iter().any(|a| a.id == name && a.on) {
                continue;
            }
            all.push(Account {
                name: if name.is_empty() {
                    "Your server".into()
                } else {
                    name.clone()
                },
                id: name,
                on: true,
                note: format!(
                    "{}, from your config",
                    crate::setup::host_of(&server.base_url)
                ),
                ..Account::default()
            });
        }
        // What is there first, and then what a new user gets on with the fastest.
        all.sort_by_key(|a| {
            let free = a.facts.iter().any(|f| f.0 == "Free");
            (!a.on, !a.ways.contains(&ui::Way::Login), !free)
        });
        Ok(all)
    }

    /// Servers from the config, and the name that goes before their models. The one in `[provider]` has none.
    fn own(&self) -> Vec<(String, Server)> {
        let user = &self.0.settings.user;
        let one = user.provider.clone().map(|p| (String::new(), p));
        let mut more = user.servers.clone();
        more.extend(accounts::added());
        one.into_iter().chain(more).collect()
    }

    /// Looks for servers on this machine, and where `OLLAMA_HOST` leads. Takes a third of a second at most.
    pub async fn look_near(&self) -> Vec<(String, Vec<Model>)> {
        let found = accounts::local(&self.0.connect).await;
        let used = models::in_use(&self.0.settings);
        let lists = found.iter().map(|server| {
            let id = accounts::local_id(server);
            let mut list: Vec<_> = server
                .models
                .iter()
                .filter(|m| chats(&m.id))
                .map(|m| near_model(&id, server, m, used.as_deref()))
                .collect();
            list.sort_by_key(|m| m.warning.is_some());
            (id, list)
        });
        let lists = lists.collect();
        *lock(&self.0.near) = found;
        lists
    }

    /// The models of one provider that is connected.
    pub async fn models(&self, id: &str) -> Result<Vec<Model>> {
        let used = models::in_use(&self.0.settings);
        let list = self.0.connect.models(id).await?;
        let mut list: Vec<_> = list
            .iter()
            .filter(|m| chats(&m.info.id))
            .map(|m| far_model(m, used.as_deref()))
            .collect();
        // Those that cannot do the work go last. The rest stays in the order of the provider.
        list.sort_by_key(|m| m.warning.is_some());
        Ok(list)
    }

    /// Looks at everything at once and tells each part as soon as it is known.
    async fn look(&self, tell: &Tell) {
        let show = || match self.accounts() {
            Ok(all) => {
                let notes = lock(&self.0.accounts).clone();
                let with_trouble = |mut a: Account| {
                    if let Some(old) = notes.iter().find(|n| n.id == a.id) {
                        a.note.clone_from(&old.note);
                    }
                    a
                };
                tell(Answer::Accounts(
                    all.into_iter().map(with_trouble).collect(),
                ));
            }
            Err(e) => tell(Answer::Wrong(format!("{e:#}"))),
        };
        lock(&self.0.accounts).clear();
        show();
        let trouble = |id: &str, e: anyhow::Error| {
            let note = format!("does not answer: {}", brief(&e));
            let id = id.to_string();
            lock(&self.0.accounts).push(Account {
                id,
                note,
                ..Account::default()
            });
            show();
        };
        let ask_own = |name: String| async move {
            let settings = &self.0.settings;
            let list = async {
                let config = match name.as_str() {
                    "" => settings.llm_named(Some("x"))?,
                    n => accounts::find(settings, &format!("{n}/x"))?.context("it is gone")?,
                };
                rw_llm::list_models(&config).await
            };
            match list.await {
                Ok(list) => {
                    let used = models::in_use(&self.0.settings);
                    let list = list.iter().filter(|m| chats(&m.id));
                    let list = list.map(|m| own_model(&name, m, used.as_deref())).collect();
                    tell(Answer::Models { from: name, list });
                }
                Err(e) => trouble(&name, e),
            }
        };
        let near = async || {
            let mut left = self.own();
            for (from, list) in self.look_near().await {
                left.retain(|(name, _)| *name != from);
                tell(Answer::Models { from, list });
            }
            show();
            futures::future::join_all(left.into_iter().map(|(name, _)| ask_own(name))).await;
        };
        let status = self.0.connect.status().unwrap_or_default();
        let ready = status.iter().filter(|s| s.state.ready());
        let far = futures::future::join_all(ready.map(|s| async {
            let id = s.provider.id;
            match self.models(id).await {
                Ok(list) => tell(Answer::Models {
                    from: id.into(),
                    list,
                }),
                Err(e) => trouble(id, e),
            }
        }));
        tokio::join!(near(), far);
        tell(Answer::Looked);
    }

    // ------------------------------------------------------------ connecting

    /// Checks a key with the provider's list of models, which costs nothing, and keeps it if it is not refused.
    pub async fn key(&self, id: &str, key: &str, need: Option<&str>) -> Result<Gained> {
        // What was refused for the old key may work with this one.
        crate::relay::wake(id);
        let p = provider(id).context("there is no such provider")?;
        let key = key.trim();
        if let Some(problem) = rw_connect::catalogue::key_problem(p, key) {
            bail!(problem);
        }
        let checked = rw_llm::list_models(&trial(p, key, need)?).await;
        let more = match checked {
            Ok(_) => String::new(),
            Err(e) => {
                let text = format!("{e:#}");
                let refused = ["400", "401", "403"].iter().any(|c| {
                    text.strip_prefix(rw_llm::NO_LIST)
                        .is_some_and(|t| t.starts_with(&format!(": {c}")))
                });
                ensure!(
                    !refused,
                    "{} does not accept this key, so it was not kept. It says: {text}",
                    p.name
                );
                format!(" It could not be checked: {text}")
            }
        };
        let (connect, name) = (self.0.connect.clone(), p.id);
        let (key, need) = (key.to_string(), need.map(str::to_string));
        let place = tokio::task::spawn_blocking(move || {
            if let Some(need) = need {
                connect.add_need(name, &need)?;
            }
            connect.add_key(name, &key)
        })
        .await??;
        Ok(Gained {
            said: format!(
                "{} is connected. The key is kept in {}.{more}",
                p.name,
                tilde(&place.to_string())
            ),
            id: p.id.into(),
        })
    }

    /// Signs in with the browser. `link` is told where to go, and whether a browser was opened.
    pub async fn sign_in(
        &self,
        id: &str,
        by_link: bool,
        cancel: CancellationToken,
        link: impl FnOnce(&rw_connect::Login, bool),
    ) -> Result<Gained> {
        let with = match (id, by_link) {
            (CHATGPT, _) => LoginWith::ChatGpt,
            (OPENROUTER, false) => LoginWith::OpenRouter,
            (OPENROUTER, true) => LoginWith::OpenRouterByCode,
            _ => bail!("this provider has no sign-in, only a key"),
        };
        let login = self.0.connect.start_login(with).await?;
        *lock(&self.0.paste) = Some(login.paste());
        let opened = !by_link && login.open_browser().is_ok();
        link(&login, opened);
        let done = login.wait(cancel).await;
        *lock(&self.0.paste) = None;
        let done = done?;
        ensure!(
            done.may_use_plan,
            "you signed in as {}, but did not allow Rewind to use your ChatGPT plan. Sign in again to allow it, or use an \
             API key",
            done.who
        );
        let mut said = match id {
            CHATGPT => format!("Signed in as {}.", done.who),
            _ => format!(
                "OpenRouter is connected. Its key for Rewind is kept in {}.",
                tilde(&done.who)
            ),
        };
        if let Some(page) = &done.key_page {
            said += &format!(
                " Look at it once at {page} and take it out again if that page does not show the key: then it is not in \
                 your account, and somebody else would see what you do with it."
            );
        }
        if done.first_time {
            said += " ";
            said += WELCOME;
        }
        Ok(Gained {
            said,
            id: done.provider.into(),
        })
    }

    /// A server of the user's own, which is written into the config.
    pub async fn own_server(&self, address: &str, key: &str) -> Result<(Gained, Vec<Model>)> {
        let key = Some(key.trim()).filter(|k| !k.is_empty());
        let found = match key {
            Some(key) => self.ask_with(address, key).await?,
            None => self.0.connect.ask(address, None).await?,
        };
        let name = accounts::name_for(&found.base_url);
        let mut server = accounts::plain(&found.base_url);
        if let Some(key) = key {
            let var = format!("{}_SERVER_KEY", name.to_uppercase());
            keys::Keys::open()?.store(&var, key)?;
            server.api_key_env = Some(var);
        }
        let list: Vec<_> = found
            .models
            .iter()
            .filter(|m| chats(&m.id))
            .map(|m| {
                let model = near_model(&name, &found, m, None);
                Model {
                    local: false,
                    // What a program on this machine does with it, nobody can tell from here.
                    facts: if found.here() { vec![] } else { model.facts },
                    ..model
                }
            })
            .collect();
        for m in &list {
            accounts::remember(&m.id, Some((name.clone(), server.clone())));
        }
        let mut said = format!(
            "{} answers, and is \"{name}\" from now on.",
            config::without_login(&found.base_url)
        );
        if !found.here() {
            said += &format!(" {}", found.privacy(&Default::default()));
        }
        lock(&self.0.accounts).retain(|a| a.id != name);
        Ok((Gained { said, id: name }, list))
    }

    /// Where the way is not encrypted, the key goes out only when the same address and key are given once more.
    async fn ask_with(&self, address: &str, key: &str) -> Result<LocalServer> {
        let this = (address.trim().to_string(), key.to_string());
        if lock(&self.0.held_back).take().as_ref() == Some(&this) {
            return self.0.connect.ask_in_the_clear(address, Some(key)).await;
        }
        let asked = self.0.connect.ask(address, Some(key)).await;
        asked.map_err(|e| {
            if !matches!(e.downcast_ref(), Some(Problem::NotEncrypted(_))) {
                return e;
            }
            *lock(&self.0.held_back) = Some(this);
            anyhow!("{e:#}. To send the key all the same, enter the address and the key once more")
        })
    }

    /// Forgets a key or signs out, and says what is left to do.
    pub async fn forget(&self, id: &str) -> Result<String> {
        let p = provider(id).context("there is no such provider")?;
        let connect = &self.0.connect;
        if id == CHATGPT {
            let account: Option<Person> = connect.active_account()?;
            let account = account.context("nobody is signed in with ChatGPT")?;
            return Ok(match connect.sign_out(&account.id).await? {
                SignedOut::Everywhere => "Signed out of ChatGPT, here and at OpenAI.".into(),
                SignedOut::OnlyHere => "Signed out here, but OpenAI did not confirm it. You can disconnect Rewind in the \
                     settings of ChatGPT."
                    .into(),
            });
        }
        let (c, name) = (connect.clone(), p.id);
        let (page, had) = tokio::task::spawn_blocking(move || {
            // While the key is still there, as its page has a name made from it.
            let page = match name {
                OPENROUTER => c.openrouter_key_page().ok().flatten(),
                _ => None,
            };
            anyhow::Ok((page, c.remove_key(name)?))
        })
        .await??;
        let page = page.unwrap_or(p.key.map_or("", |k| k.page).into());
        let mut said = match had {
            true => format!(
                "The key for {} is forgotten here. It works until you delete it at {page}",
                p.name
            ),
            false => format!("There was no key for {} here.", p.name),
        };
        if let Some(var) = p
            .key
            .map(|k| k.var)
            .filter(|v| std::env::var_os(v).is_some())
        {
            said += &format!(" {var} is set and goes on being used.");
        }
        Ok(said)
    }

    /// One tiny request, to see that the model answers.
    pub async fn test(&self, model: &str, cancel: CancellationToken) -> Result<String> {
        self.lead(model);
        let connect = &self.0.connect;
        let done = match accounts::on_plan(&self.0.settings, Some(model)) {
            Some(name) => connect.test(CHATGPT, &name, cancel).await?,
            None => {
                let config = self.0.settings.llm_named(Some(model))?;
                connect.test_config(config, cancel).await?
            }
        };
        Ok(format!(
            "{} answered after {:.1} seconds.",
            done.model,
            done.took.as_secs_f64()
        ))
    }

    /// Makes sure that this name leads to the server it was listed for. Gives what the config has to say about that.
    pub fn lead(&self, model: &str) -> Option<(String, Server)> {
        let prefix = model.split_once('/')?.0;
        let near = lock(&self.0.near);
        let found = near.iter().find(|s| accounts::local_id(s) == prefix);
        if found.is_none() && self.0.settings.user.servers.contains_key(prefix) {
            accounts::remember(model, None);
            return None;
        }
        let server = found.map(|s| (prefix.to_string(), accounts::plain(&s.base_url)));
        // Most are where their name leads anyway.
        let usual = self.0.settings.llm_named(Some(model));
        let same = |a: &str, b: &str| a.replace("//localhost:", "//127.0.0.1:") == b;
        let server = server.filter(|s| !usual.is_ok_and(|u| same(&u.base_url, &s.1.base_url)));
        let bare = self.0.settings.user.provider.is_some() && {
            let status = self.0.connect.status().unwrap_or_default();
            let ready = status
                .iter()
                .any(|s| s.provider.id == prefix && s.state.ready());
            !ready && found.is_none()
        };
        if !bare {
            accounts::remember(model, server.clone());
        }
        server
    }

    /// This model from now on, also at the next start.
    pub fn choose(&self, model: &str) -> Result<()> {
        let server = self.lead(model);
        if self.0.settings.user.provider.is_some() && !accounts::elsewhere(model) {
            // It is one of the server that takes everything.
            return crate::config::keep(&[("model", model)]);
        }
        let config = self.0.settings.llm_named(Some(model))?;
        let known = rw_llm::model_info(&config).efforts;
        let level = &self.0.settings.user.effort;
        let fits = known.is_empty() || level.as_ref().is_none_or(|l| known.contains(l));
        let server = server.or_else(|| accounts::lately_added(model));
        accounts::keep(model, server.as_ref(), fits)
    }

    // ------------------------------------------------------------ for the interface

    fn begin(&self) -> CancellationToken {
        let new = CancellationToken::new();
        if let Some(old) = lock(&self.0.work).replace(new.clone()) {
            old.cancel();
        }
        new
    }

    /// Returns at once; the answers come from a task.
    pub fn answer(&self, ask: Ask, tell: Tell) {
        let hub = self.clone();
        match ask {
            Ask::Stop => {
                if let Some(work) = lock(&self.0.work).take() {
                    work.cancel();
                }
            }
            Ask::Paste(text) => {
                let paste = lock(&self.0.paste).clone();
                match paste.map(|p| p.enter(&text)) {
                    Some(Ok(())) => tell(Answer::Progress("Signing in".into())),
                    // The sign-in goes on, so this is no `Wrong`.
                    Some(Err(e)) => tell(Answer::Progress(format!("{e:#}. Still waiting"))),
                    None => {}
                }
            }
            // Before the engine is asked for it, which happens right after this.
            Ask::Use { model } => {
                self.lead(&model);
                tokio::task::spawn_blocking(move || {
                    if let Err(e) = hub.choose(&model) {
                        tell(Answer::Wrong(format!(
                            "This holds until you leave: the choice could not be written down. {e:#}"
                        )));
                    }
                });
            }
            Ask::Look => {
                tokio::spawn(async move { hub.look(&tell).await });
            }
            Ask::Key { id, key, need } => {
                tokio::spawn(async move {
                    let done = hub.key(&id, &key.0, need.as_deref()).await;
                    hub.gained(done, &tell).await;
                });
            }
            Ask::Login { id, by_link } => {
                let cancel = self.begin();
                tokio::spawn(async move {
                    let t = tell.clone();
                    let link = move |l: &rw_connect::Login, opened| {
                        t(Answer::Link {
                            link: l.link.clone(),
                            help: l.help_from_afar(),
                            opened,
                        });
                    };
                    let done = hub.sign_in(&id, by_link, cancel, link).await;
                    hub.gained(done, &tell).await;
                });
            }
            Ask::Own { address, key } => {
                tokio::spawn(async move {
                    match hub.own_server(&address, &key.0).await {
                        Ok((g, list)) => {
                            tell(Answer::Done {
                                text: g.said,
                                id: Some(g.id.clone()),
                            });
                            tell(Answer::Models { from: g.id, list });
                        }
                        Err(e) => tell(Answer::Wrong(format!("{e:#}"))),
                    }
                });
            }
            Ask::Test { model } => {
                let cancel = self.begin();
                tokio::spawn(async move {
                    say(hub.test(&model, cancel).await, &tell);
                });
            }
            Ask::Forget { id } => {
                tokio::spawn(async move {
                    say(hub.forget(&id).await, &tell);
                    hub.look(&tell).await;
                });
            }
            Ask::Pull { id, model } => {
                let cancel = self.begin();
                tokio::spawn(async move {
                    let t = tell.clone();
                    let done = hub
                        .pull(&id, &model, cancel, move |p| t(Answer::Progress(p)))
                        .await;
                    let again = done.is_ok();
                    say(done, &tell);
                    if again {
                        hub.look(&tell).await;
                    }
                });
            }
        }
    }

    async fn gained(&self, done: Result<Gained>, tell: &Tell) {
        match done {
            Ok(g) => {
                tell(Answer::Done {
                    text: g.said,
                    id: Some(g.id),
                });
                self.look(tell).await;
            }
            // They stopped it, and know.
            Err(e) if stopped(&e) => {}
            Err(e) => tell(Answer::Wrong(format!("{e:#}"))),
        }
    }

    pub async fn pull(
        &self,
        id: &str,
        model: &str,
        cancel: CancellationToken,
        tell: impl Fn(String),
    ) -> Result<String> {
        let near = lock(&self.0.near).clone();
        let server = near.iter().find(|s| accounts::local_id(s) == id);
        let server = server.context("it does not run any more")?;
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        let work = self.0.connect.pull(server, model, tx, cancel);
        let watch = async {
            while let Some(p) = rx.recv().await {
                tell(match p.total {
                    0 => format!("{model}: {}", p.what),
                    all => format!(
                        "{model}: {:.1} of {:.1} GB, esc stops",
                        gigabytes(p.done),
                        gigabytes(all)
                    ),
                });
            }
        };
        let (done, ()) = tokio::join!(work, watch);
        done?;
        Ok(format!("{model} is here."))
    }
}

fn say(done: Result<String>, tell: &Tell) {
    match done {
        Ok(text) => tell(Answer::Done { text, id: None }),
        Err(e) if stopped(&e) => {}
        Err(e) => tell(Answer::Wrong(format!("{e:#}"))),
    }
}

pub fn stopped(e: &anyhow::Error) -> bool {
    matches!(e.downcast_ref(), Some(Problem::Cancelled))
}

fn gigabytes(bytes: u64) -> f64 {
    bytes as f64 / 1e9
}

/// An error in the space of one line.
fn brief(e: &anyhow::Error) -> String {
    let text = format!("{e:#}");
    let text = text.strip_prefix(rw_llm::NO_LIST).unwrap_or(&text);
    text.trim_start_matches(": ").into()
}

/// To ask with a key that is not kept yet.
fn trial(p: &'static Provider, key: &str, need: Option<&str>) -> Result<Config> {
    let var = p.key.with_context(|| format!("{} takes no key", p.name))?;
    if keys::variable(p.id).is_some() {
        return rw_llm::from_lookup(Some(&format!("{}/x", p.id)), |name| {
            if name == var.var {
                Some(key.into())
            } else {
                std::env::var(name).ok()
            }
        });
    }
    let mut base_url = p.list_at.unwrap_or(p.base_url).to_string();
    if let Some(n) = p.need {
        let need = need.map(str::trim).unwrap_or_default();
        let fits = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        if need.is_empty() || !need.chars().all(fits) {
            return Err(anyhow!("that is not an {}. See {}", n.name, n.page));
        }
        base_url = base_url.replace("{}", need);
    }
    Ok(Config {
        kind: p.kind,
        base_url,
        model: "x".into(),
        api_key: Some(key.into()),
        max_output: 0,
        headers: vec![],
    })
}

// ---------------------------------------------------------------- in words

fn account(p: &'static Provider, state: &State) -> Account {
    let mut ours = false;
    let note = match state {
        State::Off if p.id == CHATGPT => "sign in, and use your plan".into(),
        State::Off if p.id == OPENROUTER => {
            "sign in; has free models, the shortest way to start".into()
        }
        State::Off if p.free.is_some() => "needs a key; has free use".into(),
        State::Off => "needs a key".into(),
        State::Key { place, also_kept } => {
            ours = *also_kept || *place != keys::Place::Environment;
            format!("key in {}", tilde(&place.to_string()))
        }
        State::Needs(what) => {
            ours = true;
            format!("the {what} is missing")
        }
        State::SignedIn {
            account,
            may_use_plan,
        } => {
            ours = true;
            match may_use_plan {
                true => format!("{account}, using your ChatGPT plan"),
                false => format!("{account}, but without the permission to use the plan"),
            }
        }
        State::SignedOut { account } => format!("signed out of {account}"),
        State::Ask if p.id == OWN => "any server that speaks the format of OpenAI".into(),
        State::Ask => String::new(),
    };
    let mut facts = vec![("Costs".to_string(), p.cost.text.to_string())];
    if let Some(f) = p.free {
        facts.push(("Free".into(), format!("{} {}", f.offer.text, f.limits.text)));
    }
    let hosted = p.has(Way::Key) || p.has(Way::Login);
    if hosted {
        let data = p.data.map_or(DATA_UNKNOWN, |d| d.text);
        facts.push(("Content".into(), data.into()));
    }
    if let Some(n) = p.note {
        facts.push(("Note".into(), n.text.into()));
    }
    if hosted {
        facts.push(("Source".into(), p.cost.page.into()));
        facts.push((String::new(), PRICES_CHANGE.into()));
    }
    Account {
        id: p.id.into(),
        name: p.name.into(),
        on: state.ready(),
        note,
        ways: p
            .ways
            .iter()
            .map(|w| match w {
                Way::Login => ui::Way::Login,
                Way::Key => ui::Way::Key,
                Way::Local => ui::Way::Local,
                Way::OwnAddress => ui::Way::Own,
            })
            .collect(),
        ours,
        facts,
        page: p.key.map_or("", |k| k.page).into(),
        need: p.need.map(|n| n.name.into()),
    }
}

fn thousands(n: u64) -> String {
    match n {
        1_000_000.. => format!("{}m context", (n as f64 / 1e5).round() / 10.0),
        _ => format!("{}k context", n / 1000),
    }
}

fn near_model(
    id: &str,
    server: &LocalServer,
    m: &rw_connect::LocalModel,
    used: Option<&str>,
) -> Model {
    let program = server.program.name();
    let mut about = vec![match server.here() {
        true => program.to_string(),
        false => format!("{program} at {}", server.host()),
    }];
    about.extend(m.size.map(|s| format!("{:.1} GB", gigabytes(s))));
    about.extend(m.context.or(m.most_context).map(thousands));
    let name = format!("{id}/{}", m.id);
    let local = !m.cloud && server.here();
    let mut facts = vec![];
    if m.cloud {
        let text = "There is an account and there are limits at Ollama.";
        facts.push(("Costs".into(), text.into()));
    } else if local {
        facts.push(("Costs".into(), "Nothing.".into()));
    }
    facts.push(("Content".into(), server.privacy(m)));
    Model {
        used: used == Some(&name),
        id: name,
        name: m.id.clone(),
        about: about.join("  "),
        local,
        free: false,
        facts,
        warning: m.warning().filter(|_| !m.cloud).map(str::to_string),
    }
}

fn no_tools(tools: Option<bool>) -> Option<String> {
    (tools == Some(false)).then(|| "cannot call tools, so it cannot read or change files".into())
}

fn far_model(m: &rw_connect::Model, used: Option<&str>) -> Model {
    let line = choice(m.provider, &m.info);
    let name = m.info.name.clone().filter(|_| m.provider == CHATGPT);
    let facts = match (&m.free, m.provider) {
        (Some(f), _) => vec![
            ("Free".into(), f.offer.text.into()),
            ("Limits".into(), f.limits.text.into()),
            ("Content".into(), f.data.text.into()),
        ],
        (None, CHATGPT) => vec![(
            "Costs".into(),
            format!(
                "Counts towards your ChatGPT plan or your credits. See {}",
                rw_connect::USAGE_PAGE
            ),
        )],
        (None, _) => vec![],
    };
    let about = match (&m.free, m.provider) {
        // The price of a free model is noise, and with a limit its paid price would be wrong.
        (Some(_), _) => {
            let who = provider(m.provider).map_or("", |p| p.name);
            let size = m.info.context.map_or(String::new(), thousands);
            format!("{who}  {size}")
        }
        (None, CHATGPT) => {
            let size = m.info.context.map(|c| format!("  {}", thousands(c)));
            format!("{}{}", rw_connect::IN_USE, size.unwrap_or_default())
        }
        _ => line.about,
    };
    Model {
        used: used == Some(&line.id),
        id: line.id,
        name: name.unwrap_or(m.info.id.clone()),
        about: about.trim().into(),
        local: false,
        free: m.free.is_some(),
        facts,
        warning: no_tools(m.info.tools),
    }
}

fn own_model(from: &str, m: &rw_llm::ModelInfo, used: Option<&str>) -> Model {
    let line = choice(from, m);
    Model {
        used: used == Some(&line.id),
        id: line.id,
        name: m.id.clone(),
        about: line.about,
        warning: no_tools(m.tools),
        ..Model::default()
    }
}

/// The model to begin with for somebody who has chosen nothing: one that can do the work, and room for a long task.
pub fn best(list: &[Model]) -> Option<&Model> {
    list.iter().find(|m| m.warning.is_none())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first paint has 50 ms for everything, so this may take next to nothing.
    #[test]
    fn costs_nothing_at_the_start() {
        let settings = Settings::merge(
            toml::from_str("model = \"lmstudio/x\"").unwrap(),
            crate::config::Project::default(),
            &crate::args::Common::default(),
        )
        .unwrap();
        // The best of some, as other programs run at the same time.
        let once = || {
            let start = std::time::Instant::now();
            let hub = Hub::new(settings.clone()).unwrap();
            assert!(accounts::on_plan(&hub.0.settings, None).is_none());
            start.elapsed()
        };
        let best = (0..20).map(|_| once()).min().unwrap();
        assert!(best.as_millis() < 3, "{best:?}");
    }
}
