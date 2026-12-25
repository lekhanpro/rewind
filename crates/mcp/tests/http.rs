use rw_core::CancellationToken;
use rw_mcp::{Hub, ServerConfig, State};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Modern,
    /// Handshake, session and event streams.
    Old,
    Unauthorized,
    Redirect,
    Html,
    Hang,
    Huge,
}

struct Seen {
    method: String,
    headers: HashMap<String, String>,
    body: Value,
}

struct Fake {
    mode: Mode,
    seen: Mutex<Vec<Seen>>,
    session: Mutex<u32>,
    changed: Mutex<bool>,
}

impl Fake {
    async fn start(mode: Mode) -> (Arc<Self>, String) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/mcp?key=in-the-url",
            listener.local_addr().unwrap()
        );
        let fake = Arc::new(Fake {
            mode,
            seen: Mutex::default(),
            session: Mutex::new(0),
            changed: Mutex::new(false),
        });
        let server = fake.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let server = server.clone();
                tokio::spawn(async move { server.serve(stream).await });
            }
        });
        (fake, url)
    }

    /// One request per connection keeps this simple.
    async fn serve(&self, stream: TcpStream) -> Option<()> {
        let mut stream = BufReader::new(stream);
        let mut line = String::new();
        stream.read_line(&mut line).await.ok()?;
        let method = line.split(' ').next()?.to_string();
        let mut headers = HashMap::new();
        loop {
            let mut line = String::new();
            stream.read_line(&mut line).await.ok()?;
            let Some((k, v)) = line.trim().split_once(':') else {
                break;
            };
            headers.insert(k.to_ascii_lowercase(), v.trim().to_string());
        }
        let len = headers
            .get("content-length")
            .map_or(0, |l| l.parse().unwrap());
        let mut body = vec![0; len];
        stream.read_exact(&mut body).await.ok()?;
        let body: Value = serde_json::from_slice(&body).unwrap_or_default();
        self.seen.lock().unwrap().push(Seen {
            method: method.clone(),
            headers: headers.clone(),
            body: body.clone(),
        });
        let mut out = stream.into_inner();
        match self.mode {
            Mode::Modern => self.modern(&mut out, &headers, &body).await,
            Mode::Old => self.old(&mut out, &method, &headers, &body).await,
            Mode::Unauthorized => reply(&mut out, "401 Unauthorized", "", "").await,
            Mode::Redirect => {
                reply(
                    &mut out,
                    "307 Moved",
                    "location: https://example.com/x\r\n",
                    "",
                )
                .await
            }
            Mode::Html => {
                reply(
                    &mut out,
                    "200 OK",
                    "content-type: text/html\r\n",
                    "<h1>hi</h1>",
                )
                .await
            }
            Mode::Hang => tokio::time::sleep(Duration::from_secs(60)).await,
            Mode::Huge => {
                let _ = out
                    .write_all(b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\r\n")
                    .await;
                while out.write_all(&[b' '; 65536]).await.is_ok() {}
            }
        }
        Some(())
    }

    async fn modern(&self, out: &mut TcpStream, h: &HashMap<String, String>, body: &Value) {
        let get = |n: &str| h.get(n).map(String::as_str);
        let id = &body["id"];
        let error = |code: i64, m: &str| json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": m}});
        if get("mcp-protocol-version") != Some("2026-07-28")
            || get("mcp-method") != body["method"].as_str()
            || body["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] != "2026-07-28"
        {
            return json_reply(
                out,
                "400 Bad Request",
                "",
                &error(-32020, "header mismatch"),
            )
            .await;
        }
        let ok = |mut r: Value| {
            r["resultType"] = "complete".into();
            json!({"jsonrpc": "2.0", "id": id, "result": r})
        };
        match body["method"].as_str().unwrap() {
            "server/discover" => {
                let r = json!({"supportedVersions": ["2026-07-28"], "capabilities": {"tools": {"listChanged": true}}});
                json_reply(out, "200 OK", "", &ok(r)).await
            }
            "tools/list" => {
                let mark = if *self.changed.lock().unwrap() {
                    "Region"
                } else {
                    "Old"
                };
                let r = json!({"tools": [
                    {"name": "where", "inputSchema": {"type": "object", "properties":
                        {"region": {"type": "string", "x-mcp-header": mark}}}},
                    {"name": "broken", "inputSchema": {"type": "object", "properties":
                        {"region": {"type": "array", "x-mcp-header": "Region"}}}},
                    {"name": "slow", "inputSchema": {"type": "object"}},
                ]});
                json_reply(out, "200 OK", "", &ok(r)).await
            }
            "subscriptions/listen" => {
                stream_head(out, "").await;
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
            "tools/call" if body["params"]["name"] == "slow" => {
                stream_head(out, "").await;
                // Ends when the client hangs up, which is how a request is cancelled.
                let _ = out.read(&mut [0; 1]).await;
                *self.session.lock().unwrap() = 99;
            }
            "tools/call" => {
                // The header's name changed since the client asked for the list.
                *self.changed.lock().unwrap() = true;
                let Some(region) = get("mcp-param-region") else {
                    return json_reply(out, "400 Bad Request", "", &error(-32020, "no region"))
                        .await;
                };
                assert_eq!(get("mcp-name"), Some("where"));
                let r = json!({"content": [{"type": "text", "text": region}]});
                json_reply(out, "200 OK", "", &ok(r)).await
            }
            _ => json_reply(out, "404 Not Found", "", &error(-32601, "no method")).await,
        }
    }

    async fn old(
        &self,
        out: &mut TcpStream,
        method: &str,
        h: &HashMap<String, String>,
        body: &Value,
    ) {
        let id = &body["id"];
        let session = *self.session.lock().unwrap();
        if method == "POST" && body["method"] == "initialize" {
            *self.session.lock().unwrap() += 1;
            let r = json!({"jsonrpc": "2.0", "id": id, "result": {"protocolVersion": "2025-11-25",
                "capabilities": {"tools": {"listChanged": true}}, "serverInfo": {"name": "Old"}}});
            let header = format!("Mcp-Session-Id: s{}\r\n", session + 1);
            return json_reply(out, "200 OK", &header, &r).await;
        }
        match h.get("mcp-session-id") {
            None => return reply(out, "400 Bad Request", "", "Missing session").await,
            Some(s) if *s != format!("s{session}") => {
                return reply(out, "404 Not Found", "", "").await;
            }
            _ => {}
        }
        if h.get("mcp-protocol-version").map(String::as_str) != Some("2025-11-25") {
            return reply(out, "400 Bad Request", "", "Missing version").await;
        }
        let text = |t: &str| json!({"jsonrpc": "2.0", "id": id, "result": {"content": [{"type": "text", "text": t}]}});
        match (method, body["method"].as_str().unwrap_or_default()) {
            ("DELETE", _) => reply(out, "200 OK", "", "").await,
            // Coming back for the rest of a broken stream.
            ("GET", _) if h.contains_key("last-event-id") => {
                assert_eq!(h["last-event-id"], "e1");
                let call = self
                    .seen
                    .lock()
                    .unwrap()
                    .iter()
                    .rev()
                    .find(|s| s.body["method"] == "tools/call")
                    .unwrap()
                    .body["id"]
                    .clone();
                stream_head(out, "").await;
                let r = json!({"jsonrpc": "2.0", "id": call, "result": {"content": [{"type": "text", "text": "resumed"}]}});
                event(out, &r).await
            }
            // Wrong, but seen in the wild: it should be a 405.
            ("GET", _) => reply(out, "404 Not Found", "", "").await,
            (_, "tools/list") => {
                stream_head(out, "").await;
                event(
                    out,
                    &json!({"jsonrpc": "2.0", "id": 77, "method": "sampling/createMessage"}),
                )
                .await;
                let tools: Vec<_> = ["echo", "forget", "resume"]
                    .iter()
                    .map(|n| json!({"name": n, "inputSchema": {"type": "object"}}))
                    .collect();
                event(
                    out,
                    &json!({"jsonrpc": "2.0", "id": id, "result": {"tools": tools}}),
                )
                .await
            }
            (_, "tools/call") => match body["params"]["name"].as_str().unwrap() {
                "forget" => {
                    *self.session.lock().unwrap() += 100;
                    json_reply(out, "200 OK", "", &text("forgotten")).await
                }
                "resume" => {
                    stream_head(out, "").await;
                    let _ = out.write_all(b"id: e1\r\nretry: 60\r\ndata:\r\n\r\n").await;
                }
                _ => json_reply(out, "200 OK", "", &text("echo")).await,
            },
            _ => reply(out, "202 Accepted", "", "").await,
        }
    }

    fn count(&self, f: impl Fn(&Seen) -> bool) -> usize {
        self.seen.lock().unwrap().iter().filter(|s| f(s)).count()
    }
}

async fn reply(out: &mut TcpStream, status: &str, headers: &str, body: &str) {
    let len = body.len();
    let all = format!(
        "HTTP/1.1 {status}\r\n{headers}content-length: {len}\r\nconnection: close\r\n\r\n{body}"
    );
    let _ = out.write_all(all.as_bytes()).await;
}

async fn json_reply(out: &mut TcpStream, status: &str, headers: &str, body: &Value) {
    let headers = format!("content-type: application/json\r\n{headers}");
    reply(out, status, &headers, &body.to_string()).await
}

async fn stream_head(out: &mut TcpStream, headers: &str) {
    let head = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream; charset=utf-8\r\n{headers}connection: close\r\n\r\n: hello\r\n\r\n"
    );
    let _ = out.write_all(head.as_bytes()).await;
}

async fn event(out: &mut TcpStream, v: &Value) {
    let _ = out
        .write_all(format!("event: message\ndata: {v}\n\n").as_bytes())
        .await;
}

fn config(url: String) -> ServerConfig {
    ServerConfig {
        name: "web".into(),
        url: Some(url),
        headers: [(
            "Authorization".to_string(),
            "Bearer t0k3n-value".to_string(),
        )]
        .into(),
        startup_timeout_secs: Some(8),
        ..Default::default()
    }
}

async fn call(hub: &Hub, tool: &str, args: Value) -> anyhow::Result<(String, bool)> {
    hub.call(
        &format!("mcp__web__{tool}"),
        &args,
        CancellationToken::new(),
    )
    .await
}

#[tokio::test]
async fn the_stateless_protocol() {
    let (fake, url) = Fake::start(Mode::Modern).await;
    let hub = Hub::connect(vec![config(url)]).await;
    let s = &hub.status()[0];
    assert_eq!(
        (&s.state, s.protocol.as_deref()),
        (&State::Ready, Some("2026-07-28"))
    );
    let names: Vec<_> = hub.tools().into_iter().map(|t| t.name).collect();
    assert_eq!(names, ["mcp__web__slow", "mcp__web__where"]);
    assert!(s.notes[0].contains("broken"), "{:?}", s.notes);
    // Refused first, because the header is now called something else.
    let r = call(&hub, "where", json!({"region": "Zürich"}))
        .await
        .unwrap();
    assert_eq!(r, ("=?base64?WsO8cmljaA==?=".into(), true));
    assert_eq!(fake.count(|s| s.body["method"] == "tools/call"), 2);

    let cancel = CancellationToken::new();
    let stopper = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        stopper.cancel();
    });
    let r = hub.call("mcp__web__slow", &json!({}), cancel).await;
    assert!(r.unwrap_err().to_string().contains("cancelled"));
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        if *fake.session.lock().unwrap() == 99 {
            break;
        }
    }
    assert_eq!(
        *fake.session.lock().unwrap(),
        99,
        "the connection was closed"
    );
    hub.shutdown().await;
    assert_eq!(
        fake.count(|s| s.headers["authorization"] != "Bearer t0k3n-value"),
        0
    );
    assert_eq!(
        fake.count(|s| s.method != "POST" || s.body["method"] == "initialize"),
        0
    );
    assert_eq!(
        fake.count(|s| s.body["method"] == "subscriptions/listen"),
        1
    );
}

#[tokio::test]
async fn sessions_and_streams_of_older_servers() {
    let (fake, url) = Fake::start(Mode::Old).await;
    let hub = Hub::connect(vec![config(url)]).await;
    assert_eq!(hub.status()[0].state, State::Ready, "{:?}", hub.status());
    assert_eq!(call(&hub, "echo", json!({})).await.unwrap().0, "echo");
    assert_eq!(call(&hub, "resume", json!({})).await.unwrap().0, "resumed");
    assert_eq!(
        fake.count(|s| s.body["method"] == "initialize"),
        1,
        "a GET answered 404 is no lost session"
    );
    // The next call meets a 404 and has to begin a new session on its own.
    call(&hub, "forget", json!({})).await.unwrap();
    assert_eq!(call(&hub, "echo", json!({})).await.unwrap().0, "echo");
    assert_eq!(fake.count(|s| s.body["method"] == "initialize"), 2);
    hub.shutdown().await;
    assert!(fake.count(|s| s.body["id"] == 77 && s.body["error"]["code"] == -32601) >= 1);
    assert!(fake.count(|s| s.method == "DELETE") >= 1);
}

#[tokio::test]
async fn misbehaviour_is_explained() {
    let nobody = {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        format!("http://{}/?key=in-the-url", l.local_addr().unwrap())
    };
    let mut cases = vec![(nobody, "cannot connect")];
    for (mode, want) in [
        (Mode::Unauthorized, "set an Authorization header"),
        (Mode::Redirect, "redirects to https://example.com/x"),
        (Mode::Html, "Is this the right URL?"),
        (Mode::Hang, "did not get ready within 4"),
        (Mode::Huge, "larger than 16 MB"),
    ] {
        cases.push((Fake::start(mode).await.1, want));
    }
    cases.push(("ftp://x".into(), "must begin with http"));
    let configs = cases.iter().enumerate().map(|(i, (url, _))| ServerConfig {
        name: format!("s{i}"),
        startup_timeout_secs: Some(4),
        ..config(url.clone())
    });
    let hub = Hub::connect(configs.collect()).await;
    hub.settled().await;
    for (s, (_, want)) in hub.status().iter().zip(&cases) {
        let State::Failed(why) = &s.state else {
            panic!("{s:?}")
        };
        assert!(why.contains(want), "{why:?} lacks {want:?}");
        assert!(
            !why.contains("in-the-url") && !why.contains("t0k3n"),
            "{why}"
        );
    }
    hub.shutdown().await;
}
