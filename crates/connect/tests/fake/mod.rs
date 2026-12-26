//! Servers for tests, on this machine and with made-up answers: one for signing in, and one for anything.
#![allow(dead_code)]

use aws_lc_rs::{
    digest,
    rand::SystemRandom,
    rsa::{KeyPair, KeySize},
    signature::{KeyPair as _, RSA_PKCS1_SHA256},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rw_connect::{Browser, Connect, Endpoints};
use rw_llm::keys::Keys;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

#[derive(Clone, Debug)]
pub struct Got {
    pub method: String,
    pub path: String,
    pub query: HashMap<String, String>,
    pub head: String,
    pub body: String,
}

impl Got {
    pub fn form(&self) -> HashMap<String, String> {
        pairs(&self.body)
    }
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_default()
    }
}

pub fn pairs(text: &str) -> HashMap<String, String> {
    let url = reqwest::Url::parse(&format!("http://x/?{text}")).unwrap();
    url.query_pairs().into_owned().collect()
}

pub struct Say {
    pub status: u16,
    pub body: String,
    /// Before the answer.
    pub wait: Duration,
}

pub fn say(status: u16, body: Value) -> Say {
    Say {
        status,
        body: body.to_string(),
        wait: Duration::ZERO,
    }
}

/// Answers every request with what `answer` says. Ends with the test.
pub async fn serve(answer: impl Fn(Got) -> Say + Send + Sync + 'static) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let answer = Arc::new(answer);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let answer = answer.clone();
            tokio::spawn(async move {
                let _ = one(stream, answer.as_ref()).await;
            });
        }
    });
    port
}

async fn one(mut s: TcpStream, answer: &(impl Fn(Got) -> Say + Sync)) -> std::io::Result<()> {
    let mut all = vec![];
    let mut buffer = [0; 4096];
    let (head, rest) = loop {
        let n = s.read(&mut buffer).await?;
        if n == 0 {
            return Ok(());
        }
        all.extend_from_slice(&buffer[..n]);
        if let Some(end) = all.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&all[..end]).to_string();
            break (head, all[end + 4..].to_vec());
        }
    };
    let length = head
        .lines()
        .find_map(|l| {
            l.to_lowercase()
                .strip_prefix("content-length: ")?
                .parse()
                .ok()
        })
        .unwrap_or(0);
    let mut body = rest;
    while body.len() < length {
        let n = s.read(&mut buffer).await?;
        body.extend_from_slice(&buffer[..n]);
    }
    let mut first = head.split_whitespace();
    let method = first.next().unwrap_or_default().to_string();
    let target = first.next().unwrap_or_default().to_string();
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let said = answer(Got {
        method,
        path: path.into(),
        query: pairs(query),
        body: String::from_utf8_lossy(&body).into(),
        head,
    });
    tokio::time::sleep(said.wait).await;
    let kind = match said.body.starts_with("event:") {
        true => "text/event-stream",
        false => "application/json",
    };
    let text = format!(
        "HTTP/1.1 {} X\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
        said.status,
        said.body.len(),
        said.body
    );
    s.write_all(text.as_bytes()).await?;
    s.shutdown().await
}

pub fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.unwrap().as_secs()
}

/// What the fake OpenAI does and remembers.
pub struct State {
    /// The person at the browser.
    pub subject: String,
    pub scopes: String,
    pub expires_in: u64,
    /// The token for renewal that is good now. Every renewal replaces it, and an old one ends everything.
    pub refresh: Option<String>,
    pub serial: u32,
    pub renewals: u32,
    pub revoked: Vec<String>,
    /// Answers the next renewals like this instead.
    pub renew_with: Vec<(u16, Value)>,
    pub revoke_with: u16,
    /// How long a renewal takes.
    pub slow: Duration,
    /// Sent in the ID token instead of the right one.
    pub nonce: Option<String>,
    challenge: String,
    asked_nonce: String,
    client_id: String,
    redirect: String,
    pub authorize: HashMap<String, String>,
    pub tokens: Vec<HashMap<String, String>>,
    pub access: Vec<String>,
    /// Requests to models.
    pub asked: Vec<Value>,
}

pub struct OpenAi {
    pub state: Arc<Mutex<State>>,
    pub port: u16,
}

fn encode(b: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(b)
}

impl OpenAi {
    pub async fn start() -> Self {
        let state = Arc::new(Mutex::new(State {
            subject: "user-1".into(),
            scopes: "chatgpt.tokens.use.direct email offline_access openid profile resource.invoke"
                .into(),
            expires_in: 3600,
            refresh: None,
            serial: 0,
            renewals: 0,
            revoked: vec![],
            renew_with: vec![],
            revoke_with: 200,
            slow: Duration::ZERO,
            nonce: None,
            challenge: String::new(),
            asked_nonce: String::new(),
            client_id: String::new(),
            redirect: String::new(),
            authorize: HashMap::new(),
            tokens: vec![],
            access: vec![],
            asked: vec![],
        }));
        let key = KeyPair::generate(KeySize::Rsa2048).unwrap();
        let own = Arc::new(Mutex::new(0));
        let (s, p) = (state.clone(), own.clone());
        let port = serve(move |got| s.lock().unwrap().answer(&key, *p.lock().unwrap(), &got)).await;
        *own.lock().unwrap() = port;
        Self { state, port }
    }

    pub fn endpoints(&self) -> Endpoints {
        let at = |path: &str| format!("http://127.0.0.1:{}{path}", self.port);
        Endpoints {
            issuer: at(""),
            authorize: at("/authorize"),
            token: at("/token"),
            jwks: at("/jwks"),
            discovery: at("/discovery"),
            api: at("/v1"),
            openrouter_page: at("/router/auth"),
            openrouter_exchange: at("/router/keys"),
        }
    }

    pub fn connect(&self, dir: &Path) -> Connect {
        let keys = Keys::at(dir.join("keys.json"), None);
        let connect = Connect::at(dir.into(), keys, self.endpoints()).unwrap();
        connect.with_browser(Browser::None)
    }

    pub fn set(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state.lock().unwrap());
    }

    pub fn get<T>(&self, read: impl FnOnce(&State) -> T) -> T {
        read(&self.state.lock().unwrap())
    }
}

impl State {
    fn answer(&mut self, key: &KeyPair, port: u16, got: &Got) -> Say {
        match got.path.as_str() {
            "/jwks" => {
                let public = key.public_key();
                let part = |b| encode(b);
                say(
                    200,
                    json!({"keys": [{"kid": "k", "kty": "RSA", "alg": "RS256", "use": "sig",
                    "n": part(public.modulus().big_endian_without_leading_zero()),
                    "e": part(public.exponent().big_endian_without_leading_zero())}]}),
                )
            }
            "/discovery" => say(
                200,
                json!({"revocation_endpoint": format!("http://127.0.0.1:{port}/revoke")}),
            ),
            "/revoke" => {
                let form = got.form();
                assert_eq!(form["token_type_hint"], "refresh_token");
                assert_eq!(form["client_id"], self.client_id);
                self.revoked.push(form["token"].clone());
                say(self.revoke_with, json!(null))
            }
            "/token" => self.token(key, port, got),
            "/v1/models" if self.knows(got) => say(
                200,
                json!({"models": [
                {"slug": "gpt-6.2-sol", "display_name": "GPT-6.2 Sol", "visibility": "list"},
                {"slug": "hidden", "display_name": "Hidden", "visibility": "hide"},
                {"slug": "new-model", "display_name": "New", "visibility": "list"}]}),
            ),
            "/v1/responses" if self.knows(got) => {
                self.asked.push(got.json());
                let event =
                    |v: Value| format!("event: {}\ndata: {v}\n\n", v["type"].as_str().unwrap());
                let last = match got.json()["model"] == "limit" {
                    true => {
                        json!({"type": "response.failed", "response": {"status": "failed", "error":
                        {"code": "subscription_sharing_usage_limit_exceeded", "message": "no"}}})
                    }
                    false => {
                        json!({"type": "response.completed", "response": {"status": "completed", "output": [],
                        "usage": {"input_tokens": 20, "output_tokens": 1}}})
                    }
                };
                let first = json!({"type": "response.output_text.delta", "output_index": 0, "delta": "ready"});
                let text = match last["type"] == "response.failed" {
                    true => event(last),
                    false => event(first) + &event(last),
                };
                Say {
                    status: 200,
                    body: text,
                    wait: Duration::ZERO,
                }
            }
            "/v1/models" | "/v1/responses" => say(401, json!({"detail": "no"})),
            "/router/keys" => {
                let body = got.json();
                assert_eq!(body["code_challenge_method"], "S256");
                let hash = digest::digest(
                    &digest::SHA256,
                    body["code_verifier"].as_str().unwrap().as_bytes(),
                );
                match (
                    encode(hash.as_ref()) == self.challenge,
                    body["code"].as_str(),
                ) {
                    (true, Some("good")) => say(200, json!({"key": "sk-or-v1-made"})),
                    _ => say(
                        403,
                        json!({"error": {"message": "Invalid code or code_verifier"}}),
                    ),
                }
            }
            other => say(404, json!({"error": format!("nothing at {other}")})),
        }
    }

    /// Whether the request has the newest token.
    fn knows(&self, got: &Got) -> bool {
        let sent = got.head.lines().find_map(|l| l.split_once("Bearer "));
        sent.map(|(_, t)| t) == self.access.last().map(String::as_str)
    }

    fn token(&mut self, key: &KeyPair, port: u16, got: &Got) -> Say {
        let form = got.form();
        self.tokens.push(form.clone());
        assert_eq!(form["resource"], format!("http://127.0.0.1:{port}/v1"));
        match form["grant_type"].as_str() {
            "authorization_code" => {
                let hash = digest::digest(&digest::SHA256, form["code_verifier"].as_bytes());
                let right = form["code"] == "good"
                    && form["client_id"] == self.client_id
                    && form["redirect_uri"] == self.redirect
                    && encode(hash.as_ref()) == self.challenge;
                if !right {
                    return say(400, json!({"error": "invalid_grant"}));
                }
                let mut reply = self.fresh();
                let head = json!({"alg": "RS256", "kid": "k"});
                let nonce = self.nonce.as_ref().unwrap_or(&self.asked_nonce);
                let claims = json!({"iss": format!("http://127.0.0.1:{port}"), "aud": self.client_id, "exp": now() + 600,
                    "iat": now(), "nonce": nonce, "sub": self.subject, "email": format!("{}@example.com", self.subject)});
                let part = |v: &Value| encode(v.to_string().as_bytes());
                let text = format!("{}.{}", part(&head), part(&claims));
                let mut signature = vec![0; key.public_modulus_len()];
                key.sign(
                    &RSA_PKCS1_SHA256,
                    &SystemRandom::new(),
                    text.as_bytes(),
                    &mut signature,
                )
                .unwrap();
                reply["id_token"] = format!("{text}.{}", encode(&signature)).into();
                say(200, reply)
            }
            "refresh_token" => {
                assert_eq!(form["client_id"], self.client_id);
                assert!(!form.contains_key("scope"));
                if !self.renew_with.is_empty() {
                    let (status, body) = self.renew_with.remove(0);
                    return say(status, body);
                }
                if self.refresh.as_ref() != Some(&form["refresh_token"]) {
                    // As the real one: using an old one twice ends the session.
                    self.refresh = None;
                    return say(400, json!({"error": {"code": "refresh_token_reused"}}));
                }
                self.renewals += 1;
                let reply = self.fresh();
                Say {
                    wait: self.slow,
                    ..say(200, reply)
                }
            }
            other => say(400, json!({"error": other})),
        }
    }

    fn fresh(&mut self) -> Value {
        self.serial += 1;
        let (access, refresh) = (
            format!("access-{}", self.serial),
            format!("refresh-{}", self.serial),
        );
        self.refresh = Some(refresh.clone());
        self.access.push(access.clone());
        json!({"access_token": access, "refresh_token": refresh, "token_type": "Bearer",
            "expires_in": self.expires_in, "scope": self.scopes})
    }

    /// What the person at the browser does with the link. Gives the address that the browser is sent back to.
    pub fn visit(&mut self, link: &str, code: &str) -> String {
        let url = reqwest::Url::parse(link).unwrap();
        let q: HashMap<String, String> = url.query_pairs().into_owned().collect();
        self.authorize = q.clone();
        self.challenge = q["code_challenge"].clone();
        assert_eq!(q["code_challenge_method"], "S256");
        let mut back;
        if url.path().starts_with("/router") {
            let Some(to) = q.get("callback_url") else {
                return String::new();
            };
            back = reqwest::Url::parse(to).unwrap();
        } else {
            self.redirect = q["redirect_uri"].clone();
            self.asked_nonce = q["nonce"].clone();
            back = reqwest::Url::parse(&self.redirect).unwrap();
            if q["client_id"] == "dynamic_agent_client" {
                self.client_id = format!("oaiapp_{}", self.serial);
                back.query_pairs_mut()
                    .append_pair("client_id", &self.client_id);
            }
        }
        back.query_pairs_mut()
            .append_pair("code", code)
            .append_pair("state", &q["state"]);
        back.into()
    }
}
