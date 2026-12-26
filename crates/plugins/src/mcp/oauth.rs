//! Signing in to MCP servers, by the authorisation part of the MCP specification (2026-07-28): the server names its
//! login service (RFC 9728), whose metadata is checked (RFC 8414 or OpenID Connect), and the user agrees in their
//! browser, with PKCE, a state, the issuer (RFC 9207) and the address of the server the token is for (RFC 8707).
//!
//! The answer comes back to a port on 127.0.0.1, and counts only if it comes from a program of the same user: others on
//! this computer could finish the login with an account of their own. The browser is sent to the login by that port too, so
//! the list of processes, which everybody can read, shows nothing of it. Rewind registers itself with the service where that is possible, or
//! takes a client id that the user has registered. It never uses the client id of another program.
//!
//! Tokens are kept with the API keys. As one that is renewed gets a new name each time, a session that remembers the old
//! one looks for the new one instead of using it again. A lock makes sure that only one process renews.

use super::http::{allowed, client, is_local, object, send, why};
use crate::disk;
use crate::text::line;
use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD as BASE64;
use reqwest::Url;
use rw_llm::keys::Keys;
use rw_mcp::ServerConfig;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// How long a login may take the user.
const PATIENCE: Duration = Duration::from_secs(600);
/// A token is renewed this long before it ends.
const EARLY: u64 = 60_000;
const NAME: &str = "Rewind";

/// A client id the user has registered with a login service, for one that does not let programs register themselves.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Client {
    pub id: String,
    pub secret: Option<String>,
    /// The port in the redirect address that was registered. The address is `http://127.0.0.1:<port>/callback`.
    pub port: Option<u16>,
}

/// The logins of this user.
#[derive(Clone, Debug)]
pub struct SignIns {
    dir: PathBuf,
    keys: Keys,
}

/// What may be known about a login without opening the key store.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signed {
    /// The server.
    pub url: String,
    /// The login service.
    pub issuer: String,
    /// Milliseconds since the Unix epoch.
    pub at: u64,
    generation: u64,
}

#[derive(Clone, Serialize, Deserialize)]
struct Tokens {
    access: String,
    #[serde(default)]
    refresh: Option<String>,
    /// Milliseconds since the Unix epoch.
    #[serde(default)]
    until: Option<u64>,
    resource: String,
    scope: Option<String>,
    token_endpoint: String,
    revocation_endpoint: Option<String>,
    client_id: String,
    client_secret: Option<String>,
    method: String,
}

/// A login that waits for the user. Dropping it gives up, and closes its port.
#[derive(Debug)]
pub struct Login {
    signs: SignIns,
    server: Url,
    issuer: String,
    iss_promised: bool,
    listener: TcpListener,
    port: u16,
    /// The path that leads the browser to `address`. Nobody can guess it.
    door: String,
    redirect: String,
    address: Url,
    state: String,
    verifier: String,
    draft: Draft,
}

/// What the token will need later.
#[derive(Debug)]
struct Draft {
    resource: String,
    scope: Option<String>,
    token_endpoint: String,
    revocation_endpoint: Option<String>,
    client_id: String,
    client_secret: Option<String>,
    method: String,
}

/// The first `Bearer` challenge of a `WWW-Authenticate` header.
fn challenge(header: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = vec![];
    let lower = header.to_ascii_lowercase();
    let Some(start) = lower.find("bearer") else {
        return out;
    };
    let mut rest = &header[start + "bearer".len()..];
    loop {
        rest = rest.trim_start_matches([' ', ',', '\t']);
        let Some((name, after)) = rest.split_once('=') else {
            return out;
        };
        let name = name.trim();
        // The next scheme begins, such as `Basic realm=`.
        if name.is_empty() || name.contains(char::is_whitespace) {
            return out;
        }
        let after = after.trim_start();
        let (value, next) = match after.strip_prefix('"') {
            Some(quoted) => {
                let mut value = String::new();
                let mut chars = quoted.char_indices();
                let end = loop {
                    match chars.next() {
                        Some((_, '\\')) => value.extend(chars.next().map(|(_, c)| c)),
                        Some((at, '"')) => break at + 1,
                        Some((_, c)) => value.push(c),
                        None => return out,
                    }
                };
                (value, &quoted[end..])
            }
            None => {
                let end = after.find([',', ' ']).unwrap_or(after.len());
                (after[..end].to_string(), &after[end..])
            }
        };
        out.push((name.to_ascii_lowercase(), value));
        rest = next;
    }
}

fn well_known(base: &Url, what: &str, path: &str) -> Option<Url> {
    let mut url = base.clone();
    url.set_query(None);
    url.set_fragment(None);
    let path = path.trim_end_matches('/');
    url.set_path(&format!("/.well-known/{what}{path}"));
    Some(url)
}

/// The server as the specification wants it named: without query, fragment or a lone slash.
fn canonical(server: &Url) -> String {
    let mut url = server.clone();
    url.set_query(None);
    url.set_fragment(None);
    let text = url.to_string();
    match url.path() {
        "/" => text.trim_end_matches('/').into(),
        _ => text,
    }
}

/// Whether a token for `resource` is one for `server`: the same place, or a folder above it.
fn covers(resource: &str, server: &Url) -> bool {
    let Ok(r) = Url::parse(resource) else {
        return false;
    };
    let above = r.path().trim_end_matches('/');
    let path = server.path();
    r.origin() == server.origin()
        && r.query().is_none()
        && (path == above
            || path
                .strip_prefix(above)
                .is_some_and(|rest| rest.starts_with('/')))
}

fn scopes(text: &str) -> Vec<String> {
    text.split_whitespace()
        .filter(|s| {
            s.len() <= 200
                && s.chars()
                    .all(|c| c.is_ascii_graphic() && !"\"\\".contains(c))
        })
        .map(Into::into)
        .collect()
}

fn random_text() -> String {
    BASE64.encode(disk::random(32))
}

impl SignIns {
    /// `data` is Rewind's data folder.
    pub fn open(data: &Path, keys: Keys) -> SignIns {
        SignIns {
            dir: data.join("mcp"),
            keys,
        }
    }

    fn id(server: &Url) -> String {
        let mut url = server.clone();
        url.set_fragment(None);
        blake3::hash(url.as_str().as_bytes()).to_hex()[..16].into()
    }

    fn note(&self, server: &Url) -> PathBuf {
        self.dir.join(format!("{}.json", Self::id(server)))
    }

    fn name(server: &Url, generation: u64) -> String {
        format!(
            "MCP_LOGIN_{}_{generation}",
            Self::id(server).to_ascii_uppercase()
        )
    }

    /// Whether the user has signed in to the server at `url`. Does not ask the key store.
    pub fn signed(&self, url: &str) -> Option<Signed> {
        self.read(&Url::parse(url).ok()?)
    }

    fn read(&self, server: &Url) -> Option<Signed> {
        let text = disk::read(&self.note(server), 1 << 16).ok()??;
        serde_json::from_str(&text).ok()
    }

    fn load(&self, server: &Url) -> Result<Option<(Signed, Tokens)>> {
        // Another process may renew it between the two steps.
        for _ in 0..3 {
            let Some(signed) = self.read(server) else {
                return Ok(None);
            };
            if let Some(found) = self.keys.find(&Self::name(server, signed.generation))? {
                let json = BASE64.decode(&found.key).ok();
                let tokens = json.and_then(|j| serde_json::from_slice(&j).ok());
                let tokens = tokens.context("the login is damaged; sign in again")?;
                return Ok(Some((signed, tokens)));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(None)
    }

    /// The caller holds the lock.
    fn store(&self, server: &Url, issuer: &str, tokens: &Tokens) -> Result<()> {
        let old = self.read(server);
        let generation = old.as_ref().map_or(1, |o| o.generation + 1);
        let text = BASE64.encode(serde_json::to_vec(tokens)?);
        self.keys.store(&Self::name(server, generation), &text)?;
        let signed = Signed {
            url: server.to_string(),
            issuer: issuer.into(),
            at: rw_core::now_ms(),
            generation,
        };
        disk::replace(&self.note(server), &serde_json::to_vec_pretty(&signed)?)?;
        if let Some(old) = old {
            // It cannot be used any more. If it stays, no harm is done.
            let _ = self.keys.remove(&Self::name(server, old.generation));
        }
        Ok(())
    }

    fn forget(&self, server: &Url) -> Result<bool> {
        let Some(old) = self.read(server) else {
            return Ok(false);
        };
        self.keys.remove(&Self::name(server, old.generation))?;
        std::fs::remove_file(self.note(server)).context("cannot remove the login")?;
        Ok(true)
    }

    async fn locked(&self, server: &Url) -> Result<std::fs::File> {
        let path = self.dir.join(format!("{}.lock", Self::id(server)));
        tokio::task::spawn_blocking(move || disk::lock(&path)).await?
    }

    /// Runs what may wait for the key store away from the async threads.
    async fn away<T: Send + 'static>(
        &self,
        work: impl FnOnce(&SignIns) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || work(&this)).await?
    }

    /// Whether the server wants a login. Sends one request without one.
    pub async fn wanted(&self, config: &ServerConfig) -> Result<bool> {
        let server = address(config)?;
        Ok(self.ask(&server, config).await?.is_some())
    }

    /// What the server says to somebody it does not know. None when it lets them in.
    async fn ask(
        &self,
        server: &Url,
        config: &ServerConfig,
    ) -> Result<Option<Vec<(String, String)>>> {
        let hello = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "rewind", "version": env!("CARGO_PKG_VERSION")}}});
        let mut request = client(is_local(server))?
            .post(server.clone())
            .header("accept", "application/json, text/event-stream")
            .header("content-type", "application/json");
        for (name, value) in &config.headers {
            // A gateway in front of the server may want them. One that is not filled in would only confuse it.
            if !value.contains("${") && !name.eq_ignore_ascii_case("authorization") {
                request = request.header(name, value);
            }
        }
        let response = request.body(hello.to_string()).send().await.map_err(why)?;
        match response.status().as_u16() {
            401 | 403 => {
                let headers = response.headers().get_all("www-authenticate").iter();
                let texts = headers.filter_map(|h| h.to_str().ok()).map(challenge);
                Ok(Some(
                    texts
                        .into_iter()
                        .find(|c| !c.is_empty())
                        .unwrap_or_default(),
                ))
            }
            _ => Ok(None),
        }
    }

    /// Prepares a login: finds the login service, registers Rewind with it, and opens a port for the answer. Show
    /// [`Login::address`] to the user or open it, then wait for [`Login::finish`].
    ///
    /// `known` is a client id of the user's own. `more` are scopes that the server asked for later on.
    pub async fn begin(
        &self,
        config: &ServerConfig,
        known: Option<&Client>,
        more: &[String],
    ) -> Result<Login> {
        let server = address(config)?;
        ensure!(
            server.scheme() == "https" || is_local(&server),
            "the address of the server is not encrypted, so a login could be stolen on the way"
        );
        ensure!(
            !config
                .headers
                .keys()
                .any(|h| h.eq_ignore_ascii_case("authorization")),
            "this server has an Authorization header in your settings. Remove it first to sign in instead"
        );
        let said = self.ask(&server, config).await?;
        let said = said.context("the server does not ask for a login")?;
        let said = |name: &str| said.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone());
        let http = client(is_local(&server))?;

        // The server names its login service.
        let mut places = vec![];
        match said("resource_metadata") {
            Some(address) => places.push(allowed(&address, &server)?),
            None => {
                places.extend(well_known(
                    &server,
                    "oauth-protected-resource",
                    server.path(),
                ));
                places.extend(well_known(&server, "oauth-protected-resource", ""));
            }
        }
        let mut about = Value::Null;
        for place in places {
            if let Some(found) = object(&http, place).await? {
                about = found;
                break;
            }
        }
        let resource = match about["resource"].as_str() {
            Some(r) if covers(r, &server) => r.to_string(),
            Some(r) => bail!(
                "the server says that its logins are for {}, which is another place. That is a mistake or a trick",
                line(r, 200)
            ),
            None => canonical(&server),
        };
        let issuer = match about["authorization_servers"].as_array() {
            Some(all) => {
                let first = all.iter().find_map(Value::as_str);
                first
                    .context("the server names no login service")?
                    .to_string()
            }
            // Older servers are their own.
            None if about.is_null() => server.origin().ascii_serialization(),
            None => bail!("the server names no login service"),
        };
        let meta = self.service(&http, &issuer, &server).await?;
        let endpoint = |key: &str| -> Result<Option<Url>> {
            let text = meta[key].as_str();
            text.map(|t| allowed(t, &server)).transpose()
        };
        let authorize = endpoint("authorization_endpoint")?
            .context("the login service has no page to sign in")?;
        let token = endpoint("token_endpoint")?.context("the login service gives out no tokens")?;
        // Useful, but not needed.
        let revocation_endpoint = endpoint("revocation_endpoint").ok().flatten();
        let revocation_endpoint = revocation_endpoint.map(String::from);
        let methods = |key: &str| -> Vec<String> {
            let all = meta[key].as_array().into_iter().flatten();
            all.filter_map(|m| m.as_str().map(Into::into)).collect()
        };
        ensure!(
            methods("code_challenge_methods_supported")
                .iter()
                .any(|m| m == "S256"),
            "the login service does not protect logins against theft (PKCE), so Rewind does not use it"
        );

        // Only what the server asks for.
        let mut scope: Vec<String> = match said("scope") {
            Some(text) => scopes(&text),
            None => {
                let all = about["scopes_supported"].as_array().into_iter().flatten();
                all.filter_map(Value::as_str).flat_map(scopes).collect()
            }
        };
        scope.extend(more.iter().flat_map(|s| scopes(s)));
        if !scope.is_empty()
            && methods("scopes_supported")
                .iter()
                .any(|s| s == "offline_access")
        {
            scope.push("offline_access".into());
        }
        let mut seen = std::collections::HashSet::new();
        scope.retain(|s| seen.insert(s.clone()));
        let scope = Some(scope.join(" ")).filter(|s| !s.is_empty());

        let offered = methods("token_endpoint_auth_methods_supported");
        ensure!(
            known.is_none_or(|k| k.secret.is_some())
                || offered.is_empty()
                || offered.iter().any(|m| m == "none"),
            "this login service also wants the secret that belongs to your client id"
        );
        let port = known.and_then(|k| k.port).unwrap_or(0);
        let listener = TcpListener::bind(("127.0.0.1", port)).await;
        let listener = listener
            .with_context(|| format!("cannot open port {port} on this computer for the answer"))?;
        let port = listener.local_addr()?.port();
        let redirect = format!("http://127.0.0.1:{port}/callback");
        let offered = match offered {
            // What the standard says when nothing is said.
            m if m.is_empty() => vec!["client_secret_basic".into()],
            m => m,
        };
        let (client_id, client_secret, method) = match known {
            Some(known) => {
                let method = match (
                    &known.secret,
                    offered.iter().any(|m| m == "client_secret_basic"),
                ) {
                    (None, _) => "none",
                    (Some(_), true) => "client_secret_basic",
                    (Some(_), false) => "client_secret_post",
                };
                (known.id.clone(), known.secret.clone(), method.to_string())
            }
            None => match endpoint("registration_endpoint")? {
                Some(place) => {
                    register(&http, place, &redirect, &offered, scope.as_deref()).await?
                }
                None => bail!(
                    "the login service of this server does not let programs register themselves. Register one of your own \
                     there, with the redirect address http://127.0.0.1:<port>/callback, and sign in with its client id \
                     and that port"
                ),
            },
        };

        let (state, verifier) = (random_text(), random_text());
        let mut address = authorize;
        {
            let mut query = address.query_pairs_mut();
            query
                .append_pair("response_type", "code")
                .append_pair("client_id", &client_id)
                .append_pair("redirect_uri", &redirect)
                .append_pair(
                    "code_challenge",
                    &BASE64.encode(Sha256::digest(verifier.as_bytes())),
                )
                .append_pair("code_challenge_method", "S256")
                .append_pair("state", &state)
                .append_pair("resource", &resource);
            if let Some(scope) = &scope {
                query.append_pair("scope", scope);
            }
        }
        Ok(Login {
            signs: self.clone(),
            iss_promised: meta["authorization_response_iss_parameter_supported"] == true,
            server,
            issuer,
            listener,
            port,
            door: format!("/go/{}", random_text()),
            redirect,
            address,
            state,
            verifier,
            draft: Draft {
                resource,
                scope,
                token_endpoint: token.into(),
                revocation_endpoint,
                client_id,
                client_secret,
                method,
            },
        })
    }

    /// The description of a login service, from one of the places the specification lists.
    async fn service(&self, http: &reqwest::Client, issuer: &str, server: &Url) -> Result<Value> {
        let base = allowed(issuer, server)?;
        let path = base.path().trim_end_matches('/').to_string();
        let mut places = vec![
            well_known(&base, "oauth-authorization-server", &path),
            well_known(&base, "openid-configuration", &path),
        ];
        if !path.is_empty() {
            let mut last = base.clone();
            last.set_path(&format!("{path}/.well-known/openid-configuration"));
            places.push(Some(last));
        }
        for place in places.into_iter().flatten() {
            let Some(meta) = object(http, place).await? else {
                continue;
            };
            // Or somebody could describe the login service of somebody else.
            ensure!(
                meta["issuer"].as_str() == Some(issuer),
                "the login service {} calls itself {}, so it is not trusted",
                line(issuer, 200),
                line(meta["issuer"].as_str().unwrap_or("nothing"), 200)
            );
            return Ok(meta);
        }
        bail!("no login service was found at {}", line(issuer, 200))
    }

    /// The value of the `Authorization` header for the server at `url`, renewed when it is about to end, or when the
    /// server has just `refused` this value. None when the user has not signed in there. The error says what to do.
    pub async fn header(&self, url: &str, refused: Option<&str>) -> Result<Option<String>> {
        let Ok(server) = Url::parse(url) else {
            return Ok(None);
        };
        if self.read(&server).is_none() {
            return Ok(None);
        }
        let fresh = |t: &Tokens| {
            let header = format!("Bearer {}", t.access);
            let good = t.until.is_none_or(|u| u > rw_core::now_ms() + EARLY);
            (good && refused != Some(header.as_str())).then_some(header)
        };
        let get = server.clone();
        let Some((_, tokens)) = self.away(move |s| s.load(&get)).await? else {
            return Ok(None);
        };
        if let Some(header) = fresh(&tokens) {
            return Ok(Some(header));
        }
        let _lock = self.locked(&server).await?;
        let get = server.clone();
        let Some((signed, tokens)) = self.away(move |s| s.load(&get)).await? else {
            return Ok(None);
        };
        // Somebody else was faster.
        if let Some(header) = fresh(&tokens) {
            return Ok(Some(header));
        }
        let again = "your login has ended; sign in again";
        let refresh = tokens.refresh.clone().context(again)?;
        let form = vec![
            ("grant_type", "refresh_token".to_string()),
            ("refresh_token", refresh.clone()),
            ("resource", tokens.resource.clone()),
        ];
        let answer = match token(&server, &tokens.token_endpoint, &tokens.client(), form).await {
            Ok(a) => a,
            Err(TokenError::Refused(_)) => {
                let gone = server.clone();
                self.away(move |s| s.forget(&gone)).await?;
                bail!("{again}");
            }
            Err(TokenError::Other(e)) => {
                let left = tokens.until.is_none_or(|u| u > rw_core::now_ms());
                if left && refused.is_none() {
                    return Ok(Some(format!("Bearer {}", tokens.access)));
                }
                return Err(e.context("your login could not be renewed"));
            }
        };
        let mut new = tokens;
        new.take(answer, Some(refresh));
        let header = format!("Bearer {}", new.access);
        self.away(move |s| s.store(&server, &signed.issuer, &new))
            .await?;
        Ok(Some(header))
    }

    /// Ends the login: tells the login service, where it listens, and forgets the tokens. Returns false when there was
    /// none, and says in the error when only the first part failed.
    pub async fn sign_out(&self, url: &str) -> Result<bool> {
        let server = Url::parse(url).map_err(|_| anyhow!("this server has no address"))?;
        let _lock = self.locked(&server).await?;
        let get = server.clone();
        // Even a login that cannot be read any more has to go.
        let tokens = self.away(move |s| s.load(&get)).await;
        let gone = server.clone();
        let was = self.away(move |s| s.forget(&gone)).await?;
        let Ok(Some((signed, tokens))) = tokens else {
            return Ok(was);
        };
        let Some(place) = &tokens.revocation_endpoint else {
            return Ok(true);
        };
        // Ending the long-lived one ends the other, but not everywhere.
        for (value, hint) in [
            (tokens.refresh.clone(), "refresh_token"),
            (Some(tokens.access.clone()), "access_token"),
        ] {
            let Some(value) = value else { continue };
            let form = vec![("token", value), ("token_type_hint", hint.to_string())];
            let request = tokens.client().request(&server, place, form)?;
            let ended = matches!(send(request).await, Ok((200..=299, _)));
            ensure!(
                ended,
                "the login was removed from this computer, but {} did not confirm its end. You can end it there yourself",
                line(&signed.issuer, 200)
            );
        }
        Ok(true)
    }
}

pub(crate) fn address(config: &ServerConfig) -> Result<Url> {
    let url = config.url.as_deref();
    let url =
        url.context("this server runs on your computer, so there is nothing to sign in to")?;
    let url = Url::parse(url).map_err(|_| anyhow!("the address of the server is not valid"))?;
    ensure!(
        matches!(url.scheme(), "http" | "https"),
        "the address of the server is not a web address"
    );
    Ok(url)
}

/// Rewind introduces itself to a login service (RFC 7591).
async fn register(
    http: &reqwest::Client,
    place: Url,
    redirect: &str,
    offered: &[String],
    scope: Option<&str>,
) -> Result<(String, Option<String>, String)> {
    let has = |m: &str| offered.iter().any(|o| o == m);
    let method = ["none", "client_secret_basic", "client_secret_post"]
        .into_iter()
        .find(|m| has(m));
    let method =
        method.context("the login service wants proof of identity that Rewind cannot give")?;
    let mut form = json!({
        "client_name": NAME,
        "redirect_uris": [redirect],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": method,
        "application_type": "native",
    });
    if let Some(scope) = scope {
        form["scope"] = json!(scope);
    }
    let (status, body) = send(http.post(place).json(&form)).await?;
    let answer: Value = serde_json::from_slice(&body).unwrap_or_default();
    let id = answer["client_id"]
        .as_str()
        .filter(|_| (200..300).contains(&status));
    let id = id.with_context(|| {
        let why = answer["error_description"]
            .as_str()
            .or(answer["error"].as_str());
        let why = why
            .map(|w| line(w, 300))
            .unwrap_or(format!("HTTP {status}"));
        format!("the login service did not let Rewind register itself: {why}")
    })?;
    let secret = answer["client_secret"].as_str().map(String::from);
    let method = answer["token_endpoint_auth_method"]
        .as_str()
        .unwrap_or(method);
    let method = if secret.is_none() { "none" } else { method };
    ensure!(
        matches!(
            method,
            "none" | "client_secret_basic" | "client_secret_post"
        ),
        "the login service wants proof of identity that Rewind cannot give"
    );
    Ok((id.into(), secret, method.into()))
}

/// Who is asking for tokens.
struct Asker<'a> {
    id: &'a str,
    secret: Option<&'a str>,
    method: &'a str,
}

enum TokenError {
    /// The code or token is not good any more.
    Refused(String),
    Other(anyhow::Error),
}

impl From<TokenError> for anyhow::Error {
    fn from(e: TokenError) -> Self {
        match e {
            TokenError::Refused(why) => anyhow!("the login service refused: {why}"),
            TokenError::Other(e) => e,
        }
    }
}

fn encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            b => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

impl Asker<'_> {
    fn request(
        &self,
        server: &Url,
        place: &str,
        form: Vec<(&str, String)>,
    ) -> Result<reqwest::RequestBuilder> {
        let place = allowed(place, server)?;
        let mut form = form;
        let mut request = client(is_local(server))?
            .post(place)
            .header("accept", "application/json")
            .header("content-type", "application/x-www-form-urlencoded");
        match (self.method, self.secret) {
            ("client_secret_basic", Some(secret)) => {
                request = request.basic_auth(encode(self.id), Some(encode(secret)));
            }
            ("client_secret_post", Some(secret)) => {
                form.push(("client_id", self.id.into()));
                form.push(("client_secret", secret.into()));
            }
            _ => form.push(("client_id", self.id.into())),
        }
        let pairs = form.iter().map(|(k, v)| format!("{k}={}", encode(v)));
        Ok(request.body(pairs.collect::<Vec<_>>().join("&")))
    }
}

struct Answer {
    access: String,
    refresh: Option<String>,
    lasts: Option<u64>,
    scope: Option<String>,
}

async fn token(
    server: &Url,
    place: &str,
    asker: &Asker<'_>,
    form: Vec<(&str, String)>,
) -> Result<Answer, TokenError> {
    let request = asker
        .request(server, place, form)
        .map_err(TokenError::Other)?;
    let (status, body) = send(request).await.map_err(TokenError::Other)?;
    let answer: Value = serde_json::from_slice(&body).unwrap_or_default();
    if !(200..300).contains(&status) || answer["error"].is_string() {
        let code = answer["error"].as_str().unwrap_or_default();
        let why = answer["error_description"].as_str().unwrap_or(code);
        let why = match line(why, 300) {
            w if w.is_empty() => format!("HTTP {status}"),
            w => w,
        };
        return Err(match code {
            "invalid_grant" | "invalid_client" | "unauthorized_client" => TokenError::Refused(why),
            _ => TokenError::Other(anyhow!("the login service gave no token: {why}")),
        });
    }
    let bad = |what: &str| TokenError::Other(anyhow!("the login service gave {what}"));
    let plain = |v: &Value| {
        let t = v.as_str().filter(|t| !t.is_empty() && t.len() <= 32_000);
        t.filter(|t| t.bytes().all(|b| b.is_ascii_graphic()))
            .map(String::from)
    };
    let kind = answer["token_type"].as_str().unwrap_or("bearer");
    if !kind.eq_ignore_ascii_case("bearer") {
        return Err(bad("a kind of token that Rewind cannot use"));
    }
    let seconds = answer["expires_in"]
        .as_u64()
        .or_else(|| answer["expires_in"].as_str()?.parse().ok());
    Ok(Answer {
        access: plain(&answer["access_token"]).ok_or_else(|| bad("no usable token"))?,
        refresh: plain(&answer["refresh_token"]),
        lasts: seconds,
        scope: answer["scope"].as_str().map(|s| scopes(s).join(" ")),
    })
}

impl Tokens {
    fn client(&self) -> Asker<'_> {
        Asker {
            id: &self.client_id,
            secret: self.client_secret.as_deref(),
            method: &self.method,
        }
    }

    fn take(&mut self, a: Answer, old: Option<String>) {
        self.access = a.access;
        // Without a new one the old one stays good.
        self.refresh = a.refresh.or(old);
        self.until = a
            .lasts
            .map(|s| rw_core::now_ms().saturating_add(s.saturating_mul(1000)));
        self.scope = a.scope.or(self.scope.take());
    }
}

impl Login {
    /// The page where the user signs in. It is https, or on this computer. For the user's eyes only: whoever has it could
    /// try to finish this login with an account of their own. So never give it to a program as an argument, which every
    /// user of the computer can read; [`Login::open_browser`] does without.
    pub fn address(&self) -> &str {
        self.address.as_str()
    }

    /// Opens the page in the user's browser, which gets it from [`Login::finish`]. An error means that the user has to
    /// open it themselves, as over ssh.
    pub fn open_browser(&self) -> Result<()> {
        let door = format!("http://127.0.0.1:{}{}", self.port, self.door);
        rw_connect::open(&rw_connect::Browser::System, &door)
    }

    /// The name of the place that asks for the password, to show before the browser opens.
    pub fn service(&self) -> String {
        line(self.address.host_str().unwrap_or_default(), 200)
    }

    /// Where the answer goes, for somebody who has to register it.
    pub fn redirect(&self) -> &str {
        &self.redirect
    }

    /// Waits until the user is done in the browser, at most ten minutes, and keeps the login. Drop the future to give up.
    pub async fn finish(self) -> Result<()> {
        let wait = async {
            loop {
                let Ok((stream, _)) = self.listener.accept().await else {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                };
                // First of all, while the other end is still there.
                if !rw_connect::from_this_user(&stream).await {
                    // On the side, so that nobody keeps the browser of the user waiting.
                    tokio::spawn(tokio::time::timeout(Duration::from_secs(5), refuse(stream)));
                    continue;
                }
                // One that is slow or not from our browser only costs a moment.
                let taken = tokio::time::timeout(Duration::from_secs(5), self.answer(stream)).await;
                if let Ok(Some(result)) = taken {
                    return result;
                }
            }
        };
        let code = tokio::time::timeout(PATIENCE, wait).await;
        let code = code.map_err(|_| anyhow!("nobody signed in within ten minutes"))??;
        let d = self.draft;
        let mut tokens = Tokens {
            access: String::new(),
            refresh: None,
            until: None,
            resource: d.resource.clone(),
            scope: d.scope,
            token_endpoint: d.token_endpoint,
            revocation_endpoint: d.revocation_endpoint,
            client_id: d.client_id,
            client_secret: d.client_secret,
            method: d.method,
        };
        let form = vec![
            ("grant_type", "authorization_code".to_string()),
            ("code", code),
            ("redirect_uri", self.redirect),
            ("code_verifier", self.verifier),
            ("resource", d.resource),
        ];
        let answer = token(&self.server, &tokens.token_endpoint, &tokens.client(), form).await?;
        tokens.take(answer, None);
        let _lock = self.signs.locked(&self.server).await?;
        let (server, issuer) = (self.server, self.issuer);
        self.signs
            .away(move |s| s.store(&server, &issuer, &tokens))
            .await
    }

    /// Reads one request. None when it is not the answer to our question.
    async fn answer(&self, mut stream: TcpStream) -> Option<Result<String>> {
        let head = head(&mut stream).await?;
        let mut words = head.lines().next()?.split(' ');
        let (method, target) = (words.next()?, words.next()?);
        // A page on another site cannot reach us by giving our address a name of its own.
        let host = head.lines().skip(1).filter_map(|l| l.split_once(':'));
        let mut host = host.filter(|(name, _)| name.eq_ignore_ascii_case("host"));
        let host = host.next().map_or("", |(_, value)| value.trim());
        let known = ["127.0.0.1", "localhost"].map(|h| format!("{h}:{}", self.port));
        if !known.iter().any(|k| k == host) {
            reply(&mut stream, "403 Forbidden", "", "There is nothing here.").await;
            return None;
        }
        if method == "GET" && target == self.door {
            let to = format!("location: {}\r\n", self.address);
            reply(&mut stream, "302 Found", &to, "The page to sign in opens.").await;
            return None;
        }
        let url = Url::parse("http://127.0.0.1").ok()?.join(target).ok()?;
        let get = |name: &str| {
            let mut found = url.query_pairs().filter(|(k, _)| k == name);
            let first = found.next().map(|(_, v)| v.into_owned());
            // Given twice, it is not clear which one counts.
            first.filter(|_| found.next().is_none())
        };
        if method != "GET"
            || url.path() != "/callback"
            || get("state").as_deref() != Some(&self.state)
        {
            reply(&mut stream, "404 Not Found", "", "There is nothing here.").await;
            return None;
        }
        // Whoever answers must be who was asked. Before that is clear, nothing it says is used or shown.
        let from = get("iss");
        if from.is_none() && self.iss_promised || from.as_ref().is_some_and(|i| *i != self.issuer) {
            reply(
                &mut stream,
                "400 Bad Request",
                "",
                "Signing in failed. Rewind says why.",
            )
            .await;
            return Some(Err(anyhow!(
                "the answer did not come from {}, so it was not used. Somebody may have tried to trick you",
                line(&self.issuer, 200)
            )));
        }
        if let Some(code) = get("code").filter(|c| !c.is_empty()) {
            reply(
                &mut stream,
                "200 OK",
                "",
                "You are signed in. You can close this page and go back to Rewind.",
            )
            .await;
            return Some(Ok(code));
        }
        reply(
            &mut stream,
            "200 OK",
            "",
            "Signing in did not work. Rewind says why.",
        )
        .await;
        let error = get("error").unwrap_or_default();
        let why = get("error_description").unwrap_or(error.clone());
        Some(Err(match error.as_str() {
            "access_denied" => anyhow!("you did not agree, so nothing was changed"),
            _ => anyhow!("the login service says: {}", line(&why, 300)),
        }))
    }
}

/// What a browser asks for, up to the empty line. None when it is cut off or too long.
async fn head(stream: &mut TcpStream) -> Option<String> {
    let mut data = vec![];
    let mut part = [0; 2048];
    while !data.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut part).await.ok()?;
        if n == 0 || data.len() > 32 << 10 {
            return None;
        }
        data.extend_from_slice(&part[..n]);
    }
    Some(String::from_utf8_lossy(&data).into_owned())
}

/// For another user of this computer, even one who knows the whole address.
async fn refuse(mut stream: TcpStream) {
    if head(&mut stream).await.is_some() {
        let text = "Rewind takes a login only from programs of the user who started it.";
        reply(&mut stream, "403 Forbidden", "", text).await;
    }
}

/// Says only what is written here, never what came with the request. `more` are lines for the head.
async fn reply(stream: &mut TcpStream, status: &str, more: &str, text: &str) {
    let page = format!(
        "<!doctype html><meta charset=utf-8><title>Rewind</title><style>body{{font:18px system-ui;margin:20vh auto;\
         max-width:30em;text-align:center;color-scheme:light dark}}</style><p>{text}"
    );
    let head = format!(
        "HTTP/1.1 {status}\r\n{more}content-type: text/html; charset=utf-8\r\ncontent-length: {}\r\ncache-control: no-store\r\n\
         content-security-policy: default-src 'none'; style-src 'unsafe-inline'\r\nreferrer-policy: no-referrer\r\n\
         connection: close\r\n\r\n",
        page.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(page.as_bytes()).await;
    let _ = stream.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenges() {
        let c = challenge(
            r#"Basic realm="x", Bearer error="insufficient_scope", scope="a b", resource_metadata="https://x/\"y", n=1"#,
        );
        assert_eq!(c[1], ("scope".into(), "a b".into()));
        assert_eq!(c[2].1, "https://x/\"y");
        assert_eq!(c[3], ("n".into(), "1".into()));
        assert_eq!(challenge("Bearer a=\"b\", Digest realm=\"c\"").len(), 1);
        for odd in [
            "",
            "Bearer",
            "Bearer =",
            "Bearer a=\"b",
            "bearer ,,,",
            "Basic x=y",
        ] {
            assert!(challenge(odd).is_empty(), "{odd}");
        }
    }

    #[test]
    fn tokens_are_only_for_this_server() {
        let server = Url::parse("https://x.org/a/mcp?k=1").unwrap();
        for good in [
            "https://x.org",
            "https://x.org/",
            "https://x.org/a",
            "https://x.org/a/mcp",
        ] {
            assert!(covers(good, &server), "{good}");
        }
        for bad in [
            "https://y.org/a/mcp",
            "http://x.org",
            "https://x.org/a/m",
            "https://x.org/a/mcp/b",
            "https://x.org:8443/a",
            "x",
        ] {
            assert!(!covers(bad, &server), "{bad}");
        }
        assert_eq!(canonical(&server), "https://x.org/a/mcp");
        assert_eq!(
            canonical(&Url::parse("https://X.org/").unwrap()),
            "https://x.org"
        );
    }

    #[test]
    fn scopes_are_plain_words() {
        assert_eq!(scopes("a:b  c\u{1b} d\"e f"), ["a:b", "f"]);
    }
}
