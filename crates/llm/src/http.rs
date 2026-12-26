//! One request: send, stream, retry. The wire formats plug in through `Wire` and `Decoder`.

use crate::{
    Config, Kind, Login, ModelInfo, anthropic, host,
    media::{self, Complaint, Files, Room, Shelf},
    models, ollama, openai, responses, sse, without_login,
};
use anyhow::{Context, anyhow, bail};
use async_trait::async_trait;
use reqwest::{
    Client, Response, StatusCode, Url,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use rw_core::{CancellationToken, Delta, Message, Provider, Reply, Request};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fmt,
    hash::{BuildHasher, Hasher, RandomState},
    net::IpAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};
use tokio::{
    sync::{Notify, mpsc},
    time::timeout,
};

const MAX_EVENT: usize = 32 << 20;
const MAX_ERROR_BODY: usize = 64 << 10;
const MAX_LIST: usize = 32 << 20;
const LIST_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug)]
pub struct Timing {
    /// Give up on a connection that has been silent this long. Any byte counts as a sign of life. Once a part of the
    /// answer is there, two minutes are enough.
    pub idle: Duration,
    /// The same for a server on this machine or network until its first word. It may have to load the model and read
    /// a long prompt without a graphics card, and starting over would not make it faster.
    pub load: Duration,
    /// Wait this long before the first retry, twice as long before the next, and so on.
    pub backoff: Duration,
    /// How often to try again when the server does not say how long to wait.
    pub retries: u32,
    /// The longest to wait in all for one reply when the server does say it, as with a limit per hour. The user sees
    /// the wait, and can end it.
    pub longest_wait: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            idle: Duration::from_secs(300),
            load: Duration::from_secs(30 * 60),
            backoff: Duration::from_secs(1),
            // About two minutes, enough for a limit per minute.
            retries: 8,
            longest_wait: Duration::from_secs(6 * 60 * 60),
        }
    }
}

/// How errors about the list of models begin. Many servers have none and work all the same.
pub const NO_LIST: &str = "could not list the models";

/// A wait this long is one for a limit, and does not count as a failed try.
const LIMIT: Duration = Duration::from_secs(5);

/// Once words have come, silence this long is told to the user, who can end it.
const QUIET: Duration = Duration::from_secs(20);
/// And this long after a word nothing more will come. Before the first word a model may think for longer.
const STALLED: Duration = Duration::from_secs(120);

/// What we learned a server or a conversation cannot take.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Quirks {
    pub other_max_field: bool,
    pub no_stream_options: bool,
    pub no_thinking_field: bool,
    /// Cannot be told what to do with signed thinking that no longer fits.
    pub no_binding: bool,
    pub no_summary: bool,
    pub no_encrypted: bool,
    /// Insists on reasoning, or on a signature, for replies that came from elsewhere.
    pub fill_reasoning: bool,
    pub fill_signature: bool,
    /// Does not want to see `reasoning` again.
    pub no_reasoning: bool,
    /// vLLM without a parser for tool calls: the model gets the tools, and we find the calls in its text.
    pub calls_in_text: bool,
    pub no_pictures: bool,
    pub no_pdfs: bool,
    pub max_pictures: Option<u32>,
    pub old: Old,
}

/// What to do with the reasoning in earlier replies. It is tied to everything before it, so once the engine shortens
/// an old output, some servers refuse it on every later request. This is about one conversation, so it is remembered
/// there: the first reply after a decision carries it in its private data.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Old {
    /// Ask the server to drop what no longer fits.
    pub drop: bool,
    /// Leave the reasoning out of every message before this one.
    pub strip_before: usize,
}

const DECISION: &str = "old_thinking";

impl Old {
    pub const ALL: usize = usize::MAX;

    /// What was decided earlier in this conversation.
    fn recall(messages: &[Message], wire: &str) -> Self {
        let mut old = Self::default();
        for (i, message) in messages.iter().enumerate() {
            let Message::Assistant {
                opaque: Some(o), ..
            } = message
            else {
                continue;
            };
            match o[DECISION].as_str() {
                _ if o["kind"] != wire => {}
                Some("drop") => old.drop = true,
                Some("strip") => {
                    old = Self {
                        drop: false,
                        strip_before: i,
                    }
                }
                _ => {}
            }
        }
        old
    }

    fn remember(self, reply: &mut Reply, wire: &str) {
        let decision = if self.strip_before == Self::ALL {
            "strip"
        } else {
            "drop"
        };
        let opaque = reply.opaque.get_or_insert_with(|| json!({"kind": wire}));
        opaque[DECISION] = decision.into();
    }
}

/// Everything that goes into one request.
pub(crate) struct Ask<'a> {
    pub config: &'a Config,
    pub effort: Option<&'a str>,
    pub req: &'a Request,
    /// The pictures and documents in `req`.
    pub files: &'a Files,
    pub quirks: Quirks,
    /// Paid by the plan of an account, which not everything can be used with.
    pub plan: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Failure {
    /// In full, as it may name what to change. Cut and cleaned before anyone sees it.
    pub message: String,
    /// Our advice, shown after the message.
    pub hint: &'static str,
    pub retry: bool,
    pub status: Option<StatusCode>,
    pub wait: Option<Duration>,
    /// There was no connection at all.
    pub unreachable: bool,
    /// The user wants another try now.
    pub hurried: bool,
}

impl Failure {
    pub fn new(message: impl Into<String>, retry: bool) -> Self {
        Self {
            message: message.into(),
            retry,
            ..Self::default()
        }
    }

    pub fn cut_off() -> Self {
        Self::new("the connection closed before the reply was complete", true)
    }
}

pub(crate) enum Flow {
    More,
    /// The reply is complete, but usage numbers may still follow.
    Ending,
    Done,
}

pub(crate) trait Decoder: Send {
    fn event(&mut self, event: &sse::Event, out: &mut Vec<Delta>) -> Result<Flow, Failure>;
    /// Called once the stream is over. Fails if the reply was cut off.
    fn finish(self: Box<Self>, out: &mut Vec<Delta>) -> Result<Reply, Failure>;
    fn is_ollama(&self) -> bool {
        false
    }
}

pub(crate) trait Wire: Send + Sync {
    /// The "kind" of this wire's private data.
    fn name(&self) -> &'static str;
    fn url(&self, config: &Config) -> String;
    fn list_url(&self, config: &Config) -> String;
    fn headers(&self, config: &Config) -> Vec<(&'static str, String)>;
    /// A value to add to the `anthropic-beta` header of this request.
    fn beta(&self, _: &Ask) -> Option<&'static str> {
        None
    }
    fn body(&self, ask: &Ask) -> Value;
    fn decoder(&self, ask: &Ask) -> Box<dyn Decoder>;
    /// What to add to the conversation so that the model goes on after `said`, where its reply broke off. None when the
    /// provider has no documented way.
    fn go_on(&self, _: &Config, _said: &str) -> Option<Message> {
        None
    }
    /// Note in `quirks` what this "bad request" message complains about, if we know how to do without it.
    fn learn(&self, message: &str, config: &Config, quirks: &mut Quirks);
}

fn wire(config: &Config) -> Box<dyn Wire> {
    match config.kind {
        Kind::Anthropic => Box::new(anthropic::Anthropic),
        Kind::Responses => Box::new(responses::Responses),
        Kind::OpenAi if host(config) == "api.openai.com" => Box::new(responses::Responses),
        Kind::OpenAi => Box::new(openai::OpenAi),
    }
}

pub(crate) fn bearer(config: &Config) -> Vec<(&'static str, String)> {
    let key = config.api_key.as_ref();
    key.map(|k| ("authorization", format!("Bearer {k}")))
        .into_iter()
        .collect()
}

/// What every model on one server has in common.
#[derive(Clone)]
pub(crate) struct Shared(Arc<Common>);

struct Common {
    wire: Box<dyn Wire>,
    client: Client,
    url: Url,
    list_url: Url,
    headers: HeaderMap,
    secrets: Vec<String>,
    /// As the user gave it, without a password in it.
    address: String,
    login: Option<Arc<dyn Login>>,
    /// The token of `login` that was sent last, which must not show up in an error either.
    token: Mutex<String>,
    /// By model, as models on one server differ.
    quirks: Mutex<HashMap<String, Quirks>>,
    shelf: Shelf,
    /// The server is on this machine.
    here: bool,
    /// Or at least on this network.
    near: bool,
    ollama: AtomicBool,
    /// Asked for the list of models, for their sizes and prices.
    listed: AtomicBool,
}

impl Shared {
    pub fn new(config: &Config, login: Option<Arc<dyn Login>>) -> anyhow::Result<Self> {
        let wire = wire(config);
        let shown = without_login(&config.base_url);
        let parse =
            |url: String| Url::parse(&url).with_context(|| format!("bad base URL: {shown}"));
        let url = parse(wire.url(config))?;
        if !matches!(url.scheme(), "http" | "https") {
            bail!("the base URL must start with http:// or https://: {shown}");
        }
        let mut headers = HeaderMap::new();
        let own = wire.headers(config);
        let own = own.iter().map(|(n, v)| (*n, v.as_str()));
        let extra = config.headers.iter().map(|(n, v)| (n.as_str(), v.as_str()));
        for (name, value) in own.chain(extra) {
            let bad =
                || format!("the value for the {name:?} header (or the API key) has odd characters");
            let mut value = HeaderValue::from_str(value).ok().with_context(bad)?;
            value.set_sensitive(true);
            let name = HeaderName::from_bytes(name.as_bytes())
                .with_context(|| format!("bad header name {name:?}"))?;
            headers.insert(name, value);
        }
        let (here, near) = distance(&host(config));
        let mut client = Client::builder()
            .connect_timeout(Duration::from_secs(20))
            // Notices a dead connection, such as after the machine slept.
            .tcp_keepalive(Duration::from_secs(30))
            // A redirect would carry headers such as x-api-key to another host.
            .redirect(reqwest::redirect::Policy::none());
        if here {
            // The proxy in the environment is for the outside.
            client = client.no_proxy();
        }
        let client = client.build()?;
        Ok(Self(Arc::new(Common {
            list_url: parse(wire.list_url(config))?,
            secrets: secrets(config, &url),
            address: shown,
            login,
            token: Mutex::default(),
            wire,
            client,
            url,
            headers,
            quirks: Mutex::default(),
            shelf: Shelf::default(),
            here,
            near,
            ollama: AtomicBool::new(ollama::usual(config)),
            listed: AtomicBool::new(false),
        })))
    }

    pub async fn list_models(&self, config: &Config) -> anyhow::Result<Vec<ModelInfo>> {
        if self.0.login.is_some() {
            bail!("{NO_LIST}: an account has a list of its own");
        }
        let get = async {
            let request = self.0.client.get(self.0.list_url.clone());
            let sent = request.headers(self.0.headers.clone()).send().await;
            let mut response = sent.map_err(broken)?;
            if !response.status().is_success() {
                return Err(refused(response).await);
            }
            let mut body = vec![];
            while let Some(bytes) = response.chunk().await.map_err(broken)? {
                body.extend_from_slice(&bytes);
                if body.len() > MAX_LIST {
                    return Err(Failure::new("the answer is too large", false));
                }
            }
            let body: Option<Value> = serde_json::from_slice(&body).ok();
            body.and_then(|v| models::parse_list(config, &v))
                .ok_or_else(|| Failure::new("the server sent something else", false))
        };
        self.0.listed.store(true, Ordering::Relaxed);
        match timeout(LIST_TIMEOUT, get).await {
            Ok(Ok(list)) => {
                list.iter().for_each(|m| models::learn(config, m));
                Ok(list)
            }
            Ok(Err(f)) => bail!("{NO_LIST}: {}", self.0.say(&f)),
            Err(_) => bail!(
                "{NO_LIST}: no answer for {} s from {}",
                LIST_TIMEOUT.as_secs(),
                self.0.address
            ),
        }
    }

    /// See `Server::inspect`.
    pub async fn inspect(&self, config: &Config) -> (ModelInfo, Vec<String>) {
        if self.0.ollama.load(Ordering::Relaxed)
            && let Some(answer) = self.0.ask_ollama(config).await
        {
            return match answer {
                Ok(found) => {
                    let warnings = found.warnings();
                    (found.info, warnings)
                }
                Err(why) => (models::model_info(config), vec![why]),
            };
        }
        let info = models::model_info(config);
        if info.context.is_some() || self.0.login.is_some() {
            return (info, vec![]);
        }
        let list = self.list_models(config).await;
        let info = models::model_info(config);
        let model = &config.model;
        let warnings = match list {
            Err(e) => vec![format!("{e:#}")],
            Ok(list) if !list.is_empty() && !list.iter().any(|m| m.id == *model) => {
                let mut why = format!("The server does not list a model called {model}.");
                // With an address of its own in the config, there is no provider in front of the name.
                let bare = model.split_once('/').map(|(_, rest)| rest);
                if let Some(name) = bare.filter(|b| list.iter().any(|m| m.id == **b)) {
                    why += &format!(
                        " It has {name}, so write the name without what is before the slash."
                    );
                }
                vec![why]
            }
            Ok(_) if info.tools == Some(false) => vec![format!(
                "{model} cannot call tools, so it cannot read or change files. Choose another model."
            )],
            Ok(_) => vec![],
        };
        (info, warnings)
    }
}

/// Whether a host is this machine, and whether it is on this network.
fn distance(host: &str) -> (bool, bool) {
    if host == "localhost" || host.ends_with(".localhost") {
        return (true, true);
    }
    match host.trim_matches(['[', ']']).parse() {
        Ok(IpAddr::V4(ip)) => (ip.is_loopback(), ip.is_loopback() || ip.is_private()),
        Ok(IpAddr::V6(ip)) => (
            ip.is_loopback(),
            ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
        ),
        Err(_) => (false, host.ends_with(".local")),
    }
}

impl Common {
    /// The failure as the user may see it. Some servers repeat the key in their error, so this is cleaned first:
    /// cutting first could leave half a key that is no longer recognised.
    fn say(&self, failure: &Failure) -> String {
        let mut message = plain_limit(&failure.message).unwrap_or(failure.message.clone());
        let mut hint = failure.hint;
        if let Some(login) = &self.login {
            if let Some(plain) = login.explain(&message) {
                return plain;
            }
            let token = self.token.lock().unwrap_or_else(|e| e.into_inner());
            if !token.is_empty() {
                message = message.replace(token.as_str(), "[hidden]");
            }
            if hint == CHECK_KEY {
                hint = "";
            }
        }
        let hide = |text: String| {
            let secrets = self.secrets.iter();
            secrets.fold(text, |m, s| m.replace(s.as_str(), "[hidden]"))
        };
        short(&hide(message)) + hint + &hide(self.place(failure))
    }

    /// Where the request went, when that may be what is wrong.
    fn place(&self, failure: &Failure) -> String {
        let address = self.address.trim_end_matches('/');
        if failure.unreachable {
            return match self.here {
                true => format!(" (is the server running? Tried {address})"),
                false => format!(" (tried {address})"),
            };
        }
        // A model that is not there says so by its name, and then the address is right.
        let known = failure.message.to_lowercase().contains("model");
        if failure.status != Some(StatusCode::NOT_FOUND) || known {
            return String::new();
        }
        let path = self.url.path();
        let versioned = path.split('/').any(|p| {
            let digits = p.strip_prefix('v').unwrap_or("");
            digits.starts_with(|c: char| c.is_ascii_digit())
        });
        if versioned {
            return format!(" (tried {address})");
        }
        format!(" (tried {address}. Most servers want /v1 at the end: {address}/v1)")
    }

    /// Puts the token of an account into the headers, and gives it back. None where a key does that.
    async fn sign(
        &self,
        headers: &mut HeaderMap,
        refused: Option<&str>,
    ) -> Result<Option<String>, Failure> {
        let Some(login) = &self.login else {
            return Ok(None);
        };
        let token = login.token(refused).await;
        let token = token.map_err(|e| Failure::new(e.message, e.retry))?;
        let value = HeaderValue::from_str(&format!("Bearer {token}"));
        let mut value = value
            .map_err(|_| Failure::new("the sign-in gave a token with odd characters", false))?;
        value.set_sensitive(true);
        headers.insert("authorization", value);
        self.token
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone_from(&token);
        Ok(Some(token))
    }

    async fn ask_ollama(&self, config: &Config) -> Option<Result<ollama::Found, String>> {
        let answer = ollama::ask(&self.client, &self.headers, config).await;
        if let Some(Ok(found)) = &answer {
            models::learn(config, &found.info);
        }
        answer
    }

    fn quirks(&self) -> std::sync::MutexGuard<'_, HashMap<String, Quirks>> {
        self.quirks.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Everything that must not show up in an error, longest first, as one may be part of another.
fn secrets(config: &Config, url: &Url) -> Vec<String> {
    let mut all: Vec<String> = vec![];
    all.extend(config.api_key.clone());
    all.extend(url.password().map(str::to_string));
    for (_, value) in &config.headers {
        all.push(value.clone());
        // The key in "Bearer <key>" may be repeated alone.
        all.extend(value.split_whitespace().map(str::to_string));
    }
    all.retain(|s| s.len() >= 6 && !s.eq_ignore_ascii_case("bearer"));
    // Inside JSON that is shown as it came.
    let escaped = all.iter().map(|s| json!(s).to_string());
    let escaped: Vec<_> = escaped.map(|s| s[1..s.len() - 1].to_string()).collect();
    all.extend(escaped);
    all.sort_by_key(|s| std::cmp::Reverse(s.len()));
    all.dedup();
    all
}

pub(crate) struct Http {
    config: Config,
    effort: Option<String>,
    timing: Timing,
    shared: Shared,
    hurry: Notify,
}

/// The text of a reply that is already out. It may take more than one request to complete it.
#[derive(Default)]
struct Said {
    all: String,
    /// The start of a continuation, until it is clear how much of it repeats what was said.
    held: String,
    joining: bool,
}

impl Said {
    /// Before each request.
    fn begin(&mut self) {
        self.held.clear();
        self.joining = !self.all.is_empty();
    }

    /// Takes a piece of the reply and returns what is new.
    fn add(&mut self, piece: &str) -> String {
        self.held += piece;
        if self.joining && self.could_repeat() {
            return String::new();
        }
        self.flush()
    }

    fn could_repeat(&self) -> bool {
        let shorter = self.all.char_indices().map(|(i, _)| &self.all[i..]);
        shorter
            .take_while(|tail| tail.len() > self.held.len())
            .any(|tail| tail.starts_with(&self.held))
    }

    fn flush(&mut self) -> String {
        let mut new = std::mem::take(&mut self.held);
        if std::mem::take(&mut self.joining) {
            new.drain(..repeated(&self.all, &new));
        }
        self.all += &new;
        new
    }
}

/// How much of the start of `next` only repeats the end of `before`. A few letters may well be meant.
fn repeated(before: &str, next: &str) -> usize {
    let ends = next.char_indices().map(|(i, c)| i + c.len_utf8());
    let same = ends.filter(|n| before.ends_with(&next[..*n]));
    let space = before.len() - before.trim_end().len();
    same.filter(|n| *n >= 12 || *n == space).max().unwrap_or(0)
}

/// A reply that broke off after part of it was out.
#[derive(Clone, Debug)]
pub struct Interrupted {
    pub reason: String,
    /// The text that had arrived.
    pub received: String,
    /// Asking again may well work, as after a broken connection.
    pub temporary: bool,
}

impl fmt::Display for Interrupted {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let skip = self.received.chars().count().saturating_sub(200);
        let tail: String = self.received.chars().skip(skip).collect();
        let dots = if skip > 0 { "..." } else { "" };
        write!(
            f,
            "The reply broke off: {}. This had arrived: \"{dots}{}\". No tool of this reply was run. Prompt again to go on.",
            self.reason,
            tail.trim()
        )
    }
}

impl std::error::Error for Interrupted {}

/// The server refused a request because the conversation does not fit into the context of the model. Nothing was said.
#[derive(Clone, Debug)]
pub struct TooLong {
    /// For the user, with what to do.
    pub reason: String,
    /// How many tokens fit, where the server says so.
    pub limit: Option<usize>,
}

impl fmt::Display for TooLong {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for TooLong {}

impl Http {
    pub fn new(config: Config, effort: Option<String>, timing: Timing, shared: Shared) -> Self {
        Self {
            config,
            effort,
            timing,
            shared,
            hurry: Notify::new(),
        }
    }

    async fn run(&self, mut req: Request, out: &mpsc::Sender<Delta>) -> anyhow::Result<Reply> {
        let common = &*self.shared.0;
        let wire = common.wire.name();
        let model = &self.config.model;
        self.look_up(&req).await?;
        let mut quirks = common.quirks().get(model).copied().unwrap_or_default();
        quirks.old = Old::recall(&req.messages, wire);
        let recalled = quirks.old;
        let asked_for = req.messages.len();
        let mut said = Said::default();
        let (mut tried, mut waited, mut blamed) = (0, Duration::ZERO, false);
        loop {
            req.messages.truncate(asked_for);
            let resumed = !said.all.is_empty();
            if resumed {
                req.messages
                    .extend(common.wire.go_on(&self.config, &said.all));
            }
            said.begin();
            let mut room = Room::of(&self.config);
            room.pictures &= !quirks.no_pictures;
            room.pdfs &= !quirks.no_pdfs;
            room.count = room
                .count
                .min(quirks.max_pictures.unwrap_or(u32::MAX) as usize);
            let files = common.shelf.attach(&req.messages, room, model).await?;
            let ask = Ask {
                config: &self.config,
                effort: self.effort.as_deref(),
                req: &req,
                files: &files,
                quirks,
                plan: common.login.is_some(),
            };
            let failure = match self.attempt(&ask, out, &mut said).await {
                Ok(mut reply) => {
                    if resumed {
                        reply.text = said.all;
                        // Signed over a request that will never be sent again.
                        reply.opaque = None;
                    }
                    if quirks.old != recalled {
                        quirks.old.remember(&mut reply, wire);
                    }
                    quirks.old = Old::default();
                    common.quirks().insert(model.clone(), quirks);
                    if common.ollama.load(Ordering::Relaxed) {
                        // Only now is it sure to be in memory.
                        self.fits_ollama(&req).await?;
                    }
                    return Ok(reply);
                }
                Err(f) => f,
            };
            let message = common.say(&failure);
            let status = failure.status.map_or(0, |s| s.as_u16());
            if matches!(status, 400 | 404 | 413 | 415 | 422) {
                let complaint = media::complaint(&failure.message, files.kinds());
                let news = match complaint {
                    None => false,
                    Some(Complaint::NoPictures) => {
                        !std::mem::replace(&mut quirks.no_pictures, true)
                    }
                    Some(Complaint::NoPdfs) => !std::mem::replace(&mut quirks.no_pdfs, true),
                    Some(Complaint::AtMost(n)) => quirks.max_pictures.replace(n) != Some(n),
                    Some(Complaint::Bad) => {
                        let again = std::mem::replace(&mut blamed, true);
                        common.shelf.blame(&files, &message, again)
                    }
                };
                if news {
                    continue;
                }
            }
            if matches!(status, 400 | 422) {
                let before = quirks;
                common
                    .wire
                    .learn(&failure.message, &self.config, &mut quirks);
                if quirks != before {
                    continue;
                }
            }
            let stop = |reason: String, temporary: bool| {
                if said.all.is_empty() && failure.hint == TOO_LONG {
                    let limit = limit_in(&failure.message);
                    return TooLong { reason, limit }.into();
                }
                if said.all.is_empty() {
                    return anyhow!(reason);
                }
                let received = said.all.clone();
                Interrupted {
                    reason,
                    received,
                    temporary,
                }
                .into()
            };
            let stuck =
                !said.all.is_empty() && common.wire.go_on(&self.config, &said.all).is_none();
            if stuck || !failure.retry {
                return Err(stop(message, failure.retry));
            }
            let asked = failure.wait.unwrap_or_default();
            if asked < LIMIT && tried == self.timing.retries {
                let why = format!("{message} (gave up after {} tries)", tried + 1);
                return Err(stop(why, false));
            }
            if asked > Duration::ZERO && waited + asked.min(HALF) > self.timing.longest_wait {
                let long = span(asked);
                let why = format!("{message} (the server asks to wait {long})");
                return Err(stop(why, false));
            }
            if failure.hurried {
                continue;
            }
            let pause = self.pause(asked, tried);
            let start = clock();
            let hurried = self.wait(pause, &message, out).await;
            if asked > Duration::ZERO {
                waited += clock().saturating_sub(start);
            }
            if asked < LIMIT && !hurried {
                tried += 1;
            }
        }
    }

    /// Finds out what must be known before the request is sent.
    async fn look_up(&self, req: &Request) -> anyhow::Result<()> {
        let common = &*self.shared.0;
        if common.ollama.load(Ordering::Relaxed) {
            self.fits_ollama(req).await?;
        }
        if host(&self.config) == "openrouter.ai" && !common.listed.swap(true, Ordering::Relaxed) {
            // What each model costs and takes. Only needed at once if there are files.
            let (shared, config) = (self.shared.clone(), self.config.clone());
            let list = tokio::spawn(async move {
                let _ = shared.list_models(&config).await;
            });
            if req
                .messages
                .iter()
                .any(|m| matches!(m, Message::Files { .. }))
            {
                let _ = list.await;
            }
        }
        Ok(())
    }

    /// An error if Ollama would cut off the conversation.
    async fn fits_ollama(&self, req: &Request) -> anyhow::Result<()> {
        let small = |context| ollama::too_small(context, &self.config.model, req);
        let known = models::model_info(&self.config).context;
        if known.is_some_and(|c| small(c).is_none()) {
            return Ok(());
        }
        // It may have been started again with other settings.
        let answer = self.shared.0.ask_ollama(&self.config).await;
        let context = answer.and_then(|a| a.ok()?.info.context);
        match context.and_then(small) {
            Some(reason) => {
                let limit = context.map(|c| c as usize);
                Err(TooLong { reason, limit }.into())
            }
            None => Ok(()),
        }
    }

    /// Waits, and says so. True when the user ended it.
    async fn wait(&self, time: Duration, reason: &str, out: &mpsc::Sender<Delta>) -> bool {
        let hurry = self.hurry.notified();
        tokio::pin!(hurry);
        // From here on `hurry` counts, even before the first poll.
        hurry.as_mut().enable();
        let until = clock().saturating_add(time);
        let wait = Delta::Wait {
            seconds: time.as_secs_f64().ceil() as u64,
            reason: reason.into(),
        };
        let _ = out.send(wait).await;
        // Timers stand still while the machine sleeps, so this looks at the clock now and then.
        loop {
            let left = until.saturating_sub(clock());
            if left.is_zero() {
                return false;
            }
            tokio::select! {
                _ = &mut hurry => return true,
                _ = tokio::time::sleep(left.min(Duration::from_secs(10))) => {}
            }
        }
    }

    async fn attempt(
        &self,
        ask: &Ask<'_>,
        out: &mpsc::Sender<Delta>,
        said: &mut Said,
    ) -> Result<Reply, Failure> {
        let common = &*self.shared.0;
        let idle = self.timing.idle;
        let first = if common.near {
            idle.max(self.timing.load)
        } else {
            idle
        };
        let mut headers = common.headers.clone();
        if let Some(beta) = common.wire.beta(ask) {
            // The user may have asked for others.
            let value = match headers.get("anthropic-beta").map(|v| v.to_str()) {
                Some(Ok(set)) => HeaderValue::from_str(&format!("{set},{beta}")).ok(),
                _ => None,
            };
            let value = value.unwrap_or(HeaderValue::from_static(beta));
            headers.insert("anthropic-beta", value);
        }
        let body = common.wire.body(ask);
        let mut not_accepted = None;
        let mut response = loop {
            let token = common.sign(&mut headers, not_accepted.as_deref()).await?;
            let sending = common
                .client
                .post(common.url.clone())
                .headers(headers.clone())
                .json(&body)
                .send();
            let sent = timeout(first, sending).await.map_err(|_| silent(first))?;
            let response = sent.map_err(|e| {
                let mut failure = broken(e);
                failure.retry &= !(failure.unreachable && common.here);
                failure
            })?;
            // The token may have been ended early. Another one is tried once.
            if response.status() != StatusCode::UNAUTHORIZED || not_accepted.is_some() {
                break response;
            }
            match token {
                Some(token) => not_accepted = Some(token),
                None => break response,
            }
        };
        if !response.status().is_success() {
            return Err(refused(response).await);
        }
        not_a_stream(&mut response).await?;

        let mut parser = sse::Parser::default();
        let mut decoder = common.wire.decoder(ask);
        let (mut begun, mut ending, mut over) = (false, false, false);
        // Whether the user has seen a part of this answer.
        let mut spoke = !said.all.is_empty();
        while !over {
            // Some servers keep the connection open after the last event.
            let wait = match (ending, begun) {
                (true, _) => idle.min(Duration::from_secs(3)),
                (_, true) if spoke => idle.min(STALLED),
                (_, true) => idle,
                _ => first,
            };
            let tell = (spoke && !ending).then_some(out);
            let events = match self.piece(&mut response, wait, tell).await {
                Ok(Some(bytes)) => parser.push(&bytes),
                Ok(None) => {
                    over = true;
                    parser.finish().into_iter().collect()
                }
                Err(_) if ending => break,
                Err(e) => return Err(e),
            };
            if parser.pending() > MAX_EVENT {
                return Err(Failure::new("the server sent an endless event", false));
            }
            for event in events {
                begun = true;
                let mut deltas = vec![];
                let flow = decoder.event(&event, &mut deltas);
                spoke |= !deltas.is_empty();
                pass(deltas, out, said).await;
                match flow? {
                    Flow::More => {}
                    Flow::Ending => ending = true,
                    Flow::Done => {
                        over = true;
                        break;
                    }
                }
            }
        }
        if decoder.is_ollama() {
            common.ollama.store(true, Ordering::Relaxed);
        }
        let mut deltas = vec![];
        let reply = decoder.finish(&mut deltas);
        pass(deltas, out, said).await;
        if reply.is_ok() {
            let rest = said.flush();
            if !rest.is_empty() {
                let _ = out.send(Delta::Text(rest)).await;
            }
        }
        reply
    }

    /// The next piece of an answer, None at its end. With `tell` the user hears of it when nothing comes, and can end the
    /// wait.
    async fn piece(
        &self,
        response: &mut Response,
        wait: Duration,
        tell: Option<&mpsc::Sender<Delta>>,
    ) -> Result<Option<Vec<u8>>, Failure> {
        let next = async {
            let bytes = response.chunk().await.map_err(broken)?;
            Ok(bytes.map(|b| b.to_vec()))
        };
        tokio::pin!(next);
        let mut left = wait;
        let hurry = self.hurry.notified();
        tokio::pin!(hurry);
        let quiet = QUIET.min(wait / 2);
        let tell = tell.filter(|_| quiet >= Duration::from_secs(1));
        if let Some(out) = tell {
            if let Ok(piece) = timeout(quiet, &mut next).await {
                return piece;
            }
            left -= quiet;
            hurry.as_mut().enable();
            let wait = Delta::Wait {
                seconds: left.as_secs_f64().ceil() as u64,
                reason: format!("no word from the server for {}", span(quiet)),
            };
            let _ = out.send(wait).await;
        }
        tokio::select! {
            piece = timeout(left, next) => piece.unwrap_or_else(|_| Err(silent(wait))),
            _ = hurry, if tell.is_some() => Err(Failure {
                hurried: true,
                ..Failure::new("the server had stopped in the middle of its answer", true)
            }),
        }
    }

    /// How long to wait before the next try. Never less than the server asks for, never nothing, and never the same
    /// for everyone: lanes of a race fail together and should not come back together.
    fn pause(&self, asked: Duration, tried: u32) -> Duration {
        let random = RandomState::new().build_hasher().finish() % 1000;
        let random = random as f64 / 1000.0;
        if asked > Duration::ZERO {
            return asked + self.timing.backoff.mul_f64(0.1 + random * 0.9);
        }
        let full = self.timing.backoff.saturating_mul(1 << tried.min(10));
        full.min(self.timing.longest_wait.min(Duration::from_secs(30)))
            .mul_f64(0.75 + random / 4.0)
    }
}

/// So that adding waits up can never overflow.
const HALF: Duration = Duration::from_secs(u64::MAX / 4);

async fn pass(deltas: Vec<Delta>, out: &mpsc::Sender<Delta>, said: &mut Said) {
    for delta in deltas {
        let delta = match delta {
            Delta::Text(text) => Delta::Text(said.add(&text)),
            other => other,
        };
        if let Delta::Text(text) | Delta::Thinking(text) = &delta
            && !text.is_empty()
        {
            // Nobody listening is fine: the full reply is still returned.
            let _ = out.send(delta).await;
        }
    }
}

/// Some servers answer "200 OK" with an error, and a wrong address may lead to a web page.
async fn not_a_stream(response: &mut Response) -> Result<(), Failure> {
    let kind = response.headers().get("content-type");
    let kind = kind.and_then(|k| k.to_str().ok()).unwrap_or_default();
    if kind.starts_with("text/html") {
        return Err(Failure::new(
            "the server sent a web page, so the base URL is not that of an API",
            false,
        ));
    }
    if !kind.starts_with("application/json") {
        return Ok(());
    }
    let body = some(response).await;
    let body: Value = serde_json::from_str(&body).unwrap_or_default();
    Err(match body.get("error").is_some_and(|e| !e.is_null()) {
        true => stream_error(&body),
        false => Failure::new("the server does not stream its reply", false),
    })
}

const CHECK_KEY: &str = " (check the API key)";
const TOO_LONG: &str = " (the conversation is too long for this model: compact it, or choose a model with a larger context)";

/// The start of a body, which is enough to read an error.
async fn some(response: &mut Response) -> String {
    let mut body = vec![];
    while body.len() < MAX_ERROR_BODY
        && let Ok(Ok(Some(bytes))) = timeout(Duration::from_secs(10), response.chunk()).await
    {
        body.extend_from_slice(&bytes);
    }
    String::from_utf8_lossy(&body).into_owned()
}

/// Turns an error response into a failure.
async fn refused(mut response: Response) -> Failure {
    let status = response.status();
    let headers = response.headers().clone();
    let body = some(&mut response).await;
    let said = match serde_json::from_str::<Value>(&body) {
        Ok(v) => error_text(&v).unwrap_or_else(|| body.to_string()),
        Err(_) => body.to_string(),
    };
    let hint = match status.as_u16() {
        400..=499 if !advice(&body).is_empty() => advice(&body),
        401 | 403 => CHECK_KEY,
        404 if body.to_lowercase().contains("model") => " (check the model name)",
        300..=399 => " (the base URL redirects; use the final one)",
        _ => "",
    };
    let (retry, wait) = retry_hints(status.as_u16(), &headers);
    let said = if said.trim().is_empty() {
        "no details given"
    } else {
        said.trim()
    };
    Failure {
        message: format!("{}: {said}", status.as_u16()),
        hint,
        retry: retry && !hopeless(&body),
        status: Some(status),
        wait: wait.or_else(|| wait_in(&body)),
        ..Failure::default()
    }
}

/// The one number that counts in the long text about a rate limit, such as "429: the limit of 7,000 tokens a minute is reached".
fn plain_limit(said: &str) -> Option<String> {
    let low = said.strip_prefix("429")?.to_lowercase();
    let (unit, period) = ["request", "token"].into_iter().find_map(|unit| {
        let (_, rest) = low.split_once(&format!("{unit}s per "))?;
        let period = rest.split(|c: char| !c.is_alphabetic()).next()?;
        ["second", "minute", "hour", "day", "month"]
            .contains(&period)
            .then_some((unit, period))
    })?;
    let number = low.match_indices("limit").find_map(|(i, _)| {
        let rest = low[i + 5..].trim_start_matches([':', ' ']);
        let digits: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == ',')
            .filter(char::is_ascii_digit)
            .collect();
        digits.parse::<u64>().ok().filter(|n| *n > 0)
    })?;
    let digits = number.to_string();
    let mut nice = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            nice.push(',');
        }
        nice.push(c);
    }
    let s = if number == 1 { "" } else { "s" };
    let a = if period == "hour" { "an" } else { "a" };
    Some(format!(
        "429: the limit of {nice} {unit}{s} {a} {period} is reached"
    ))
}

/// What to do about refusals that many people meet.
fn advice(said: &str) -> &'static str {
    let said = said.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| said.contains(w));
    if has(&[
        "prompt is too long",
        "context_length_exceeded",
        "maximum context length",
        "context window",
        "available context size",
        "input is too long",
    ]) {
        TOO_LONG
    } else if has(&[
        "not support tools",
        "support tool use",
        "not support function",
    ]) {
        " (this model cannot call tools, which are needed to read and change files: choose another one)"
    } else if has(&["restricted to byok"]) {
        " (your OpenRouter workspace is set to use only keys of other companies that you stored there, so no other model \
         works, free ones included: change that in its settings, or choose another provider with /model)"
    } else if has(&["perday"]) {
        " (the limit for today is used up; it starts anew at midnight Pacific time)"
    } else if has(&["limit: 0"]) {
        " (this model is not part of your plan: choose another one)"
    } else {
        ""
    }
}

/// How many tokens fit, as the usual servers say it when there are too many.
fn limit_in(said: &str) -> Option<usize> {
    let said = said.to_lowercase();
    let number = |text: &str| {
        let digits: String = text
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == ',')
            .filter(char::is_ascii_digit)
            .collect();
        digits.parse::<usize>().ok().filter(|n| *n > 0)
    };
    // "maximum context length is 8192 tokens", "208310 tokens > 200000 maximum", "available context size (4096 tokens)"
    [
        "context length is ",
        "context length of ",
        "context size (",
        "context window of ",
        "context window is ",
        "tokens > ",
    ]
    .iter()
    .find_map(|mark| number(said.split_once(mark)?.1))
}

/// How long to wait, when only the body says so. Google has a field for it, others a sentence.
fn wait_in(body: &str) -> Option<Duration> {
    let places = [
        ("\"retryDelay\"", true),
        ("try again in ", false),
        ("retry in ", false),
    ];
    let (_, rest, quoted) = places
        .into_iter()
        .find_map(|(mark, quoted)| body.split_once(mark).map(|(a, b)| (a, b, quoted)))?;
    let rest = if quoted {
        rest.split('"').nth(1)?
    } else {
        rest
    };
    duration(rest)
}

/// "1h2m3.5s", "450ms", "20 seconds".
fn duration(text: &str) -> Option<Duration> {
    let mut rest = text;
    let mut seconds = 0.0;
    let mut found = false;
    loop {
        let digits = rest.len()
            - rest
                .trim_start_matches(|c: char| c.is_ascii_digit() || c == '.')
                .len();
        let Ok(number) = rest[..digits].trim_end_matches('.').parse::<f64>() else {
            break;
        };
        let after = rest[digits..].trim_start_matches(' ');
        let word = after.len()
            - after
                .trim_start_matches(|c: char| c.is_ascii_alphabetic())
                .len();
        seconds += number
            * match &after[..word] {
                "ms" => 0.001,
                "s" | "sec" | "second" | "seconds" => 1.0,
                "m" | "min" | "minute" | "minutes" => 60.0,
                "h" | "hour" | "hours" => 3600.0,
                _ => break,
            };
        found = true;
        rest = &after[word..];
    }
    found.then(|| Duration::try_from_secs_f64(seconds).ok())?
}

/// For people.
fn span(time: Duration) -> String {
    let s = time.as_secs();
    match s {
        0..120 => format!("{s} s"),
        120..7200 => format!("{} min", s.div_ceil(60)),
        7200..172_800 => format!("{} h {} min", s / 3600, s % 3600 / 60),
        _ => format!("{} days", s / 86_400),
    }
}

/// Whether to try again, and how long the server wants us to wait first.
fn retry_hints(status: u16, headers: &HeaderMap) -> (bool, Option<Duration>) {
    let header = |name: &str| headers.get(name)?.to_str().ok().map(str::trim);
    let ms = header("retry-after-ms").and_then(|v| v.parse().ok());
    let after = ms
        .map(Duration::from_millis)
        .or_else(|| retry_after(header("retry-after")?));
    // OpenRouter sends this one where it leaves out the usual one. The headers of OpenAI and others that end in
    // -requests or -tokens are not meant for this.
    let reset = || match status {
        429 | 503 => reset_at(header("x-ratelimit-reset")?),
        _ => None,
    };
    let retry = match header("x-should-retry") {
        Some("true") => true,
        Some("false") => false,
        // OpenRouter: wait for requests under way to be paid. Without the header the account is out of credit.
        _ if status == 402 => after.is_some(),
        _ => matches!(status, 408 | 409 | 429 | 500..),
    };
    (retry, after.or_else(reset))
}

/// Limits that waiting a little does not lift, though some look like a rate limit.
fn hopeless(error: &str) -> bool {
    [
        // Gemini: for the day, and for models that are not in the free tier.
        "PerDay",
        "limit: 0",
        "insufficient_quota",
        "credit_balance_exhausted",
        "spend_limit",
        "organization_usage_limit_exceeded",
        // Nothing says when a ChatGPT plan can be used again.
        "subscription_sharing_usage_limit_exceeded",
    ]
    .iter()
    .any(|code| error.contains(code))
}

#[async_trait]
impl Provider for Http {
    fn name(&self) -> String {
        self.config.model.clone()
    }

    fn hurry(&self) {
        self.hurry.notify_waiters();
    }

    async fn reply(
        &self,
        req: Request,
        out: mpsc::Sender<Delta>,
        cancel: CancellationToken,
    ) -> anyhow::Result<Reply> {
        // Dropping `run` closes the connection, whatever it was waiting for.
        tokio::select! {
            biased;
            _ = cancel.cancelled() => bail!("cancelled"),
            reply = self.run(req, &out) => reply,
        }
    }
}

fn silent(time: Duration) -> Failure {
    let why = format!("no answer from the server for {}", span(time));
    Failure::new(why, true)
}

/// Time that nobody can set, and that goes on while the machine sleeps.
fn clock() -> Duration {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
    Duration::new(now.tv_sec.max(0) as u64, now.tv_nsec as u32)
}

fn broken(e: reqwest::Error) -> Failure {
    let (retry, unreachable) = (!e.is_builder(), e.is_connect());
    // The URL may hold a login.
    let e = e.without_url();
    // The innermost cause says it best. The others only repeat which part of the program noticed.
    let mut cause: &dyn std::error::Error = &e;
    while let Some(source) = cause.source() {
        cause = source;
    }
    Failure {
        unreachable,
        ..Failure::new(format!("connection failed: {cause}"), retry)
    }
}

fn retry_after(value: &str) -> Option<Duration> {
    if let Ok(seconds) = value.parse::<f64>() {
        // Too many to count is still a reason to wait.
        return (seconds >= 0.0)
            .then(|| Duration::try_from_secs_f64(seconds).unwrap_or(Duration::MAX));
    }
    let at = httpdate::parse_http_date(value).ok()?;
    Some(at.duration_since(SystemTime::now()).unwrap_or_default())
}

/// A moment in milliseconds since the Unix epoch, or for some servers in seconds, or seconds from now.
fn reset_at(value: &str) -> Option<Duration> {
    let n: f64 = value.parse().ok().filter(|n| *n >= 0.0)?;
    let seconds = match n {
        1e11.. => n / 1000.0,
        1e9.. => n,
        _ => return retry_after(value),
    };
    let at = Duration::try_from_secs_f64(seconds).ok()?;
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    Some(at.saturating_sub(now.unwrap_or_default()))
}

/// The message inside the many shapes of JSON error, with its code when the message does not say it.
fn error_text(v: &Value) -> Option<String> {
    let v = v.get(0).unwrap_or(v);
    let e = v.get("error").filter(|e| !e.is_null()).unwrap_or(v);
    let text = e.as_str().or_else(|| {
        ["message", "detail", "error"]
            .iter()
            .find_map(|k| e.get(k)?.as_str())
    })?;
    let mut text = text.to_string();
    // Aggregators put what the real provider said one level down.
    if let Some(raw) = e.pointer("/metadata/raw").and_then(Value::as_str) {
        text += &format!(": {raw}");
    }
    let code = e.get("code").and_then(Value::as_str);
    if let Some(code) = code.filter(|c| !text.contains(c)) {
        text += &format!(" ({code})");
    }
    Some(text)
}

/// A failure reported inside a stream that had started well.
pub(crate) fn stream_error(v: &Value) -> Failure {
    let e = v.get("error").filter(|e| !e.is_null()).unwrap_or(v);
    let code = e
        .get("code")
        .and_then(|c| c.as_u64().or_else(|| c.as_str()?.parse().ok()));
    let kinds = ["type", "code", "status"];
    let kinds = kinds.iter().filter_map(|k| e.get(k)?.as_str());
    let kinds: Vec<_> = kinds.filter(|k| *k != "error").collect();
    let temporary = [
        "overloaded",
        "api_error",
        "rate_limit",
        "timeout",
        "server_error",
        "unavailable",
        "slow_down",
    ];
    let temporary = matches!(code, Some(408 | 409 | 429 | 500..=599))
        || kinds
            .iter()
            .any(|k| temporary.iter().any(|t| k.contains(t)));
    let broke = kinds.iter().any(|k| hopeless(k));
    let text = error_text(v).unwrap_or_else(|| v.to_string());
    let message = match kinds.first() {
        Some(kind) if !text.contains(kind) => format!("{kind}: {text}"),
        _ => text,
    };
    Failure {
        hint: advice(&message),
        wait: wait_in(&message),
        ..Failure::new(message, temporary && !broke)
    }
}

fn short(text: &str) -> String {
    let text = text.trim();
    match text.char_indices().nth(600) {
        Some((i, _)) => format!("{}...", &text[..i]),
        None => text.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn says_limits_plainly() {
        let groq = "429: Rate limit reached for model `qwen` in organization `org_1` service tier `on_demand` on input tokens per \
                    minute (ITPM): Limit 7000, Used 5490, Requested 4037. Please try again in 21.66s. Need more tokens?";
        assert_eq!(
            plain_limit(groq).unwrap(),
            "429: the limit of 7,000 tokens a minute is reached"
        );
        let gemini = "429: You exceeded your current quota. * Quota exceeded for metric: free_tier_requests, limit: 20, model: \
                      gemini, description: Generate content requests per day limit exceeded on Free Tier.";
        assert_eq!(
            plain_limit(gemini).unwrap(),
            "429: the limit of 20 requests a day is reached"
        );
        assert_eq!(plain_limit("429: The service may be overloaded"), None);
        assert_eq!(plain_limit("400: 5 tokens per minute limit 3"), None);
    }

    #[test]
    fn reads_errors_and_dates() {
        for v in [
            json!({"error": {"message": "no"}}),
            json!([{"error": {"message": "no"}}]),
            json!({"error": "no"}),
            json!({"detail": "no"}),
        ] {
            assert_eq!(error_text(&v).as_deref(), Some("no"));
        }
        assert_eq!(retry_after("2"), Some(Duration::from_secs(2)));
        assert_eq!(retry_after("-1"), None);
        assert_eq!(retry_after("NaN"), None);
        assert_eq!(retry_after("1e99"), Some(Duration::MAX));
        assert_eq!(
            retry_after("Wed, 21 Oct 2015 07:28:00 GMT"),
            Some(Duration::ZERO)
        );
        let soon = httpdate::fmt_http_date(SystemTime::now() + Duration::from_secs(50));
        assert!(retry_after(&soon).unwrap() > Duration::from_secs(40));
        assert!(
            stream_error(&json!({"error": {"type": "overloaded_error", "message": "x"}})).retry
        );
        assert!(stream_error(&json!({"error": {"code": 502, "message": "x"}})).retry);
        assert!(
            !stream_error(&json!({"error": {"type": "invalid_request_error", "message": "x"}}))
                .retry
        );
    }

    #[test]
    fn follows_retry_hints() {
        let hints = |status, headers: &[(&'static str, &str)]| {
            let mut map = HeaderMap::new();
            for (name, value) in headers {
                map.insert(*name, HeaderValue::from_str(value).unwrap());
            }
            retry_hints(status, &map)
        };
        let secs = |n| Some(Duration::from_secs(n));
        for status in [408, 409, 429, 500, 503, 529] {
            assert_eq!(hints(status, &[]), (true, None), "{status}");
        }
        for status in [400, 401, 402, 404, 422, 307] {
            assert_eq!(hints(status, &[]), (false, None), "{status}");
        }
        assert_eq!(hints(402, &[("retry-after", "3")]), (true, secs(3)));
        assert_eq!(
            hints(429, &[("x-should-retry", "false"), ("retry-after", "3")]),
            (false, secs(3))
        );
        assert!(hints(400, &[("x-should-retry", "true")]).0);
        assert_eq!(
            hints(429, &[("retry-after-ms", "1500"), ("retry-after", "9")]).1,
            Some(Duration::from_millis(1500))
        );
        let ms = rw_core::now_ms() + 40_000;
        for reset in [ms.to_string(), (ms / 1000).to_string(), "40".into()] {
            let wait = hints(429, &[("x-ratelimit-reset", &reset)]).1.unwrap();
            assert!(
                (38..=40).contains(&wait.as_secs()),
                "{reset} gives {wait:?}"
            );
            assert_eq!(
                hints(429, &[("x-ratelimit-reset", &reset), ("retry-after", "2")]).1,
                secs(2)
            );
        }
        assert_eq!(
            hints(429, &[("x-ratelimit-reset", "1000000000000")]).1,
            Some(Duration::ZERO)
        );
        assert!(hopeless("{\"code\":\"project_spend_limit_exceeded\"}"));
    }

    #[test]
    fn finds_the_wait_in_the_text() {
        let ms = |n| Some(Duration::from_millis(n));
        for (body, want) in [
            ("{\"details\": [{\"retryDelay\": \"34.5s\"}]}", ms(34_500)),
            ("Please try again in 7m12.5s. Visit", ms(432_500)),
            ("Please try again in 450ms.", ms(450)),
            ("retry in 1h2m", ms(3_720_000)),
            ("try again in 20 seconds", ms(20_000)),
            ("try again in a while", None),
            ("try again in 5 parsecs", None),
            ("slow down", None),
        ] {
            assert_eq!(wait_in(body), want, "{body}");
        }
        assert!(hopeless(
            "{\"quotaId\": \"GenerateRequestsPerDayPerProjectPerModel\"}"
        ));
        assert!(advice("{\"quotaId\": \"RequestsPerDayPerModel\"}").contains("today"));
        for (said, want) in [
            (
                "prompt is too long: 208,310 tokens > 200,000 maximum",
                Some(200_000),
            ),
            (
                "This model's maximum context length is 8192 tokens. However, you requested 9000 tokens (1000 in the \
                 messages, 8000 in the completion).",
                Some(8192),
            ),
            (
                "request (5000 tokens) exceeds the available context size (4096 tokens), try increasing it",
                Some(4096),
            ),
            (
                "Your input exceeds the context window of this model. Please adjust your input and try again.",
                None,
            ),
        ] {
            assert_eq!(limit_in(said), want, "{said}");
            assert_eq!(advice(said), TOO_LONG, "{said}");
        }
        let spans = [5, 119, 432, 7260, 200_000].map(|s| span(Duration::from_secs(s)));
        assert_eq!(spans, ["5 s", "119 s", "8 min", "2 h 1 min", "2 days"]);
    }

    #[test]
    fn knows_what_is_near() {
        for (host, want) in [
            ("localhost", (true, true)),
            ("127.0.0.1", (true, true)),
            ("[::1]", (true, true)),
            ("192.168.1.5", (false, true)),
            ("box.local", (false, true)),
            ("8.8.8.8", (false, false)),
            ("api.openai.com", (false, false)),
            ("localhost.evil.com", (false, false)),
            ("", (false, false)),
        ] {
            assert_eq!(distance(host), want, "{host}");
        }
    }

    #[test]
    fn joins_a_continuation() {
        let join = |before: &str, pieces: &[&str]| {
            let mut said = Said::default();
            said.begin();
            assert_eq!(said.add(before), before);
            said.begin();
            let mut out: String = pieces.iter().map(|p| said.add(p)).collect();
            out += &said.flush();
            assert_eq!(said.all, format!("{before}{out}"));
            out
        };
        // Nothing repeated, a sentence repeated, everything repeated.
        assert_eq!(join("one two ", &["th", "ree"]), "three");
        assert_eq!(
            join("It is the last word", &["the la", "st word", " here"]),
            " here"
        );
        assert_eq!(
            join("A whole sentence.", &["A whole", " sentence. More."]),
            " More."
        );
        // A few letters may be meant, and spaces are not doubled.
        assert_eq!(join("ha", &["ha", "!"]), "ha!");
        assert_eq!(join("one\n", &["\n", "two"]), "two");
        assert_eq!(
            join("日本語のとても長い文章", &["とても長い文章", "です"]),
            "です"
        );
        assert_eq!(join("abc", &[]), "");
    }

    #[test]
    fn never_comes_back_at_once() {
        let config = Config {
            kind: Kind::OpenAi,
            base_url: "http://localhost".into(),
            model: "m".into(),
            api_key: None,
            max_output: 0,
            headers: vec![],
        };
        let shared = Shared::new(&config, None).unwrap();
        let http = Http::new(config, None, Timing::default(), shared);
        for tried in [0, 1, 5, 40] {
            let waits: Vec<_> = (0..20).map(|_| http.pause(Duration::ZERO, tried)).collect();
            assert!(waits.iter().all(|w| *w >= Duration::from_millis(750)));
            assert!(waits.iter().any(|w| *w != waits[0]));
            let asked = Duration::from_secs(7);
            assert!(http.pause(asked, tried) > asked);
        }
    }
}
