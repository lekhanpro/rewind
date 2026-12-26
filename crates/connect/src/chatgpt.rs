//! "Sign in with ChatGPT" for open-source programs that run on the user's machine. The rules, each read on 2026-12-25:
//! - developers.openai.com/siwc/token-sharing-open-source (a client and a host)
//! - .../sign-in (registration, callback, checking the ID token)
//! - .../profiles-and-sessions (several accounts, renewal, signing out)
//! - .../token-reference (lifetimes) and .../errors-and-recovery (codes)
//! - .../models-and-inference and .../preview-limitations (what a request may hold)
//!
//! Rewind registers as itself, with `dynamic_agent_client`, and never uses the client id of another program. The
//! `id_token_hint` that the docs offer for returning users is left out, since Rewind does not keep the ID token. Without
//! it the user picks the account on OpenAI's page.

use crate::{
    oauth::{self, Answer, Lazy, Pkce, Problem, clean},
    store::{Account, Accounts, Lock, Store, Tokens, now},
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use async_trait::async_trait;
use aws_lc_rs::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{Response, StatusCode, Url};
use rw_llm::{Config, Kind, Login, ModelInfo, NoToken, Server, Timing};
use serde_json::Value;
use std::{fmt, sync::Arc, time::Duration};
use tokio::{sync::Mutex, time::sleep};

/// The permission to use the ChatGPT plan.
pub(crate) const PLAN: &str = "chatgpt.tokens.use.direct";
const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const NEW_CLIENT: &str = "dynamic_agent_client";
/// Our actual name, the same in every installation. The user can change it on OpenAI's page.
const NAME: &str = "Rewind";
/// Only the port of the way back may change between sign-ins.
pub(crate) const CALLBACK: &str = "/auth/callback";
/// The port in OpenAI's own example. Another one is taken when it is busy.
pub(crate) const PORT: u16 = 1455;

/// Where the user sees and limits what programs use. To show wherever the plan is in use.
pub const USAGE_PAGE: &str = "https://chatgpt.com/settings/usage";
/// To show once, after the first sign-in: developers.openai.com/siwc/ui-ux-guidelines
pub const WELCOME: &str = "You're using your ChatGPT plan. What Rewind asks the model counts towards your plan or your \
                           credits. You can see and limit it in the ChatGPT settings.";
/// To show near the model while the plan is in use, from the same page.
pub const IN_USE: &str = "Using ChatGPT plan";

/// Renewed this long before the end, so that no request starts with a token that ends on the way.
const MARGIN: u64 = 5 * 60;
/// The ID token may be this much off our clock, as in OpenAI's examples.
const LEEWAY: u64 = 5;
const MOST_BODY: usize = 4 << 20;

/// Addresses at OpenAI and OpenRouter. Others only in tests.
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct Endpoints {
    pub issuer: String,
    pub authorize: String,
    pub token: String,
    pub jwks: String,
    pub discovery: String,
    /// What the tokens are for, and where models are.
    pub api: String,
    pub openrouter_page: String,
    pub openrouter_exchange: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            issuer: "https://auth.openai.com".into(),
            authorize: "https://auth.openai.com/api/accounts/authorize".into(),
            token: "https://auth.openai.com/api/accounts/oauth/token".into(),
            // These two are named in developers.openai.com/siwc/website
            jwks: "https://auth.openai.com/.well-known/jwks.json".into(),
            discovery: "https://auth.openai.com/.well-known/openid-configuration".into(),
            api: "https://api.openai.com/v1".into(),
            // openrouter.ai/docs/guides/overview/auth/oauth
            openrouter_page: "https://openrouter.ai/auth".into(),
            openrouter_exchange: "https://openrouter.ai/api/v1/auth/keys".into(),
        }
    }
}

#[derive(Clone)]
pub(crate) struct OpenAi {
    pub http: Lazy,
    pub at: Arc<Endpoints>,
    pub store: Store,
}

/// One try to sign in.
pub(crate) struct Attempt {
    pkce: Pkce,
    nonce: String,
    redirect: String,
    /// The registration to use again. None for a new one.
    returning: Option<Account>,
}

/// UUID version 4, RFC 9562, one of the three formats that OpenAI takes.
fn new_host_id() -> Result<String> {
    let mut b = oauth::random::<16>()?;
    b[6] = b[6] & 0x0f | 0x40;
    b[8] = b[8] & 0x3f | 0x80;
    let hex: String = b.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!(
        "urn:uuid:{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    // The key store may ask the user for a password, which takes as long as it takes.
    tokio::task::spawn_blocking(work)
        .await
        .context("the task ended early")?
}

fn form(pairs: &[(&str, &str)]) -> String {
    let mut url = Url::parse("http://x").expect("a constant");
    url.query_pairs_mut().extend_pairs(pairs);
    url.query().unwrap_or_default().into()
}

pub(crate) async fn body(mut response: Response) -> Result<Value> {
    let mut all = vec![];
    while let Some(bytes) = response.chunk().await? {
        all.extend_from_slice(&bytes);
        ensure!(all.len() <= MOST_BODY, "the answer is too long");
    }
    Ok(serde_json::from_slice(&all).unwrap_or(Value::Null))
}

/// The code of an error, in the shapes of OAuth and of the API.
fn code(body: &Value) -> &str {
    let error = &body["error"];
    let found = error["code"].as_str().or(error.as_str());
    found.or(body["code"].as_str()).unwrap_or_default()
}

fn offline(e: reqwest::Error, whom: &str) -> anyhow::Error {
    let why = if e.is_timeout() {
        "it did not answer in time"
    } else if e.is_connect() {
        "no connection"
    } else {
        "the connection broke"
    };
    Problem::Later(format!(
        "cannot reach {whom}: {why}. Nothing is lost; try again"
    ))
    .into()
}

impl OpenAi {
    /// Makes the address to open. Remembers this machine's id before the first sign-in, as OpenAI wants it.
    pub async fn begin(
        &self,
        port: u16,
        state: &str,
        returning: Option<Account>,
    ) -> Result<(Attempt, String)> {
        let host_id = self.host_id().await?;
        let attempt = Attempt {
            pkce: Pkce::new()?,
            nonce: oauth::random_text()?,
            redirect: format!("http://127.0.0.1:{port}{CALLBACK}"),
            returning,
        };
        let known = attempt.returning.as_ref();
        let mut url = Url::parse(&self.at.authorize)?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("client_id", known.map_or(NEW_CLIENT, |a| &a.client_id));
            match known {
                None => drop(q.append_pair("agent_name_hint", NAME)),
                Some(a) => {
                    if let Some(email) = &a.email {
                        q.append_pair("login_hint", email);
                    }
                    if !a.may_use_plan() {
                        // They said no before, and now chose to sign in once more.
                        q.append_pair("prompt", "consent");
                    }
                }
            }
            q.append_pair("ext_agent_host_id", &host_id)
                .append_pair("response_type", "code")
                .append_pair("redirect_uri", &attempt.redirect)
                .append_pair("scope", SCOPES)
                .append_pair("resource", &self.at.api)
                .append_pair("state", state)
                .append_pair("nonce", &attempt.nonce)
                .append_pair("code_challenge_method", "S256")
                .append_pair("code_challenge", &attempt.pkce.challenge);
        }
        Ok((attempt, url.into()))
    }

    async fn host_id(&self) -> Result<String> {
        let store = self.store.clone();
        blocking(move || {
            if let Some(id) = store.read()?.host_id {
                return Ok(id);
            }
            let lock = store.lock()?;
            let mut accounts = store.read()?;
            if let Some(id) = accounts.host_id {
                return Ok(id);
            }
            let id = new_host_id()?;
            accounts.host_id = Some(id.clone());
            store.write(&lock, &accounts)?;
            Ok(id)
        })
        .await
    }

    /// Turns what came back from the browser into an account with tokens. Changes nothing here yet.
    pub async fn exchange(&self, attempt: Attempt, answer: &Answer) -> Result<(Account, Tokens)> {
        let get = |name: &str| {
            answer
                .get(name)
                .map(String::as_str)
                .filter(|v| !v.is_empty())
        };
        if let Some(error) = get("error") {
            if error == "access_denied" {
                return Err(Problem::Declined.into());
            }
            let more = clean(get("error_description").unwrap_or_default());
            bail!("OpenAI did not sign you in: {} {more}", clean(error));
        }
        let client_id = match (&attempt.returning, get("client_id")) {
            (None, Some(new)) if new != NEW_CLIENT => new.to_string(),
            (None, _) => bail!("OpenAI did not register Rewind, so the sign-in is not complete"),
            (Some(known), Some(other)) if other != known.client_id => {
                bail!("the browser came back with another registration, so nothing changed")
            }
            (Some(known), _) => known.client_id.clone(),
        };
        let odd = client_id.len() > 512 || !client_id.bytes().all(|b| b.is_ascii_graphic());
        ensure!(!odd, "OpenAI sent a registration that cannot be right");
        let code = get("code").context("the browser came back without a code")?;

        let sent = self
            .http
            .get()?
            .post(&self.at.token)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(form(&[
                ("grant_type", "authorization_code"),
                ("client_id", &client_id),
                ("code", code),
                ("code_verifier", &attempt.pkce.verifier),
                ("redirect_uri", &attempt.redirect),
                ("resource", &self.at.api),
            ]))
            .send();
        let response = sent.await.map_err(|e| offline(e, "OpenAI"))?;
        let status = response.status();
        let reply = body(response).await?;
        if !status.is_success() {
            let code = self::code(&reply);
            if code == "invalid_grant" {
                bail!("the sign-in took too long or was used before; start it again");
            }
            bail!("OpenAI refused the sign-in: {status} {}", clean(code));
        }

        let id_token = reply["id_token"].as_str();
        let id_token = id_token.context("OpenAI sent no proof of who you are")?;
        let keys = self.http.get()?.get(&self.at.jwks).send();
        let keys = keys.await.map_err(|e| offline(e, "OpenAI"))?;
        let keys = body(keys).await?;
        let who = verify(
            id_token,
            &keys,
            &self.at.issuer,
            &client_id,
            &attempt.nonce,
            now(),
        )?;
        if let Some(known) = &attempt.returning {
            ensure!(
                known.subject == who.subject && known.issuer == self.at.issuer,
                "you signed in with another ChatGPT account than {}. Nothing changed. To use both, add it as a new account",
                known.label()
            );
        }
        let id = match &attempt.returning {
            Some(known) => known.id.clone(),
            None => oauth::random_hex(4)?.to_lowercase(),
        };
        let mut account = Account {
            id,
            email: who.email,
            issuer: self.at.issuer.clone(),
            subject: who.subject,
            client_id,
            scopes: vec![],
            expires_at: 0,
            renew_from: 0,
            slot: None,
        };
        let tokens = take(&reply, &mut account, None)?;
        Ok((account, tokens))
    }

    pub async fn keep(&self, account: Account, tokens: Tokens) -> Result<Account> {
        let store = self.store.clone();
        blocking(move || {
            let lock = store.lock()?;
            let mut accounts = store.read()?;
            accounts.active = Some(account.id.clone());
            store.renew(&lock, &mut accounts, account.clone(), &tokens)?;
            Ok(accounts.get(&account.id).cloned().unwrap_or(account))
        })
        .await
    }

    /// Ends the session at OpenAI and forgets the tokens. False if OpenAI did not confirm.
    pub async fn sign_out(&self, id: &str) -> Result<bool> {
        let (store, wanted) = (self.store.clone(), id.to_string());
        let (lock, accounts, tokens) = blocking(move || {
            let lock = store.lock()?;
            let accounts = store.read()?;
            let account = accounts.get(&wanted);
            let account = account.context("there is no such account")?.clone();
            // Even if they cannot be read, they can be forgotten.
            let tokens = account.slot.as_deref().map(|s| store.tokens(s).ok());
            Ok((lock, accounts, tokens.map(|t| (account.client_id, t))))
        })
        .await?;
        let Some((client_id, tokens)) = tokens else {
            return Ok(true);
        };
        let refresh = tokens.and_then(|t| t.refresh);
        let confirmed = match refresh {
            Some(refresh) => self.revoke(&client_id, &refresh).await,
            None => false,
        };
        let (store, id, mut accounts) = (self.store.clone(), id.to_string(), accounts);
        blocking(move || store.forget(&lock, &mut accounts, &id)).await?;
        Ok(confirmed)
    }

    async fn revoke(&self, client_id: &str, refresh: &str) -> bool {
        let once = async || -> Result<bool> {
            let found = body(self.http.get()?.get(&self.at.discovery).send().await?).await?;
            let to = found["revocation_endpoint"].as_str().context("none")?;
            // As safe as the issuer itself.
            let safe = to.starts_with("https://") || !self.at.issuer.starts_with("https://");
            ensure!(safe, "not encrypted");
            let sent = self
                .http
                .get()?
                .post(to)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(form(&[
                    ("token", refresh),
                    ("token_type_hint", "refresh_token"),
                    ("client_id", client_id),
                ]))
                .send();
            Ok(sent.await?.status() == StatusCode::OK)
        };
        for wait in [0, 300, 1200] {
            sleep(Duration::from_millis(wait)).await;
            if once().await.unwrap_or(false) {
                return true;
            }
        }
        false
    }
}

/// Reads a reply with tokens into the account, and gives what is secret.
fn take(reply: &Value, account: &mut Account, old_refresh: Option<String>) -> Result<Tokens> {
    let access = reply["access_token"].as_str();
    let access = access.context("OpenAI sent no access token")?;
    // "Access tokens are valid for one hour"
    let lasts = reply["expires_in"].as_u64().unwrap_or(3600);
    account.expires_at = now() + lasts;
    // The docs name this field but not its form. Only a plain number is used.
    account.renew_from = reply["earliest_refresh_at"].as_u64().unwrap_or(0);
    if let Some(scopes) = reply["scope"].as_str() {
        account.scopes = scopes.split_whitespace().map(clean).collect();
    }
    let refresh = reply["refresh_token"].as_str().map(str::to_string);
    Ok(Tokens {
        access: access.into(),
        refresh: refresh.or(old_refresh),
    })
}

struct Who {
    subject: String,
    email: Option<String>,
}

/// Checks an ID token as OpenAI describes it: RS256 with one of its published keys, issuer, audience, time and nonce.
fn verify(
    token: &str,
    keys: &Value,
    issuer: &str,
    client_id: &str,
    nonce: &str,
    now: u64,
) -> Result<Who> {
    let bad =
        |why: &str| anyhow!("the proof of who you are is not valid ({why}), so nothing changed");
    let decode = |part: &str| URL_SAFE_NO_PAD.decode(part).ok();
    let parts: Vec<&str> = token.split('.').collect();
    let [head, claims, signature] = parts[..] else {
        return Err(bad("wrong form"));
    };
    let json = |part: &str| -> Option<Value> { serde_json::from_slice(&decode(part)?).ok() };
    let header = json(head).ok_or_else(|| bad("wrong form"))?;
    if header["alg"] != "RS256" {
        return Err(bad("unknown signature"));
    }
    let kid = header["kid"].as_str().ok_or_else(|| bad("no key named"))?;
    let fits = |k: &&Value| {
        k["kid"] == kid
            && k["kty"] == "RSA"
            && k["alg"].as_str().is_none_or(|a| a == "RS256")
            && k["use"].as_str().is_none_or(|u| u == "sig")
    };
    let key = keys["keys"].as_array().into_iter().flatten().find(fits);
    let number = |name: &str| decode(key?[name].as_str()?);
    let (Some(n), Some(e)) = (number("n"), number("e")) else {
        return Err(bad("unknown key"));
    };
    let key = RsaPublicKeyComponents { n: &n, e: &e };
    let signed = format!("{head}.{claims}");
    let signature = decode(signature).ok_or_else(|| bad("wrong form"))?;
    key.verify(&RSA_PKCS1_2048_8192_SHA256, signed.as_bytes(), &signature)
        .map_err(|_| bad("wrong signature"))?;

    let claims = json(claims).ok_or_else(|| bad("wrong form"))?;
    if claims["iss"] != issuer {
        return Err(bad("wrong issuer"));
    }
    let ours = match &claims["aud"] {
        Value::String(aud) => aud == client_id,
        // With more than one, the token has to say that it was made for us.
        Value::Array(all) => {
            all.iter().any(|a| a == client_id) && (all.len() == 1 || claims["azp"] == client_id)
        }
        _ => false,
    };
    if !ours {
        return Err(bad("made for another program"));
    }
    let time = |name: &str| claims[name].as_f64().map(|t| t as u64);
    if time("exp").is_none_or(|t| t + LEEWAY <= now) {
        return Err(bad("too old; check the clock of this machine"));
    }
    if ["iat", "nbf"]
        .iter()
        .any(|n| time(n).is_some_and(|t| t > now + LEEWAY))
    {
        return Err(bad("from the future; check the clock of this machine"));
    }
    if !claims["nonce"]
        .as_str()
        .is_some_and(|n| oauth::same(n, nonce))
    {
        return Err(bad("from another sign-in"));
    }
    let subject = claims["sub"].as_str().filter(|s| !s.is_empty());
    Ok(Who {
        subject: subject.ok_or_else(|| bad("nobody named"))?.into(),
        email: claims["email"]
            .as_str()
            .map(clean)
            .filter(|e| !e.is_empty()),
    })
}

// ---------------------------------------------------------------- a session

struct Fresh {
    access: String,
    expires_at: u64,
}

/// A signed-in ChatGPT account that hands out tokens which still work. Cheap to clone; clones share what they know.
#[derive(Clone)]
pub struct Session {
    openai: OpenAi,
    id: String,
    seen: Arc<Mutex<Option<Fresh>>>,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "Session {{ account: {:?} }}", self.id)
    }
}

/// Everything that was read under the lock.
struct Held {
    lock: Lock,
    accounts: Accounts,
    account: Account,
    tokens: Tokens,
}

impl Session {
    pub(crate) fn new(openai: OpenAi, id: String) -> Self {
        Self {
            openai,
            id,
            seen: Arc::default(),
        }
    }

    /// Our id of the account. A session stays with it, whatever account the user chooses for others.
    pub fn account(&self) -> &str {
        &self.id
    }

    /// An access token for the next request. Nearly always this only looks at the clock. Shortly before the token ends
    /// it is renewed, by one process at a time; the others take over the result.
    ///
    /// `refused` is a token that the server has just answered with 401. It is then replaced, even if it should still
    /// be good. Ask once, and give up if the new one is refused as well.
    ///
    /// Errors hold a `Problem`: `SignInAgain` when only a new login helps, `Later` when nothing is lost.
    pub async fn token(&self, refused: Option<&str>) -> Result<String> {
        let mut seen = self.seen.lock().await;
        let good = |f: &Fresh, margin| now() + margin < f.expires_at && refused != Some(&*f.access);
        if let Some(f) = seen.as_ref().filter(|f| good(f, MARGIN)) {
            return Ok(f.access.clone());
        }
        let (openai, id) = (self.openai.clone(), self.id.clone());
        let refused = refused.map(str::to_string);
        // On its own, since a caller that gives up must not stop it between the renewal and the saving. The server has
        // then replaced the old token, and the new one would be lost.
        let work = tokio::spawn(async move { openai.fresh(&id, refused.as_deref()).await });
        let fresh = work.await.context("the renewal ended early")??;
        let access = fresh.access.clone();
        *seen = Some(fresh);
        Ok(access)
    }

    /// The models of this account for `rw_llm`, which asks for a token before each request. Contacts nothing.
    pub fn server(&self, model: &str, timing: Timing) -> Result<Server> {
        Server::with_login(self.config(model), timing, Arc::new(self.clone()))
    }

    fn config(&self, model: &str) -> Config {
        Config {
            kind: Kind::Responses,
            base_url: self.openai.at.api.clone(),
            model: model.into(),
            api_key: None,
            // `max_output_tokens` is refused here.
            max_output: 0,
            headers: vec![],
        }
    }

    /// The models that this account can use, in OpenAI's order. No price, since the plan pays.
    pub async fn models(&self) -> Result<Vec<ModelInfo>> {
        let mut refused: Option<String> = None;
        loop {
            let token = self.token(refused.as_deref()).await?;
            let url = format!("{}/models", self.openai.at.api);
            let sent = self.openai.http.get()?.get(url).bearer_auth(&token).send();
            let response = sent.await.map_err(|e| offline(e, "OpenAI"))?;
            let status = response.status();
            if status == StatusCode::UNAUTHORIZED && refused.is_none() {
                refused = Some(token);
                continue;
            }
            let reply = body(response).await?;
            if !status.is_success() {
                let code = code(&reply);
                match explain(code) {
                    Some(text) => bail!("{text}"),
                    None => bail!("OpenAI did not list its models: {status} {}", clean(code)),
                }
            }
            let list = reply["models"].as_array();
            let list = list.context("OpenAI sent something else than a list of models")?;
            let shown = list.iter().filter(|m| m["visibility"] == "list");
            let info = |m: &Value| {
                let id = m["slug"].as_str()?;
                let mut config = self.config(id);
                // The sizes in OpenAI's docs are known under its own address.
                config.base_url = Endpoints::default().api;
                let mut info = rw_llm::model_info(&config);
                info.name = m["display_name"].as_str().map(clean);
                info.price = None;
                Some(info)
            };
            return Ok(shown.filter_map(info).collect());
        }
    }
}

#[async_trait]
impl Login for Session {
    async fn token(&self, refused: Option<&str>) -> Result<String, NoToken> {
        Session::token(self, refused).await.map_err(|e| NoToken {
            message: format!("{e:#}"),
            retry: matches!(e.downcast_ref(), Some(Problem::Later(_))),
        })
    }

    fn explain(&self, error: &str) -> Option<String> {
        explain(error).map(str::to_string)
    }
}

impl OpenAi {
    async fn fresh(&self, id: &str, refused: Option<&str>) -> Result<Fresh> {
        let good = |account: &Account, tokens: &Tokens, margin: u64| {
            now() + margin < account.expires_at && refused != Some(&*tokens.access)
        };
        let done = |account: &Account, tokens: Tokens| Fresh {
            access: tokens.access,
            expires_at: account.expires_at,
        };
        // Another process may have been faster. Looking does not need the lock.
        let (store, wanted) = (self.store.clone(), id.to_string());
        let (account, tokens) = blocking(move || {
            // Between these two reads the tokens may move once.
            read(&store, &wanted).or_else(|_| read(&store, &wanted))
        })
        .await?;
        if good(&account, &tokens, MARGIN) {
            return Ok(done(&account, tokens));
        }

        let (store, wanted) = (self.store.clone(), id.to_string());
        let held = blocking(move || {
            let lock = store.lock()?;
            let accounts = store.read()?;
            let (account, tokens) = read(&store, &wanted)?;
            // If this cannot be written now, the new tokens could not be kept either.
            store.write(&lock, &accounts)?;
            Ok(Held {
                lock,
                accounts,
                account,
                tokens,
            })
        })
        .await?;
        let usable = good(&held.account, &held.tokens, 0);
        let early = now() < held.account.renew_from;
        if good(&held.account, &held.tokens, MARGIN) || usable && early {
            return Ok(done(&held.account, held.tokens));
        }
        let old = (usable).then(|| done(&held.account, held.tokens.clone()));
        match self.renew(held).await {
            Ok(fresh) => Ok(fresh),
            // The old one still works, so nobody has to hear of this yet.
            Err(e) => match (e.downcast_ref::<Problem>(), old) {
                (Some(Problem::Later(_)), Some(old)) => Ok(old),
                _ => Err(e),
            },
        }
    }

    async fn renew(&self, held: Held) -> Result<Fresh> {
        let Held {
            lock,
            mut accounts,
            mut account,
            tokens,
        } = held;
        let who = account.label();
        let again = |why: &str| {
            Problem::SignInAgain(format!(
                "your ChatGPT sign-in as {who} {why}; sign in again. Your session here is safe"
            ))
        };
        let Some(refresh) = tokens.refresh else {
            return Err(again("has ended").into());
        };
        let mut waits = [500, 2000].into_iter();
        let reply = loop {
            let sent = self
                .http
                .get()?
                .post(&self.at.token)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(form(&[
                    ("grant_type", "refresh_token"),
                    ("client_id", &account.client_id),
                    ("refresh_token", &refresh),
                    ("resource", &self.at.api),
                ]))
                .send()
                .await;
            let problem = match sent {
                Ok(response) => {
                    let status = response.status();
                    // A cut-off answer is not tried again: the old token may be used up already.
                    let reply = body(response).await.map_err(|_| {
                        Problem::Later(
                            "the connection to OpenAI broke while renewing the sign-in; try again"
                                .into(),
                        )
                    })?;
                    if status.is_success() {
                        break reply;
                    }
                    let code = code(&reply);
                    if ended(code) {
                        let store = self.store.clone();
                        let id = account.id.clone();
                        blocking(move || store.forget(&lock, &mut accounts, &id)).await?;
                        return Err(again("has ended").into());
                    }
                    if !(status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS) {
                        bail!(
                            "OpenAI refused to renew the sign-in: {status} {}",
                            clean(code)
                        );
                    }
                    Problem::Later(format!(
                        "OpenAI cannot renew the sign-in just now ({status}); try again in a moment"
                    ))
                    .into()
                }
                // It never got there.
                Err(e) if e.is_connect() => offline(e, "OpenAI"),
                Err(e) => return Err(offline(e, "OpenAI")),
            };
            match waits.next() {
                Some(wait) => sleep(Duration::from_millis(wait)).await,
                None => return Err(problem),
            }
        };
        let tokens = take(&reply, &mut account, Some(refresh))?;
        let fresh = Fresh {
            access: tokens.access.clone(),
            expires_at: account.expires_at,
        };
        let store = self.store.clone();
        blocking(move || store.renew(&lock, &mut accounts, account, &tokens))
            .await
            .context(
                "the renewed ChatGPT sign-in could not be kept, so you will have to sign in again",
            )?;
        Ok(fresh)
    }
}

fn read(store: &Store, id: &str) -> Result<(Account, Tokens)> {
    let accounts = store.read()?;
    let account = accounts.get(id).cloned();
    let account = account.ok_or_else(|| {
        Problem::SignInAgain("you are not signed in with ChatGPT; sign in first".into())
    })?;
    let Some(slot) = &account.slot else {
        let who = account.label();
        return Err(Problem::SignInAgain(format!(
            "you are signed out of ChatGPT as {who}; sign in again"
        ))
        .into());
    };
    let tokens = store.tokens(slot)?;
    Ok((account, tokens))
}

/// The codes that mean a token for renewal is of no use any more: .../errors-and-recovery#refresh-errors
fn ended(code: &str) -> bool {
    [
        "invalid_grant",
        "invalid_refresh_token",
        "token_expired",
        "refresh_token_expired",
        "refresh_token_invalidated",
        "refresh_token_reused",
    ]
    .contains(&code)
}

/// What an error of the models means in plain words, from its code or from any text with the code in it. The codes are
/// those of .../errors-and-recovery#structured-responses-errors
pub fn explain(error: &str) -> Option<&'static str> {
    const ALL: [(&str, &str); 9] = [
        (
            "subscription_sharing_user_not_eligible",
            "This ChatGPT account or workspace may not use its plan in other programs. Signing in again does not change \
             that. Use another account, or an API key.",
        ),
        (
            "subscription_sharing_usage_limit_exceeded",
            "Your ChatGPT plan, or the limit you set for Rewind, is used up for now. See https://chatgpt.com/settings/usage. \
             Your session is safe; go on later or with another model.",
        ),
        (
            "subscription_sharing_usage_unavailable",
            "OpenAI cannot check your ChatGPT usage just now. Try again in a moment.",
        ),
        (
            "subscription_sharing_unsupported_capability",
            "This request has something in it that a ChatGPT plan cannot be used for. Trying again does not help; an API \
             key may.",
        ),
        (
            "subscription_sharing_route_not_supported",
            "OpenAI does not take ChatGPT plans at this address. This is a mistake in Rewind.",
        ),
        (
            "subscription_sharing_invalid_user",
            "OpenAI could not recognise your ChatGPT account. If it happens again, sign in again.",
        ),
        (
            "subscription_sharing_user_unavailable",
            "OpenAI cannot look up your ChatGPT account just now. Try again in a moment.",
        ),
        (
            "chatpass_v2_scope_not_authorized",
            "Your sign-in does not allow Rewind to use the ChatGPT plan. Sign in again and allow it.",
        ),
        (
            "chatpass_v2_invalid_authorization_context",
            "OpenAI did not accept the permission that came with your sign-in. Trying again does not help.",
        ),
    ];
    ALL.iter()
        .find(|(code, _)| error.contains(code))
        .map(|(_, text)| *text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::{
        encoding::AsDer,
        rand::SystemRandom,
        rsa::{KeyPair, KeySize},
        signature::{KeyPair as _, RSA_PKCS1_SHA256},
    };
    use serde_json::json;

    struct Signer(KeyPair);

    impl Signer {
        fn new() -> Self {
            Self(KeyPair::generate(KeySize::Rsa2048).unwrap())
        }
        fn keys(&self) -> Value {
            let key = self.0.public_key();
            assert!(!key.as_der().unwrap().as_ref().is_empty());
            let part = |b: &[u8]| URL_SAFE_NO_PAD.encode(b);
            json!({"keys": [{"kid": "other", "kty": "RSA", "n": "AQAB", "e": "AQAB"},
                {"kid": "k1", "kty": "RSA", "alg": "RS256", "use": "sig",
                "n": part(key.modulus().big_endian_without_leading_zero()),
                "e": part(key.exponent().big_endian_without_leading_zero())}]})
        }
        fn sign(&self, head: &Value, claims: &Value) -> String {
            let part = |v: &Value| URL_SAFE_NO_PAD.encode(v.to_string());
            let text = format!("{}.{}", part(head), part(claims));
            let mut signature = vec![0; self.0.public_modulus_len()];
            let random = SystemRandom::new();
            self.0
                .sign(&RSA_PKCS1_SHA256, &random, text.as_bytes(), &mut signature)
                .unwrap();
            format!("{text}.{}", URL_SAFE_NO_PAD.encode(signature))
        }
    }

    #[test]
    fn only_a_right_id_token_is_believed() {
        let signer = Signer::new();
        let keys = signer.keys();
        let head = json!({"alg": "RS256", "kid": "k1"});
        let claims = json!({"iss": "https://i", "aud": "app", "exp": 1100, "iat": 1000, "nonce": "n", "sub": "me",
            "email": "me@\u{1b}example.com"});
        let check = |token: &str| verify(token, &keys, "https://i", "app", "n", 1000);
        let who = check(&signer.sign(&head, &claims)).unwrap();
        assert_eq!(who.subject, "me");
        assert_eq!(who.email.as_deref(), Some("me@example.com"));

        for (name, value, why) in [
            ("iss", json!("https://j"), "issuer"),
            ("aud", json!("other"), "another program"),
            ("aud", json!(["app", "other"]), "another program"),
            ("aud", json!(null), "another program"),
            ("exp", json!(900), "too old"),
            ("exp", json!(null), "too old"),
            ("iat", json!(2000), "future"),
            ("nonce", json!("m"), "another sign-in"),
            ("nonce", json!(null), "another sign-in"),
            ("sub", json!(""), "nobody"),
        ] {
            let mut wrong = claims.clone();
            wrong[name] = value;
            let error = check(&signer.sign(&head, &wrong)).err().unwrap();
            assert!(error.to_string().contains(why), "{name}: {error}");
        }
        let mut ok = claims.clone();
        ok["aud"] = json!(["app"]);
        check(&signer.sign(&head, &ok)).unwrap();

        for (head, why) in [
            (json!({"alg": "none", "kid": "k1"}), "unknown signature"),
            (json!({"alg": "HS256", "kid": "k1"}), "unknown signature"),
            (json!({"alg": "RS256", "kid": "k2"}), "unknown key"),
            (json!({"alg": "RS256"}), "no key"),
        ] {
            let error = check(&signer.sign(&head, &claims)).err().unwrap();
            assert!(error.to_string().contains(why), "{error}");
        }
        // Somebody else's key under the same name.
        let error = check(&Signer::new().sign(&head, &claims)).err().unwrap();
        assert!(error.to_string().contains("wrong signature"), "{error}");
        for broken in ["", "a.b", "a.b.c", "....", "é.é.é"] {
            assert!(check(broken).is_err());
        }
    }

    #[test]
    fn host_ids_are_uuids_of_version_four() {
        let id = new_host_id().unwrap();
        let uuid = id.strip_prefix("urn:uuid:").unwrap();
        let lengths: Vec<_> = uuid.split('-').map(str::len).collect();
        assert_eq!(lengths, [8, 4, 4, 4, 12]);
        assert_eq!(uuid.as_bytes()[14], b'4');
        assert!(b"89ab".contains(&uuid.as_bytes()[19]));
        assert_ne!(id, new_host_id().unwrap());
    }

    #[test]
    fn errors_in_plain_words() {
        let text = "429 Too Many Requests: x (subscription_sharing_usage_limit_exceeded)";
        assert!(explain(text).unwrap().contains(USAGE_PAGE));
        assert_eq!(explain("rate_limit_exceeded"), None);
        assert_eq!(code(&json!({"error": "invalid_grant"})), "invalid_grant");
        assert_eq!(code(&json!({"error": {"code": "x"}})), "x");
        assert_eq!(code(&json!({"detail": "x"})), "");
    }
}
