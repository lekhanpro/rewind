//! Models and accounts: which providers there are, how to connect to each, what is connected, and which models that
//! gives. Section 2 of docs/design/hub.md, whose table of what each company allows is binding here.
//!
//! `Connect` is all that an interface needs. Nothing runs until it is asked, and only these functions reach out:
//! `local` and `ask` (this machine, or the address given), `models` and `free_models` (lists), `start_login` and
//! `sign_out`, and `test`, which is the only one that uses a model.
//!
//! The model clients are those of `rw_llm`. `Connect::server` makes one for any provider that is ready.

pub mod catalogue;
mod chatgpt;
mod local;
mod oauth;
mod openrouter;
mod peer;
mod store;

pub use catalogue::{Fact, Free, Provider, Way, provider};
pub use chatgpt::{Endpoints, IN_USE, Session, USAGE_PAGE, WELCOME, explain};
pub use local::{LocalModel, LocalServer, PATIENCE, Program, Progress, in_the_open};
pub use oauth::{Browser, Problem, open};
pub use peer::from_this_user;
pub use store::Account;

use crate::{
    catalogue::{CHATGPT, LOCAL, OLLAMA, OPENROUTER, OWN},
    oauth::{Answer, Lazy, Listener, Page, Visitor},
    store::Store,
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use reqwest::{Client, ClientBuilder};
use rw_core::{CancellationToken, Message, Request, Usage};
use rw_llm::{
    Config, ModelInfo, Server, Timing,
    keys::{Keys, Place},
};
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

/// How long a login may take. Long enough to find a password and a second factor.
const LOGIN: Duration = Duration::from_secs(15 * 60);

/// Everything about providers and accounts. Cheap to clone.
#[derive(Clone)]
pub struct Connect {
    openai: chatgpt::OpenAi,
    /// For this machine: no proxy, and quick to give up.
    near: Lazy,
    browser: Browser,
    login: Duration,
}

fn client() -> ClientBuilder {
    Client::builder()
        .user_agent(concat!("rewind/", env!("CARGO_PKG_VERSION")))
        // A redirect could carry a key or a token to another place.
        .redirect(reqwest::redirect::Policy::none())
}

fn far() -> reqwest::Result<Client> {
    let connect = Duration::from_secs(10);
    let all = Duration::from_secs(30);
    client().connect_timeout(connect).timeout(all).build()
}

/// No limit on the whole, since a download goes through this too.
fn near() -> reqwest::Result<Client> {
    let connect = Duration::from_secs(5);
    client().connect_timeout(connect).no_proxy().build()
}

/// How a provider is connected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Off,
    /// A key is there. One from the environment wins over a kept one.
    Key {
        place: Place,
        also_kept: bool,
    },
    /// The key is there, but not this other thing that the address needs.
    Needs(&'static str),
    /// Signed in with ChatGPT. `may_use_plan` is false when the user did not agree to that.
    SignedIn {
        account: String,
        may_use_plan: bool,
    },
    /// Signed out, or OpenAI ended the session. Signing in again keeps the registration.
    SignedOut {
        account: String,
    },
    /// Local ones and the user's own address; see `Connect::local`.
    Ask,
}

impl State {
    pub fn ready(&self) -> bool {
        matches!(
            self,
            Self::Key { .. }
                | Self::SignedIn {
                    may_use_plan: true,
                    ..
                }
        )
    }
}

#[derive(Clone, Debug)]
pub struct Status {
    pub provider: &'static Provider,
    pub state: State,
}

/// A model that can be used now.
#[derive(Clone, Debug)]
pub struct Model {
    /// Id of the provider.
    pub provider: &'static str,
    pub info: ModelInfo,
    /// Set when it costs nothing, with the reason, the limits and what happens to the content.
    pub free: Option<Free>,
}

/// What costs nothing, and the providers that could not be asked, with the reason.
#[derive(Clone, Debug, Default)]
pub struct FreeModels {
    pub models: Vec<Model>,
    /// Only those that run on this machine.
    pub local: Vec<LocalServer>,
    pub failed: Vec<(&'static str, String)>,
}

/// The result of `Connect::test`.
#[derive(Clone, Debug)]
pub struct Tested {
    pub model: String,
    pub took: Duration,
    pub usage: Usage,
}

/// What to sign in with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoginWith {
    /// The account used last, or a new one if there is none.
    ChatGpt,
    /// One more ChatGPT account or workspace.
    NewChatGpt,
    /// This one again, by `Account::id`. Also to allow the use of the plan after saying no.
    SavedChatGpt(String),
    /// Ends with an ordinary key, made for Rewind.
    OpenRouter,
    /// The same without a way back from the browser: the page shows a code to paste. For remote sessions.
    OpenRouterByCode,
}

/// What a finished login gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedIn {
    pub provider: &'static str,
    /// For people: the email address at ChatGPT, or where the key is kept.
    pub who: String,
    /// Id of the ChatGPT account.
    pub account: Option<String>,
    /// False if they signed in but did not agree to the use of their plan. Then no model can be used.
    pub may_use_plan: bool,
    /// Show `WELCOME` once.
    pub first_time: bool,
    /// The page of the new key at OpenRouter, which only the owner of the account can open. To show with the result, so
    /// that the user can see that it is in their own account. None for ChatGPT, where `who` says it.
    pub key_page: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignedOut {
    /// The session is ended there and forgotten here.
    Everywhere,
    /// Forgotten here, but OpenAI did not confirm. The user can disconnect Rewind in the ChatGPT settings.
    OnlyHere,
}

impl Connect {
    /// Reads nothing yet.
    pub fn open() -> Result<Self> {
        Self::with(Store::open()?, Endpoints::default())
    }

    /// With other places, for tests.
    #[doc(hidden)]
    pub fn at(dir: PathBuf, keys: Keys, at: Endpoints) -> Result<Self> {
        Self::with(Store::at(dir, keys), at)
    }

    fn with(store: Store, at: Endpoints) -> Result<Self> {
        Ok(Self {
            openai: chatgpt::OpenAi {
                http: Lazy::new(far),
                at: Arc::new(at),
                store,
            },
            near: Lazy::new(near),
            browser: Browser::System,
            login: LOGIN,
        })
    }

    pub fn with_browser(mut self, browser: Browser) -> Self {
        self.browser = browser;
        self
    }

    /// How long to wait for somebody to come back from the browser.
    pub fn with_login_time(mut self, time: Duration) -> Self {
        self.login = time;
        self
    }

    fn store(&self) -> &Store {
        &self.openai.store
    }

    /// Every provider, in the order to show them.
    pub fn catalogue(&self) -> &'static [Provider] {
        catalogue::PROVIDERS
    }

    // ------------------------------------------------------------ what is connected

    /// How every provider is connected. Reads two small files, and unlocks and contacts nothing.
    pub fn status(&self) -> Result<Vec<Status>> {
        let kept = self.store().keys.list()?;
        let accounts = self.store().read()?;
        let place = |var: &str| {
            let kept = kept.iter().find(|(name, _)| name == var);
            let kept = kept.map(|(_, place)| place.clone());
            match std::env::var(var).is_ok_and(|v| !v.trim().is_empty()) {
                true => Some((Place::Environment, kept.is_some())),
                false => kept.map(|place| (place, false)),
            }
        };
        let state = |p: &Provider| {
            if p.id == CHATGPT {
                return match accounts.active() {
                    None => State::Off,
                    Some(a) if a.signed_in() => State::SignedIn {
                        account: a.label(),
                        may_use_plan: a.may_use_plan(),
                    },
                    Some(a) => State::SignedOut { account: a.label() },
                };
            }
            let Some(key) = p.key else { return State::Ask };
            match (place(key.var), p.need) {
                (None, _) => State::Off,
                (Some(_), Some(need)) if place(need.var).is_none() => State::Needs(need.name),
                (Some((place, also_kept)), _) => State::Key { place, also_kept },
            }
        };
        let all = catalogue::PROVIDERS.iter();
        Ok(all
            .map(|provider| Status {
                provider,
                state: state(provider),
            })
            .collect())
    }

    /// Keeps a key, instead of an earlier one, and says where. Sends it nowhere; `models` or `test` check it.
    /// Blocks while a key store is unlocked.
    pub fn add_key(&self, id: &str, key: &str) -> Result<Place> {
        let p = known(id)?;
        let what = p.key.with_context(|| format!("{} takes no key", p.name))?;
        if let Some(problem) = catalogue::key_problem(p, key) {
            bail!("{problem} Nothing changed.");
        }
        self.store().keys.store(what.var, key)
    }

    /// Keeps the other thing that some addresses need, such as an account id. See `Provider::need`.
    pub fn add_need(&self, id: &str, value: &str) -> Result<Place> {
        let p = known(id)?;
        let need = p.need;
        let need = need.with_context(|| format!("{} needs only a key", p.name))?;
        let value = value.trim();
        let fits = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        // It becomes a part of the address.
        ensure!(
            !value.is_empty() && value.chars().all(fits),
            "that is not an {}",
            need.name
        );
        self.store().keys.store(need.var, value)
    }

    /// Forgets a kept key. False if there was none. The key itself goes on working until it is deleted at the
    /// provider, on `Key::page`, and one in the environment stays.
    pub fn remove_key(&self, id: &str) -> Result<bool> {
        let p = known(id)?;
        let key = p.key.with_context(|| format!("{} has no key", p.name))?;
        if let Some(need) = p.need {
            self.store().keys.remove(need.var)?;
        }
        self.store().keys.remove(key.var)
    }

    // ------------------------------------------------------------ accounts

    /// All ChatGPT accounts, also those that are signed out.
    pub fn accounts(&self) -> Result<Vec<Account>> {
        Ok(self.store().read()?.accounts)
    }

    /// The account that is used when nobody names one.
    pub fn active_account(&self) -> Result<Option<Account>> {
        Ok(self.store().read()?.active().cloned())
    }

    /// Uses another account from now on. Sessions that run stay with theirs. Blocks while another process renews one.
    pub fn use_account(&self, id: &str) -> Result<()> {
        let lock = self.store().lock()?;
        let mut accounts = self.store().read()?;
        ensure!(accounts.get(id).is_some(), "there is no such account");
        accounts.active = Some(id.into());
        self.store().write(&lock, &accounts)
    }

    /// Tokens and models of an account, or of the active one.
    pub fn chatgpt(&self, account: Option<&str>) -> Result<Session> {
        let accounts = self.store().read()?;
        let found = match account {
            Some(id) => accounts.get(id),
            None => accounts.active(),
        };
        let none =
            || Problem::SignInAgain("you are not signed in with ChatGPT; sign in first".into());
        let account = found.ok_or_else(none)?;
        ensure!(
            account.may_use_plan(),
            "you signed in as {} but did not allow Rewind to use your ChatGPT plan. Sign in again to allow it, or use an \
             API key",
            account.label()
        );
        Ok(Session::new(self.openai.clone(), account.id.clone()))
    }

    /// Ends the session of a ChatGPT account at OpenAI and forgets its tokens. The account stays in the list, so that
    /// signing in again does not register Rewind once more.
    pub async fn sign_out(&self, account: &str) -> Result<SignedOut> {
        Ok(match self.openai.sign_out(account).await? {
            true => SignedOut::Everywhere,
            false => SignedOut::OnlyHere,
        })
    }

    /// Where the user can delete the key that Rewind has for OpenRouter. None if there is none.
    pub fn openrouter_key_page(&self) -> Result<Option<String>> {
        let var = known(OPENROUTER)?.key.context("it has a key")?.var;
        let found = self.store().keys.find(var)?;
        Ok(found.map(|f| openrouter::key_page(&f.key)))
    }

    /// Prepares a login. Afterwards `Login::link` can be shown or opened, and `Login::wait` sees it through.
    pub async fn start_login(&self, with: LoginWith) -> Result<Login> {
        let state = oauth::random_text()?;
        let chatgpt = !matches!(with, LoginWith::OpenRouter | LoginWith::OpenRouterByCode);
        let (listener, link, flow) = if chatgpt {
            let accounts = self.store().read()?;
            let returning = match &with {
                LoginWith::SavedChatGpt(id) => {
                    let found = accounts.get(id);
                    Some(found.context("there is no such account")?.clone())
                }
                LoginWith::ChatGpt => accounts.active().cloned(),
                _ => None,
            };
            let wanted = Some(chatgpt::PORT);
            let listener = Listener::start(wanted, false, chatgpt::CALLBACK, &state, false).await?;
            let first_time = !accounts.accounts.iter().any(Account::may_use_plan);
            let begun = self.openai.begin(listener.port, &state, returning).await?;
            (
                Some(listener),
                begun.1,
                Flow::ChatGpt(Box::new(begun.0), first_time),
            )
        } else {
            let (path, page) = (openrouter::CALLBACK, &self.openai.at.openrouter_page);
            let listener = match with {
                LoginWith::OpenRouter => {
                    Some(Listener::start(None, true, path, &state, true).await?)
                }
                _ => None,
            };
            let port = listener.as_ref().map(|l| l.port);
            let (verifier, link) = openrouter::begin(page, port, &state)?;
            (listener, link, Flow::OpenRouter(verifier))
        };
        let (paste, visitors) = mpsc::channel(8);
        Ok(Login {
            link,
            paste: Paste {
                sender: listener.as_ref().map_or(paste, |l| l.paste.clone()),
                state,
                // Without it nobody knows for which sign-in the answer is.
                needs_state: chatgpt,
            },
            port: listener.as_ref().map(|l| l.port),
            listener,
            visitors,
            flow,
            connect: self.clone(),
        })
    }

    // ------------------------------------------------------------ models

    /// The connection for a model of a provider that is ready, with a key or an account. Its providers are what the
    /// engine takes, and a session of days stays signed in. Contacts nothing, but blocks while a key store is unlocked.
    pub fn server(&self, id: &str, model: &str, timing: Timing) -> Result<Server> {
        if id == CHATGPT {
            return self.chatgpt(None)?.server(model, timing);
        }
        Server::with_timing(self.config(id, model)?, timing)
    }

    /// What `rw_llm` needs for a provider with a key. An account has none; see `server`. Blocks like `server`.
    pub fn config(&self, id: &str, model: &str) -> Result<Config> {
        let p = known(id)?;
        ensure!(
            p.allows(model),
            "{model} is free only inside OpenCode. Start your own OpenCode as a guest to use it"
        );
        key_config(p, &self.store().keys, model)
    }

    /// The models that a connected provider offers. This also shows whether the key works, and costs nothing.
    pub async fn models(&self, id: &str) -> Result<Vec<Model>> {
        let p = known(id)?;
        if id == CHATGPT {
            let list = self.chatgpt(None)?.models().await?;
            let entry = |info| Model {
                provider: p.id,
                info,
                free: None,
            };
            return Ok(list.into_iter().map(entry).collect());
        }
        let (connect, id) = (self.clone(), p.id);
        let mut config = chatgpt::blocking(move || connect.config(id, "x")).await?;
        if let Some(at) = p.list_at {
            config.base_url = at.into();
        }
        let list = rw_llm::list_models(&config).await?;
        Ok(offered(p, list))
    }

    /// Everything that costs nothing with what is connected now, live.
    pub async fn free_models(&self) -> Result<FreeModels> {
        let status = self.status()?;
        let ready = status
            .iter()
            .filter(|s| s.state.ready() && s.provider.free.is_some());
        let lists = futures::future::join_all(ready.map(|s| async {
            let id = s.provider.id;
            (id, self.models(id).await)
        }));
        let (lists, local) = tokio::join!(lists, self.local());
        let mut all = FreeModels::default();
        for (id, list) in lists {
            match list {
                Ok(list) => all
                    .models
                    .extend(list.into_iter().filter(|m| m.free.is_some())),
                Err(e) => all.failed.push((id, format!("{e:#}"))),
            }
        }
        all.local = local::free(local);
        Ok(all)
    }

    /// Model servers that answer on this machine now, and Ollama wherever `OLLAMA_HOST` says. That can be another
    /// machine: `LocalServer::here` tells, and `LocalServer::privacy` says it to people. Takes at most `PATIENCE`.
    pub async fn local(&self) -> Vec<LocalServer> {
        let host = std::env::var("OLLAMA_HOST").ok();
        self.look(local::spots(host.as_deref())).await
    }

    /// `local` with other ports, for tests.
    #[doc(hidden)]
    pub async fn local_at(&self, ports: &[(u16, Program)]) -> Vec<LocalServer> {
        let spots = ports
            .iter()
            .map(|(port, usual)| local::Spot::new(*port, *usual));
        self.look(spots.collect()).await
    }

    async fn look(&self, spots: Vec<local::Spot>) -> Vec<LocalServer> {
        // Making the client the first time counts too.
        let end = tokio::time::Instant::now() + PATIENCE;
        match self.near.get() {
            Ok(http) => local::find(http, spots, end).await,
            Err(_) => vec![],
        }
    }

    /// Looks at one address that the user typed, such as "localhost:5000" or a server of their company. Without a scheme
    /// that is https, except on this machine and at private addresses. `Problem::NotEncrypted` when a key would go over
    /// the internet for everybody to read; nothing is sent then.
    pub async fn ask(&self, address: &str, key: Option<&str>) -> Result<LocalServer> {
        local::ask(self.near.get()?, address, key, false).await
    }

    /// The same after the user has read `Problem::NotEncrypted` and wants it all the same.
    pub async fn ask_in_the_clear(&self, address: &str, key: Option<&str>) -> Result<LocalServer> {
        local::ask(self.near.get()?, address, key, true).await
    }

    /// Lets Ollama download a model. Only when the user asked, as these are gigabytes.
    pub async fn pull(
        &self,
        server: &LocalServer,
        model: &str,
        progress: mpsc::Sender<Progress>,
        cancel: CancellationToken,
    ) -> Result<()> {
        local::pull(self.near.get()?, server, model, progress, cancel).await
    }

    /// One tiny request, to see that a model really answers. It counts as usage and may cost a fraction of a cent, so
    /// only when the user asks for it.
    pub async fn test(&self, id: &str, model: &str, cancel: CancellationToken) -> Result<Tested> {
        let (connect, id, model) = (self.clone(), id.to_string(), model.to_string());
        let server = chatgpt::blocking(move || connect.server(&id, &model, HASTY)).await?;
        try_out(server, cancel).await
    }

    /// The same for a local server or an own address.
    pub async fn test_config(&self, config: Config, cancel: CancellationToken) -> Result<Tested> {
        try_out(Server::with_timing(config, HASTY)?, cancel).await
    }
}

/// For a test, where a quick no is better than patience.
const HASTY: Timing = Timing {
    idle: Duration::from_secs(60),
    load: Duration::from_secs(5 * 60),
    backoff: Duration::from_secs(1),
    retries: 0,
    longest_wait: Duration::ZERO,
};

async fn try_out(server: Server, cancel: CancellationToken) -> Result<Tested> {
    let model = server.config().model.clone();
    let provider = server.provider(None, None)?;
    let request = Request {
        system: "Answer with one word.".into(),
        messages: vec![Message::User {
            text: "Say: ready".into(),
        }],
        tools: vec![],
        lane: 0,
    };
    let (out, mut deltas) = mpsc::channel(64);
    let start = Instant::now();
    let drain = async { while deltas.recv().await.is_some() {} };
    let (reply, ()) = tokio::join!(provider.reply(request, out, cancel.clone()), drain);
    if cancel.is_cancelled() {
        return Err(Problem::Cancelled.into());
    }
    let reply = reply.map_err(|e| {
        let text = format!("{e:#}");
        match explain(&text) {
            Some(plain) => anyhow!("{plain}"),
            None => e,
        }
    })?;
    Ok(Tested {
        model,
        took: start.elapsed(),
        usage: reply.usage,
    })
}

fn known(id: &str) -> Result<&'static Provider> {
    provider(id).with_context(|| {
        let names: Vec<_> = catalogue::PROVIDERS.iter().map(|p| p.id).collect();
        format!(
            "there is no provider \"{}\". There are: {}",
            oauth::clean(id),
            names.join(", ")
        )
    })
}

/// What Rewind may use of a provider's list, with what is free in it.
fn offered(p: &'static Provider, list: Vec<ModelInfo>) -> Vec<Model> {
    let entry = |mut info: ModelInfo| {
        info.id = oauth::clean(&info.id);
        info.name = info.name.as_deref().map(oauth::clean);
        let zero = info
            .price
            .is_some_and(|p| p.rates.input == 0.0 && p.rates.output == 0.0 && p.long.is_none());
        let free = p.free.filter(|_| p.is_free(&info.id, zero));
        let provider = p.id;
        p.allows(&info.id).then_some(Model {
            provider,
            info,
            free,
        })
    };
    list.into_iter().filter_map(entry).collect()
}

fn key_config(p: &'static Provider, keys: &Keys, model: &str) -> Result<Config> {
    let Some(key) = p.key else {
        match p.id {
            OLLAMA | LOCAL => bail!("look for local servers first; see `Connect::local`"),
            OWN => bail!("an own address is not kept here; see `Connect::ask`"),
            _ => bail!("{} takes no key", p.name),
        }
    };
    let get = |var: &str| Ok::<_, anyhow::Error>(keys.find(var)?.map(|f| f.key));
    let api_key = get(key.var)?;
    ensure!(
        api_key.is_some(),
        "there is no key for {}. You make one at {}",
        p.name,
        key.page
    );
    if rw_llm::keys::variable(p.id).is_some() {
        // It also knows other addresses from the environment, such as ANTHROPIC_BASE_URL.
        return rw_llm::from_lookup(Some(&format!("{}/{model}", p.id)), |name| {
            if name == key.var {
                api_key.clone()
            } else {
                std::env::var(name).ok()
            }
        });
    }
    let mut base_url = p.base_url.to_string();
    if let Some(need) = p.need {
        let value = get(need.var)?;
        let value = value.with_context(|| {
            format!(
                "{} also needs your {}. See {}",
                p.name, need.name, need.page
            )
        })?;
        let fits = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        ensure!(value.chars().all(fits), "{} is not right", need.var);
        base_url = base_url.replace("{}", &value);
    }
    Ok(Config {
        kind: p.kind,
        base_url,
        model: model.into(),
        api_key,
        max_output: 0,
        headers: vec![],
    })
}

// ---------------------------------------------------------------- a login

enum Flow {
    ChatGpt(Box<chatgpt::Attempt>, bool),
    OpenRouter(String),
}

/// A login that has begun. Dropping it ends it, and nothing has changed.
pub struct Login {
    /// The page to open, for the user's eyes only. It holds no key, but whoever has it could try to finish this login
    /// with an account of their own. So never give it to a program as an argument, which every user of the machine can
    /// read; `open_browser` does without.
    pub link: String,
    /// The port on this machine that the browser comes back to. None if there is no way back.
    pub port: Option<u16>,
    listener: Option<Listener>,
    visitors: mpsc::Receiver<Visitor>,
    paste: Paste,
    flow: Flow,
    connect: Connect,
}

/// Takes what the user pastes instead of the browser coming back.
#[derive(Clone)]
pub struct Paste {
    sender: mpsc::Sender<Visitor>,
    state: String,
    needs_state: bool,
}

impl Paste {
    /// The code from the page, or the whole address that the browser ended at, even if it could not show it. An error
    /// says what is wrong with it; the login goes on.
    pub fn enter(&self, text: &str) -> Result<()> {
        let answer =
            oauth::pasted(text).context("that is neither a code nor the address of a page")?;
        match answer.get("state") {
            Some(state) if oauth::same(state, &self.state) => {}
            Some(_) => bail!("that belongs to another sign-in; open the link from here again"),
            None if self.needs_state => {
                bail!("paste the whole address from the browser, beginning with http://127.0.0.1")
            }
            None => {}
        }
        let complete = answer.contains_key("code") || answer.contains_key("error");
        ensure!(complete, "there is no code in that");
        let visitor = Visitor {
            answer,
            reply: None,
        };
        let sent = self.sender.try_send(visitor);
        sent.map_err(|_| anyhow!("this sign-in is already over"))
    }
}

impl Login {
    /// Opens the page in the user's browser. An error says why not, and then the link has to be shown. Showing it in
    /// any case is best, as nobody can tell whether a browser really came up.
    pub fn open_browser(&self) -> Result<()> {
        let address = match &self.listener {
            Some(l) => l.door(&self.link),
            // With a code to paste there is no way in for others, so this link has nothing to hide.
            None => self.link.clone(),
        };
        oauth::open(&self.connect.browser, &address)
    }

    pub fn paste(&self) -> Paste {
        self.paste.clone()
    }

    /// What to do when the browser is on another machine than Rewind.
    pub fn help_from_afar(&self) -> String {
        match self.port {
            Some(port) => format!(
                "Is your browser on another machine? Connect once more with `ssh -L {port}:127.0.0.1:{port} <this machine>` \
                 and open the link there. Or open it, and paste the address where the browser ends up, even if it shows an \
                 error."
            ),
            None => "Open the link in any browser and paste the code that the page shows.".into(),
        }
    }

    /// Waits for the browser and finishes the login. Errors hold a `Problem` where there is a clear next step. Until
    /// it is done nothing changes, so an account that was signed in stays so.
    pub async fn wait(mut self, cancel: CancellationToken) -> Result<SignedIn> {
        let end = tokio::time::sleep(self.connect.login);
        let visitors = match &mut self.listener {
            Some(l) => &mut l.visitors,
            None => &mut self.visitors,
        };
        let visitor = tokio::select! {
            v = visitors.recv() => v.context("the sign-in ended early")?,
            () = cancel.cancelled() => return Err(Problem::Cancelled.into()),
            () = end => return Err(Problem::TimedOut.into()),
        };
        let Visitor { answer, reply } = visitor;
        let done = finish(&self.connect, self.flow, answer, cancel).await;
        if let Some(reply) = reply {
            let _ = reply.send(page(&done));
            // Lets the browser get its page before the listener goes away.
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        done
    }
}

fn page(done: &Result<SignedIn>) -> Page {
    match done {
        Ok(s) if s.may_use_plan => Page {
            good: true,
            title: "You are signed in".into(),
            text: "Go back to Rewind. You can close this page.".into(),
        },
        Ok(_) => Page {
            good: false,
            title: "Signed in, but without your plan".into(),
            text: "You did not allow Rewind to use your ChatGPT plan. Go back to Rewind to choose what to do.".into(),
        },
        Err(e) => Page {
            good: false,
            title: "Not signed in".into(),
            text: format!("{e:#}."),
        },
    }
}

/// Can be stopped until there is something to keep. From then on it is seen through.
async fn finish(
    connect: &Connect,
    flow: Flow,
    answer: Answer,
    cancel: CancellationToken,
) -> Result<SignedIn> {
    let (http, at) = (connect.openai.http.get()?, &connect.openai.at);
    match flow {
        Flow::ChatGpt(attempt, first_time) => {
            let (account, tokens) = tokio::select! {
                got = connect.openai.exchange(*attempt, &answer) => got?,
                () = cancel.cancelled() => return Err(Problem::Cancelled.into()),
            };
            let account = connect.openai.keep(account, tokens).await?;
            let may_use_plan = account.may_use_plan();
            Ok(SignedIn {
                provider: CHATGPT,
                who: account.label(),
                account: Some(account.id),
                may_use_plan,
                first_time: first_time && may_use_plan,
                key_page: None,
            })
        }
        Flow::OpenRouter(verifier) => {
            let key = tokio::select! {
                got = openrouter::finish(http, &at.openrouter_exchange, &verifier, &answer) => got?,
                () = cancel.cancelled() => return Err(Problem::Cancelled.into()),
            };
            let key_page = Some(openrouter::key_page(&key));
            let c = connect.clone();
            let place = chatgpt::blocking(move || c.add_key(OPENROUTER, &key)).await?;
            Ok(SignedIn {
                provider: OPENROUTER,
                who: place.to_string(),
                account: None,
                may_use_plan: true,
                first_time: false,
                key_page,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rw_llm::{Price, Rates};

    #[test]
    fn free_models_carry_their_reason_limits_and_data_use() {
        let model = |id: &str, dollars: Option<f64>| ModelInfo {
            id: id.into(),
            price: dollars.map(|d| Price {
                rates: Rates {
                    input: d,
                    cached: d,
                    output: d,
                },
                long: None,
            }),
            ..ModelInfo::default()
        };
        let free = |id: &str, list: Vec<ModelInfo>| -> Vec<(String, bool)> {
            let all = offered(provider(id).unwrap(), list).into_iter();
            all.map(|m| (m.info.id, m.free.is_some())).collect()
        };
        // Without a price nobody knows, and that is not free.
        let list = vec![
            model("a:free", Some(0.0)),
            model("b", Some(1.0)),
            model("openrouter/auto", None),
        ];
        let want = [("a:free", true), ("b", false), ("openrouter/auto", false)];
        assert_eq!(free("openrouter", list), want.map(|(id, f)| (id.into(), f)));
        // Rewind may not offer these, so they are not even in the list.
        let list = vec![model("glm-5.3", Some(1.0)), model("big-pickle", Some(0.0))];
        assert_eq!(free("zen", list), [("glm-5.3".into(), false)]);
        let all = offered(
            provider("gemini").unwrap(),
            vec![model("gemini-3.8-flash", Some(1.5))],
        );
        let why = all[0].free.unwrap();
        assert!(why.data.text.contains("improve its products"));
        assert!(why.offer.page.starts_with("https://ai.google.dev/"));
    }
}
