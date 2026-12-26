//! Every wire format against a local server that plays back prepared streams.

use rw_core::{CancellationToken, Delta, Message, Provider, Reply, Request, ToolSpec};
use rw_llm::{Config, Kind, Timing};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::mpsc,
};

const KEY: &str = "sk-very-secret";

enum Answer {
    /// A good stream, sent in pieces of this many bytes, then closed.
    Stream(String, usize),
    /// The same, but the connection stays open and silent afterwards.
    Hang(String),
    /// Closed in the middle of a chunk.
    Broken(String),
    Status(u16, &'static str, String),
    /// Closed without a word.
    Drop,
}
use Answer::*;

struct Server {
    llm: rw_llm::Server,
    model: Arc<dyn Provider>,
    /// Head and body of every request.
    seen: Arc<Mutex<Vec<(String, Value)>>>,
}

async fn server(kind: Kind, model: &str, answers: Vec<Answer>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(vec![]));
    let log = seen.clone();
    tokio::spawn(async move {
        let mut open = vec![];
        for answer in answers {
            let (mut socket, _) = listener.accept().await.unwrap();
            socket.set_nodelay(true).unwrap();
            let mut got = vec![];
            let (head, body) = loop {
                let mut buffer = [0; 4096];
                let n = socket.read(&mut buffer).await.unwrap();
                assert!(n > 0, "request cut off");
                got.extend_from_slice(&buffer[..n]);
                let text = String::from_utf8_lossy(&got).into_owned();
                if let Some((head, body)) = text.split_once("\r\n\r\n")
                    && let Ok(body) = serde_json::from_str(if head.starts_with("GET") {
                        "null"
                    } else {
                        body
                    })
                {
                    break (head.to_lowercase(), body);
                }
            };
            log.lock().unwrap().push((head, body));
            let ok = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n";
            match answer {
                Stream(text, size) => {
                    socket
                        .write_all(format!("{ok}connection: close\r\n\r\n").as_bytes())
                        .await
                        .unwrap();
                    for piece in text.as_bytes().chunks(size) {
                        socket.write_all(piece).await.unwrap();
                        tokio::task::yield_now().await;
                    }
                }
                Hang(text) => {
                    socket
                        .write_all(format!("{ok}connection: close\r\n\r\n{text}").as_bytes())
                        .await
                        .unwrap();
                    open.push(socket);
                }
                Broken(text) => {
                    let head = format!(
                        "{ok}transfer-encoding: chunked\r\n\r\n{:x}\r\n{text}",
                        text.len() + 50
                    );
                    socket.write_all(head.as_bytes()).await.unwrap();
                }
                Status(code, headers, body) => {
                    let text = format!(
                        "HTTP/1.1 {code} X\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    socket.write_all(text.as_bytes()).await.unwrap();
                }
                Drop => {}
            }
        }
        // Keeps silent connections open until the test ends.
        std::future::pending::<()>().await;
    });
    let config = Config {
        kind,
        base_url,
        model: model.into(),
        api_key: Some(KEY.into()),
        max_output: 1000,
        headers: vec![("x-extra".into(), "yes".into())],
    };
    let timing = Timing {
        idle: Duration::from_millis(400),
        load: Duration::from_millis(400),
        backoff: Duration::from_millis(5),
        retries: 2,
        longest_wait: Duration::from_secs(5),
    };
    let llm = rw_llm::Server::with_timing(config, timing).unwrap();
    Server {
        model: llm.provider(None, None).unwrap(),
        llm,
        seen,
    }
}

fn request(messages: Vec<Message>) -> Request {
    let schema = json!({"type": "object", "properties": {"path": {"type": "string"}}});
    let tool = ToolSpec {
        name: "read".into(),
        description: "Read a file".into(),
        schema,
    };
    Request {
        system: "Be brief.".into(),
        messages,
        tools: vec![tool],
        lane: 0,
    }
}

fn hello() -> Request {
    request(vec![Message::User { text: "hi".into() }])
}

impl Server {
    /// The reply, the streamed text and the streamed thinking.
    async fn ask(&self, req: Request) -> (anyhow::Result<Reply>, String, String) {
        let (tx, mut rx) = mpsc::channel(2);
        let listen = async {
            let (mut text, mut thinking) = (String::new(), String::new());
            while let Some(delta) = rx.recv().await {
                match delta {
                    Delta::Text(t) => text += &t,
                    Delta::Thinking(t) => thinking += &t,
                    Delta::Wait { .. } | Delta::Handed { .. } => {}
                }
            }
            (text, thinking)
        };
        let (reply, (text, thinking)) =
            tokio::join!(self.model.reply(req, tx, CancellationToken::new()), listen);
        (reply, text, thinking)
    }

    /// Asks, and adds the reply to the conversation.
    async fn turn(&self, messages: &mut Vec<Message>, user: &str) -> Reply {
        messages.push(Message::User { text: user.into() });
        let reply = self.ask(request(messages.clone())).await.0.unwrap();
        let kept = reply.clone();
        messages.push(Message::Assistant {
            text: kept.text,
            calls: kept.calls,
            opaque: kept.opaque,
        });
        reply
    }

    fn head(&self, i: usize) -> String {
        self.seen.lock().unwrap()[i].0.clone()
    }

    async fn error(&self) -> String {
        let error = format!("{:?}", self.ask(hello()).await.0.unwrap_err());
        assert!(!error.contains(KEY), "{error}");
        error
    }

    fn body(&self, i: usize) -> Value {
        self.seen.lock().unwrap()[i].1.clone()
    }

    fn requests(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

fn data(events: &[Value]) -> String {
    events.iter().map(|e| format!("data: {e}\n\n")).collect()
}

fn delta(delta: Value) -> Value {
    json!({"id": "c", "object": "chat.completion.chunk", "choices": [{"index": 0, "delta": delta, "finish_reason": null}]})
}

fn end(reason: &str) -> Value {
    json!({"choices": [{"index": 0, "delta": {}, "finish_reason": reason}]})
}

fn openai_stream() -> String {
    let call = |index: u32, id: Value, name: Value, args: &str| {
        delta(
            json!({"tool_calls": [{"index": index, "id": id, "function": {"name": name, "arguments": args}}]}),
        )
    };
    ": OPENROUTER PROCESSING\n\n".to_string()
        + &data(&[
            delta(json!({"role": "assistant", "content": null, "reasoning_content": "Let me "})),
            delta(json!({"reasoning_content": "sée 🦀"})),
            delta(json!({"content": "Reading "})),
            delta(json!({"content": "日本.md"})),
            call(0, json!("call_a"), json!("read"), ""),
            call(0, Value::Null, Value::Null, "{\"path\":"),
            call(1, json!("call_b"), json!("read"), "{\"path\":\"b\"}"),
            call(0, Value::Null, Value::Null, "\"日本.md\"}"),
            end("tool_calls"),
            json!({"choices": [], "usage": {"prompt_tokens": 90, "completion_tokens": 12,
                "prompt_tokens_details": {"cached_tokens": 64}}}),
        ])
        + "data: [DONE]\n\n"
}

#[tokio::test]
async fn openai_streams_however_it_is_cut() {
    let crlf = openai_stream().replace('\n', "\r\n");
    let server = server(
        Kind::OpenAi,
        "m",
        vec![
            Stream(openai_stream(), 1),
            Stream(crlf, 7),
            Stream(openai_stream(), 1 << 20),
        ],
    )
    .await;
    for _ in 0..3 {
        let (reply, text, thinking) = server.ask(hello()).await;
        let reply = reply.unwrap();
        assert_eq!(
            (text.as_str(), thinking.as_str()),
            ("Reading 日本.md", "Let me sée 🦀")
        );
        assert_eq!(reply.text, text);
        assert_eq!(
            (reply.usage.input, reply.usage.output, reply.usage.cached),
            (90, 12, 64)
        );
        let calls: Vec<_> = reply
            .calls
            .iter()
            .map(|c| (c.id.as_str(), c.args.clone()))
            .collect();
        assert_eq!(
            calls,
            [
                ("call_a", json!({"path": "日本.md"})),
                ("call_b", json!({"path": "b"}))
            ]
        );
        assert!(!reply.truncated);
    }
    let (head, body) = server.seen.lock().unwrap()[0].clone();
    assert!(head.starts_with("post /v1/chat/completions "));
    assert!(
        head.contains(&format!("authorization: bearer {KEY}")) && head.contains("x-extra: yes")
    );
    assert_eq!(
        body["messages"][0],
        json!({"role": "system", "content": "Be brief."})
    );
    assert_eq!(body["stream_options"]["include_usage"], true);
    assert_eq!(body["max_tokens"], 1000);
    assert_eq!(body["tools"][0]["function"]["name"], "read");
}

#[tokio::test]
async fn openai_sends_the_turn_back() {
    let done = data(&[delta(json!({"content": "ok"})), end("stop")]);
    let server = server(
        Kind::OpenAi,
        "m",
        vec![Stream(openai_stream(), 100), Stream(done, 100)],
    )
    .await;
    let reply = server.ask(hello()).await.0.unwrap();
    let mut messages = hello().messages;
    messages.push(Message::Assistant {
        text: reply.text,
        calls: reply.calls,
        opaque: reply.opaque,
    });
    messages.push(Message::Tool {
        call_id: "call_a".into(),
        output: String::new(),
        ok: true,
    });
    messages.push(Message::Tool {
        call_id: "call_b".into(),
        output: "none".into(),
        ok: false,
    });
    // This stream has no [DONE] and no usage.
    assert_eq!(server.ask(request(messages)).await.0.unwrap().text, "ok");
    let body = server.body(1);
    assert_eq!(body["messages"][2]["reasoning_content"], "Let me sée 🦀");
    assert_eq!(
        body["messages"][2]["tool_calls"][0]["function"]["arguments"],
        "{\"path\":\"日本.md\"}"
    );
    assert_eq!(
        body["messages"][3],
        json!({"role": "tool", "tool_call_id": "call_a", "content": "(no output)"})
    );
    assert_eq!(body["messages"][4]["content"], "[failed]\nnone");
}

#[tokio::test]
async fn openai_odd_endings() {
    let part = data(&[delta(json!({"content": "half"}))]);
    let error = json!({"error": {"code": 502, "message": "upstream died"}, "choices": [{"finish_reason": "error"}]});
    let server = server(
        Kind::OpenAi,
        "m",
        vec![
            Stream(data(&[delta(json!({"content": "cut"})), end("length")]), 50),
            // Finished, but the connection is left open.
            Hang(data(&[delta(json!({"content": "x"})), end("stop")])),
            Stream(part.clone(), 50),
            Broken(part.clone()),
            Stream(part + &data(&[error]), 50),
        ],
    )
    .await;
    assert!(server.ask(hello()).await.0.unwrap().truncated);
    assert_eq!(server.ask(hello()).await.0.unwrap().text, "x");
    assert!(
        server
            .error()
            .await
            .contains("before the reply was complete")
    );
    assert!(server.error().await.contains("connection failed"));
    assert!(server.error().await.contains("upstream died"));
    // Nothing is retried once text is out.
    assert_eq!(server.requests(), 5);
}

#[tokio::test]
async fn a_conversation_that_does_not_fit_is_an_error_of_its_own() {
    let said = |m: &str| Status(400, "", json!({"error": {"message": m}}).to_string());
    let coded = json!({"error": {"code": "context_length_exceeded", "message": "Too much."}});
    let server = server(
        Kind::OpenAi,
        "m",
        vec![
            said("prompt is too long: 208310 tokens > 200000 maximum"),
            Status(400, "", coded.to_string()),
            Stream(data(&[coded]), 50),
            said("something else is wrong"),
        ],
    )
    .await;
    for limit in [Some(200_000), None, None] {
        let error = server.ask(hello()).await.0.unwrap_err();
        assert!(format!("{error:#}").contains("compact it"), "{error:#}");
        let long = error.downcast_ref::<rw_llm::TooLong>();
        assert_eq!(long.expect("it does not fit").limit, limit);
    }
    let error = server.ask(hello()).await.0.unwrap_err();
    assert!(error.downcast_ref::<rw_llm::TooLong>().is_none());
}

#[tokio::test]
async fn openai_learns_what_a_server_refuses() {
    let good = || Stream(data(&[delta(json!({"content": "ok"})), end("stop")]), 50);
    let refuse = |m: &str| Status(400, "", json!({"error": {"message": m}}).to_string());
    let server = server(
        Kind::OpenAi,
        "m",
        vec![
            refuse("Unsupported parameter: 'max_tokens'. Use 'max_completion_tokens' instead."),
            refuse("Unknown field stream_options"),
            good(),
            good(),
            refuse("max_tokens is too large"),
        ],
    )
    .await;
    for i in [2, 3] {
        server.ask(hello()).await.0.unwrap();
        let body = server.body(i);
        assert_eq!(body["max_completion_tokens"], 1000);
        assert!(body.get("max_tokens").is_none() && body.get("stream_options").is_none());
    }
    assert!(server.error().await.contains("too large"));
}

#[tokio::test]
async fn retries_before_the_first_delta() {
    let busy = data(&[json!({"error": {"type": "server_error", "message": "busy"}})]);
    let good = || Stream(data(&[delta(json!({"content": "ok"})), end("stop")]), 50);
    let server = server(
        Kind::OpenAi,
        "m",
        vec![
            Status(429, "retry-after: 1\r\n", "slow down".into()),
            Drop,
            good(),
            Stream(busy, 50),
            Hang(String::new()),
            good(),
        ],
    )
    .await;
    let start = Instant::now();
    assert_eq!(server.ask(hello()).await.0.unwrap().text, "ok");
    assert!(
        start.elapsed() >= Duration::from_secs(1),
        "retry-after was ignored"
    );
    assert_eq!(server.ask(hello()).await.0.unwrap().text, "ok");
    assert_eq!(server.requests(), 6);
}

#[tokio::test]
async fn gives_up_with_a_useful_error() {
    let down = || Status(503, "", "down".into());
    let quota = json!({"error": {"message": "no money", "code": "insufficient_quota"}}).to_string();
    let server = server(
        Kind::OpenAi,
        "m",
        vec![
            down(),
            down(),
            down(),
            Status(
                401,
                "",
                json!({"error": {"message": format!("bad key {KEY}")}}).to_string(),
            ),
            Status(429, "", quota),
            Status(429, "retry-after: 900\r\n", "later".into()),
            Status(307, "location: http://127.0.0.1:1/\r\n", String::new()),
        ],
    )
    .await;
    let error = server.error().await;
    assert!(
        error.contains("503: down") && error.contains("3 tries"),
        "{error}"
    );
    let error = server.error().await;
    assert!(
        error.contains("401") && error.contains("[hidden]"),
        "{error}"
    );
    assert!(server.error().await.contains("no money"));
    assert!(server.error().await.contains("15 min"));
    assert!(server.error().await.contains("redirect"));
    assert_eq!(server.requests(), 7);
}

#[tokio::test]
async fn cancels_promptly() {
    let part = data(&[delta(json!({"content": "x"}))]);
    // While streaming, before any answer, and while waiting to retry.
    let answers = vec![
        Hang(part),
        Hang(String::new()),
        Status(503, "retry-after: 4\r\n", String::new()),
    ];
    let server = server(Kind::OpenAi, "m", answers).await;
    for _ in 0..3 {
        let (tx, _rx) = mpsc::channel(2);
        let cancel = CancellationToken::new();
        let stop = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            cancel.cancel();
            Instant::now()
        };
        let (reply, at) = tokio::join!(server.model.reply(hello(), tx, cancel.clone()), stop);
        assert_eq!(reply.unwrap_err().to_string(), "cancelled");
        assert!(at.elapsed() < Duration::from_millis(100));
    }
    assert_eq!(server.requests(), 3);
}

fn named(events: &[Value]) -> String {
    events
        .iter()
        .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
        .collect()
}

fn part(index: u32, delta: Value) -> Value {
    json!({"type": "content_block_delta", "index": index, "delta": delta})
}

fn block(index: u32, block: Value) -> Value {
    json!({"type": "content_block_start", "index": index, "content_block": block})
}

fn start() -> Value {
    json!({"type": "message_start", "message": {"id": "m", "role": "assistant", "content": [],
        "usage": {"input_tokens": 10, "cache_creation_input_tokens": 20, "cache_read_input_tokens": 70, "output_tokens": 1}}})
}

fn stop(reason: &str) -> Vec<Value> {
    vec![
        json!({"type": "message_delta", "delta": {"stop_reason": reason, "stop_details": {"category": "bio"}},
            "usage": {"output_tokens": 33}}),
        json!({"type": "message_stop"}),
    ]
}

fn anthropic_stream() -> String {
    let mut events = vec![
        start(),
        block(
            0,
            json!({"type": "thinking", "thinking": "", "signature": ""}),
        ),
        json!({"type": "ping"}),
        part(0, json!({"type": "thinking_delta", "thinking": ""})),
        part(0, json!({"type": "thinking_delta", "thinking": "Hm, 日"})),
        part(0, json!({"type": "thinking_delta", "thinking": "本"})),
        part(0, json!({"type": "signature_delta", "signature": "c2ln"})),
        json!({"type": "content_block_stop", "index": 0}),
        block(1, json!({"type": "redacted_thinking", "data": "xyz"})),
        block(2, json!({"type": "text", "text": ""})),
        part(2, json!({"type": "text_delta", "text": "I'll "})),
        part(2, json!({"type": "text_delta", "text": "read."})),
        json!({"type": "something_new", "x": 1}),
    ];
    for (i, path) in [(3, "a"), (4, "é")] {
        events.push(block(
            i,
            json!({"type": "tool_use", "id": format!("toolu_{i}"), "name": "read", "input": {}}),
        ));
        events.push(part(
            i,
            json!({"type": "input_json_delta", "partial_json": ""}),
        ));
        events.push(part(
            i,
            json!({"type": "input_json_delta", "partial_json": "{\"pa"}),
        ));
        events.push(part(
            i,
            json!({"type": "input_json_delta", "partial_json": format!("th\": \"{path}\"}}")}),
        ));
    }
    events.extend(stop("tool_use"));
    named(&events)
}

#[tokio::test]
async fn anthropic_streams_and_sends_thinking_back() {
    let mut last = vec![start(), block(0, json!({"type": "text", "text": "ok"}))];
    last.extend(stop("end_turn"));
    let crlf = anthropic_stream().replace('\n', "\r\n");
    let server = server(
        Kind::Anthropic,
        "claude-opus-5-6",
        vec![
            Stream(anthropic_stream(), 1),
            Stream(crlf, 5),
            Stream(named(&last), 9),
        ],
    )
    .await;
    server.ask(hello()).await.0.unwrap();
    let (reply, text, thinking) = server.ask(hello()).await;
    let reply = reply.unwrap();
    assert_eq!(
        (text.as_str(), thinking.as_str()),
        ("I'll read.", "Hm, 日本")
    );
    assert_eq!(
        (reply.usage.input, reply.usage.output, reply.usage.cached),
        (100, 33, 70)
    );
    assert_eq!(reply.calls[1].args, json!({"path": "é"}));

    let mut messages = hello().messages;
    messages.push(Message::Assistant {
        text: reply.text,
        calls: reply.calls,
        opaque: reply.opaque,
    });
    for id in ["toolu_3", "toolu_4"] {
        messages.push(Message::Tool {
            call_id: id.into(),
            output: "o".into(),
            ok: true,
        });
    }
    assert_eq!(server.ask(request(messages)).await.0.unwrap().text, "ok");
    let (head, body) = server.seen.lock().unwrap()[2].clone();
    assert!(head.starts_with("post /v1/messages ") && head.contains(&format!("x-api-key: {KEY}")));
    assert!(head.contains("anthropic-version: "));
    assert_eq!(body["messages"].as_array().unwrap().len(), 3);
    assert_eq!(
        body["messages"][1]["content"],
        json!([
            {"type": "thinking", "thinking": "Hm, 日本", "signature": "c2ln"},
            {"type": "redacted_thinking", "data": "xyz"},
            {"type": "text", "text": "I'll read."},
            {"type": "tool_use", "id": "toolu_3", "name": "read", "input": {"path": "a"}},
            {"type": "tool_use", "id": "toolu_4", "name": "read", "input": {"path": "é"}},
        ])
    );
    assert_eq!(body["messages"][2]["content"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn anthropic_errors() {
    let overloaded =
        || json!({"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}});
    let text = block(0, json!({"type": "text", "text": "some"}));
    let mut good = vec![start(), text];
    good.extend(stop("end_turn"));
    let mut cut = vec![
        start(),
        block(
            0,
            json!({"type": "tool_use", "id": "t", "name": "write", "input": {}}),
        ),
        part(
            0,
            json!({"type": "input_json_delta", "partial_json": "{\"path\": \"a"}),
        ),
    ];
    cut.extend(stop("max_tokens"));
    let mut refusal = vec![start()];
    refusal.extend(stop("refusal"));
    let server = server(
        Kind::Anthropic,
        "claude-opus-5-6",
        vec![
            Status(529, "", overloaded().to_string()),
            Stream(named(&[start(), overloaded()]), 50),
            Stream(named(&good), 50),
            Stream(named(&cut), 50),
            Stream(named(&refusal), 50),
        ],
    )
    .await;
    assert_eq!(server.ask(hello()).await.0.unwrap().text, "some");
    assert_eq!(server.requests(), 3);
    let reply = server.ask(hello()).await.0.unwrap();
    assert!(reply.truncated);
    assert_eq!(reply.calls[0].args, json!("{\"path\": \"a"));
    assert!(server.error().await.contains("declined this request (bio)"));
    assert_eq!(server.requests(), 5);
}

const BOUND: &str = "messages.1.content.0: Invalid `signature` in `thinking` block. The block is bound to a different conversation. Remove the block, or set `thinking.block_binding.prefix_mismatch_behavior` to \"drop_block\".";

fn refuse(message: &str) -> Answer {
    let error =
        json!({"type": "error", "error": {"type": "invalid_request_error", "message": message}});
    Status(400, "", error.to_string())
}

fn thought(n: u32) -> Answer {
    let mut events = vec![
        start(),
        block(
            0,
            json!({"type": "thinking", "thinking": "", "signature": format!("s{n}")}),
        ),
        block(1, json!({"type": "text", "text": format!("t{n}")})),
    ];
    events.extend(stop("end_turn"));
    Stream(named(&events), 50)
}

/// The signatures in a request.
fn signatures(body: &Value) -> Vec<String> {
    let blocks = body["messages"].as_array().unwrap().iter();
    let blocks = blocks.flat_map(|m| m["content"].as_array().unwrap());
    blocks
        .filter_map(|b| b["signature"].as_str().map(str::to_string))
        .collect()
}

#[tokio::test]
async fn anthropic_drops_thinking_that_no_longer_fits_from_then_on() {
    let answers = vec![
        thought(1),
        refuse(BOUND),
        thought(2),
        thought(3),
        thought(4),
    ];
    let server = server(Kind::Anthropic, "claude-opus-5-6", answers).await;
    let mut chat = vec![];
    server.turn(&mut chat, "a").await;
    let mut other = chat.clone();
    server.turn(&mut chat, "b").await;
    // Also after the session was saved and loaded.
    let saved = serde_json::to_string(&chat).unwrap();
    let mut chat = serde_json::from_str(&saved).unwrap();
    server.turn(&mut chat, "c").await;
    // One refusal, not one per turn.
    assert_eq!(server.requests(), 4);
    let asked = |i| {
        let set = server.body(i)["thinking"]["block_binding"]["prefix_mismatch_behavior"].clone();
        let header = "anthropic-beta: thinking-binding-controls-2026-08-01";
        assert_eq!(server.head(i).contains(header), !set.is_null());
        set == "drop_block"
    };
    assert_eq!([0, 1, 2, 3].map(asked), [false, false, true, true]);
    // Everything is still sent, and the server picks out what is still good.
    assert_eq!(signatures(&server.body(3)), ["s1", "s2"]);
    // Other conversations are left alone, even forks of this one.
    server.turn(&mut other, "d").await;
    assert!(!asked(4));
}

#[tokio::test]
async fn anthropic_strips_thinking_where_the_setting_is_unknown() {
    let answers = vec![
        thought(1),
        refuse(BOUND),
        refuse("thinking.adaptive.block_binding: Extra inputs are not permitted"),
        thought(2),
        thought(3),
    ];
    let server = server(Kind::Anthropic, "claude-opus-5-6", answers).await;
    let mut chat = vec![];
    for user in ["a", "b", "c"] {
        server.turn(&mut chat, user).await;
    }
    assert_eq!(server.requests(), 5);
    // What came after the change is good, and stays.
    let sent: Vec<_> = (0..5)
        .map(|i| signatures(&server.body(i)).join(" "))
        .collect();
    assert_eq!(sent, ["", "s1", "s1", "", "s2"]);
    assert!(server.body(4)["thinking"].get("block_binding").is_none());
}

#[tokio::test]
async fn anthropic_does_not_trust_an_unknown_ending() {
    let ending = |reason: &str| {
        let mut events = vec![start(), block(0, json!({"type": "text", "text": "x"}))];
        events.extend(stop(reason));
        Stream(named(&events), 50)
    };
    let answers = vec![ending("schema_enforcement_failed"), ending("pause_turn")];
    let server = server(Kind::Anthropic, "claude-opus-5-6", answers).await;
    assert!(server.error().await.contains("schema_enforcement_failed"));
    assert!(server.ask(hello()).await.0.unwrap().truncated);
}

#[tokio::test]
async fn openai_does_not_trust_an_unknown_ending() {
    let ending = |reason: &str| Stream(data(&[end(reason)]), 50);
    let call = json!({"tool_calls": [{"index": 0, "id": "a", "function": {"name": "read", "arguments": "{}"}}]});
    let answers = vec![
        // Nothing was sent yet, so these are tried again.
        ending("insufficient_system_resource"),
        ending("aborted"),
        Stream(data(&[delta(json!({"content": "ok"})), end("stop")]), 50),
        Stream(
            data(&[delta(json!({"content": "half"})), end("aborted")]),
            50,
        ),
        Stream(data(&[delta(call), end("something_new")]), 50),
    ];
    let server = server(Kind::OpenAi, "m", answers).await;
    assert_eq!(server.ask(hello()).await.0.unwrap().text, "ok");
    assert!(server.error().await.contains("incomplete"));
    assert!(server.error().await.contains("something_new"));
    assert_eq!(server.requests(), 5);
}

#[tokio::test]
async fn never_shows_part_of_a_key() {
    // The cut to 600 characters would fall into the key.
    let long = |n: usize| format!("{}{KEY} and more {}", "x".repeat(n), "y".repeat(500));
    let mut answers = vec![];
    for n in 580..600 {
        let text = long(n);
        answers.push(match n % 3 {
            0 => Status(400, "", text),
            1 => Status(400, "", json!({"error": {"message": text}}).to_string()),
            _ => Stream(data(&[json!({"error": {"message": text}})]), 50),
        });
    }
    let server = server(Kind::OpenAi, "m", answers).await;
    for _ in 580..600 {
        let error = server.error().await;
        assert!(!error.contains(&KEY[..4]), "{error}");
        assert!(error.len() < 700);
    }
}

#[tokio::test]
async fn follows_what_the_server_says_about_retries() {
    let good = || Stream(data(&[delta(json!({"content": "ok"})), end("stop")]), 50);
    let reset = format!("x-ratelimit-reset: {}\r\n", rw_core::now_ms() + 700);
    let answers = vec![
        Status(402, "retry-after: 0\r\n", "busy".into()),
        Status(409, "", "again".into()),
        good(),
        Status(429, Box::leak(reset.into_boxed_str()), "free limit".into()),
        good(),
        Status(402, "", "no credit".into()),
        Status(
            503,
            "x-should-retry: false\r\nretry-after: 1\r\n",
            "no".into(),
        ),
        Status(
            429,
            "x-ratelimit-reset: 99999999999999\r\n",
            "tomorrow".into(),
        ),
    ];
    let start = Instant::now();
    let server = server(Kind::OpenAi, "m", answers).await;
    assert_eq!(server.ask(hello()).await.0.unwrap().text, "ok");
    assert_eq!(server.ask(hello()).await.0.unwrap().text, "ok");
    assert!(start.elapsed() >= Duration::from_millis(690));
    assert!(server.error().await.contains("402: no credit"));
    assert!(server.error().await.contains("503: no"));
    assert!(server.error().await.contains("asks to wait"));
    assert_eq!(server.requests(), 8);
}

fn responses_items() -> [Value; 4] {
    [
        json!({"type": "reasoning", "id": "rs_1", "summary": [{"type": "summary_text", "text": "Hm"}], "encrypted_content": "enc"}),
        json!({"type": "message", "id": "msg_1", "role": "assistant", "status": "completed", "phase": "commentary",
            "content": [{"type": "output_text", "text": "Reading 日本", "annotations": []}]}),
        json!({"type": "function_call", "id": "fc_1", "call_id": "call_a", "name": "read", "arguments": "{\"path\":\"a\"}", "status": "completed"}),
        json!({"type": "function_call", "id": "fc_2", "call_id": "call_b", "name": "read", "arguments": "{\"path\"", "status": "completed"}),
    ]
}

fn finished(status: &str, reason: Value) -> Value {
    json!({"type": format!("response.{status}"), "response": {"status": status, "error": null,
        "incomplete_details": reason, "output": [], "usage": {"input_tokens": 90, "output_tokens": 12,
            "input_tokens_details": {"cached_tokens": 64}, "output_tokens_details": {"reasoning_tokens": 5}}}})
}

fn said(index: u32, text: &str) -> Value {
    json!({"type": "response.output_text.delta", "output_index": index, "content_index": 0, "delta": text})
}

fn responses_stream() -> String {
    let summary = |text: &str| json!({"type": "response.reasoning_summary_text.delta", "output_index": 0, "delta": text});
    let mut events = vec![
        json!({"type": "response.created", "response": {"status": "in_progress"}}),
        json!({"type": "response.output_item.added", "output_index": 0,
            "item": {"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "e"}}),
        summary("Hm"),
        json!({"type": "response.reasoning_summary_part.added", "output_index": 0, "summary_index": 1}),
        summary("ok"),
        said(1, "Reading "),
        said(1, "日本"),
        json!({"type": "response.function_call_arguments.delta", "output_index": 2, "delta": "{"}),
    ];
    for (i, item) in responses_items().into_iter().enumerate() {
        events.push(json!({"type": "response.output_item.done", "output_index": i, "item": item}));
    }
    events.push(finished("completed", Value::Null));
    named(&events)
}

#[tokio::test]
async fn responses_stream_and_send_reasoning_back() {
    let done = named(&[
        said(0, "One."),
        said(1, "Two."),
        finished("completed", Value::Null),
    ]);
    let crlf = responses_stream().replace('\n', "\r\n");
    let answers = vec![
        Stream(responses_stream(), 1),
        Stream(crlf, 7),
        Stream(done, 50),
    ];
    let server = server(Kind::Responses, "gpt-6.2-sol", answers).await;
    server.ask(hello()).await.0.unwrap();
    let (reply, text, thinking) = server.ask(hello()).await;
    let reply = reply.unwrap();
    assert_eq!(
        (text.as_str(), thinking.as_str()),
        ("Reading 日本", "Hm\n\nok")
    );
    assert_eq!(reply.text, text);
    assert_eq!(
        (reply.usage.input, reply.usage.output, reply.usage.cached),
        (90, 12, 64)
    );
    assert_eq!(reply.calls[0].args, json!({"path": "a"}));
    assert_eq!(reply.calls[1].args, json!("{\"path\""));

    let mut messages = hello().messages;
    // A turn that came from another provider.
    messages.push(Message::Assistant {
        text: "Earlier.".into(),
        calls: vec![rw_core::ToolCall {
            id: "toolu_1".into(),
            name: "read".into(),
            args: json!({"path": "z"}),
        }],
        opaque: Some(json!({"kind": "anthropic", "content": []})),
    });
    messages.push(Message::Tool {
        call_id: "toolu_1".into(),
        output: "z".into(),
        ok: false,
    });
    messages.push(Message::Assistant {
        text: reply.text,
        calls: reply.calls,
        opaque: reply.opaque,
    });
    let (last, text, _) = server.ask(request(messages)).await;
    assert_eq!(
        (last.unwrap().text, text.as_str()),
        (text.clone(), "One.\n\nTwo.")
    );
    let (head, body) = server.seen.lock().unwrap()[2].clone();
    assert!(head.starts_with("post /v1/responses "));
    assert!(head.contains(&format!("authorization: bearer {KEY}")));
    assert_eq!(
        (
            &body["store"],
            &body["instructions"],
            &body["max_output_tokens"]
        ),
        (&json!(false), &json!("Be brief."), &json!(1000))
    );
    assert_eq!(body["reasoning"], json!({"summary": "auto"}));
    assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
    assert_eq!(
        (&body["tools"][0]["name"], &body["tools"][0]["strict"]),
        (&json!("read"), &json!(false))
    );
    let mut want = vec![
        json!({"role": "user", "content": "hi"}),
        json!({"role": "assistant", "content": "Earlier."}),
        json!({"type": "function_call", "call_id": "toolu_1", "name": "read", "arguments": "{\"path\":\"z\"}"}),
        json!({"type": "function_call_output", "call_id": "toolu_1", "output": "[failed]\nz"}),
    ];
    want.extend(responses_items());
    assert_eq!(body["input"], Value::Array(want));
}

#[tokio::test]
async fn responses_odd_endings() {
    let failed = |code: &str| {
        let error = json!({"code": code, "message": "sorry"});
        Stream(
            named(&[
                json!({"type": "response.failed", "response": {"status": "failed", "error": error}}),
            ]),
            50,
        )
    };
    let cut = named(&[
        said(0, "half"),
        finished("incomplete", json!({"reason": "max_output_tokens"})),
    ]);
    let filter = named(&[finished("incomplete", json!({"reason": "content_filter"}))]);
    let late = named(&[finished(
        "incomplete",
        json!({"reason": "reasoning_deadline_exceeded"}),
    )]);
    let whole = json!({"type": "response.completed", "response": {"status": "completed", "output": responses_items()}});
    let broken = named(&[said(0, "half")]);
    let error = json!({"type": "error", "code": "invalid_prompt", "message": "bad"});
    let answers = vec![
        failed("server_error"),
        failed("rate_limit_exceeded"),
        Stream(cut, 50),
        failed("invalid_prompt"),
        Stream(filter, 50),
        Stream(late, 50),
        Stream(named(&[whole]), 50),
        Stream(broken, 50),
        Stream(named(&[error]), 50),
    ];
    let server = server(Kind::Responses, "gpt-6.2-sol", answers).await;
    let reply = server.ask(hello()).await.0.unwrap();
    assert!(reply.truncated && reply.opaque.is_none() && reply.text == "half");
    assert_eq!(server.requests(), 3);
    assert!(server.error().await.contains("invalid_prompt"));
    assert!(server.error().await.contains("content filter"));
    assert!(server.error().await.contains("reasoning_deadline_exceeded"));
    // Everything at the end, nothing before.
    let reply = server.ask(hello()).await.0.unwrap();
    assert_eq!(
        (reply.text.as_str(), reply.calls.len()),
        ("Reading 日本", 2)
    );
    assert!(
        server
            .error()
            .await
            .contains("before the reply was complete")
    );
    assert!(server.error().await.contains("bad"));
    assert_eq!(server.requests(), 9);
}

#[tokio::test]
async fn responses_leave_out_reasoning_that_cannot_be_read() {
    let ok = || {
        Stream(
            named(&[said(0, "ok"), finished("completed", Value::Null)]),
            50,
        )
    };
    let error = json!({"error": {"message": "The encrypted content could not be verified.", "code": "invalid_encrypted_content"}});
    let answers = vec![
        Stream(responses_stream(), 50),
        Status(400, "", error.to_string()),
        ok(),
        ok(),
    ];
    let server = server(Kind::Responses, "gpt-6.2-sol", answers).await;
    let mut chat = vec![];
    for user in ["a", "b", "c"] {
        server.turn(&mut chat, user).await;
    }
    let has = |i| server.body(i).to_string().contains("encrypted_content\":");
    assert_eq!([1, 2, 3].map(has), [true, false, false]);
    assert_eq!(server.requests(), 4);
}

#[tokio::test]
async fn switches_model_and_effort() {
    let good = || Stream(data(&[delta(json!({"content": "ok"})), end("stop")]), 50);
    let server = server(Kind::OpenAi, "m", vec![good(), good()]).await;
    let other = server.llm.provider(Some("n"), Some("high")).unwrap();
    assert_eq!(
        (server.model.name(), other.name()),
        ("m".into(), "n".into())
    );
    for model in [&server.model, &other] {
        let (tx, _rx) = mpsc::channel(8);
        model
            .reply(hello(), tx, CancellationToken::new())
            .await
            .unwrap();
    }
    let sent = |i| {
        let body = server.body(i);
        (body["model"].clone(), body["reasoning_effort"].clone())
    };
    assert_eq!(sent(0), (json!("m"), Value::Null));
    assert_eq!(sent(1), (json!("n"), json!("high")));

    let openai = Config {
        kind: Kind::OpenAi,
        base_url: "https://api.openai.com/v1".into(),
        model: "gpt-6.2-sol".into(),
        api_key: None,
        max_output: 0,
        headers: vec![],
    };
    let llm = rw_llm::Server::new(openai).unwrap();
    assert!(llm.provider(None, Some("max")).is_ok());
    assert!(llm.provider(Some("gpt-unheard-of"), Some("odd")).is_ok());
    let error = llm.provider(None, Some("none")).err().unwrap().to_string();
    assert!(error.contains("low, medium"), "{error}");
}

#[tokio::test]
async fn lists_models() {
    let list = json!({"data": [{"id": "a", "context_length": 7}, {"id": "b"}]}).to_string();
    let answers = vec![
        Status(200, "", list.clone()),
        Status(401, "", format!("bad key {KEY}")),
        Status(200, "", "<html>".into()),
    ];
    let openai = server(Kind::OpenAi, "m", answers).await;
    let models = openai.llm.list_models().await.unwrap();
    assert_eq!(
        models
            .iter()
            .map(|m| (m.id.as_str(), m.context))
            .collect::<Vec<_>>(),
        [("a", Some(7)), ("b", None)]
    );
    let head = openai.head(0);
    assert!(head.starts_with("get /v1/models ") && head.contains(&KEY.to_lowercase()));
    let error = openai.llm.list_models().await.unwrap_err().to_string();
    assert!(error.contains("401") && !error.contains(KEY), "{error}");
    assert!(rw_llm::list_models(openai.llm.config()).await.is_err());

    let claude = server(Kind::Anthropic, "m", vec![Status(200, "", list)]).await;
    assert_eq!(claude.llm.list_models().await.unwrap().len(), 2);
    let head = claude.head(0);
    assert!(head.starts_with("get /v1/models?limit=1000 ") && head.contains("anthropic-version"));
}
