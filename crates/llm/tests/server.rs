//! Both wire formats against a local server that plays back prepared streams.

use rw_core::{CancellationToken, Delta, Message, Provider, Reply, Request, ToolSpec};
use rw_llm::{Config, Kind, Timing, connect_with};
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
                    && let Ok(body) = serde_json::from_str(body)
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
        backoff: Duration::from_millis(5),
        retries: 2,
        longest_wait: Duration::from_secs(5),
    };
    Server {
        model: connect_with(config, timing).unwrap(),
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
                }
            }
            (text, thinking)
        };
        let (reply, (text, thinking)) =
            tokio::join!(self.model.reply(req, tx, CancellationToken::new()), listen);
        (reply, text, thinking)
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
    assert!(server.error().await.contains("900 s"));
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
    let mut good = vec![start(), text.clone()];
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
            Stream(named(&[start(), text, overloaded()]), 50),
            Stream(named(&cut), 50),
            Stream(named(&refusal), 50),
        ],
    )
    .await;
    assert_eq!(server.ask(hello()).await.0.unwrap().text, "some");
    assert_eq!(server.requests(), 3);
    assert!(server.error().await.contains("Overloaded"));
    let reply = server.ask(hello()).await.0.unwrap();
    assert!(reply.truncated);
    assert_eq!(reply.calls[0].args, json!("{\"path\": \"a"));
    assert!(server.error().await.contains("declined this request (bio)"));
    assert_eq!(server.requests(), 6);
}

#[tokio::test]
async fn anthropic_recovers_from_a_changed_history() {
    let mut good = vec![start(), block(0, json!({"type": "text", "text": "ok"}))];
    good.extend(stop("end_turn"));
    let refused = "messages.1.content.0: Invalid `signature` in `thinking` block. The block is bound to a different conversation.";
    let body =
        json!({"type": "error", "error": {"type": "invalid_request_error", "message": refused}})
            .to_string();
    let server = server(
        Kind::Anthropic,
        "claude-opus-5-6",
        vec![Status(400, "", body), Stream(named(&good), 50)],
    )
    .await;
    let content = json!([{"type": "thinking", "thinking": "", "signature": "s"}, {"type": "text", "text": "yo"}]);
    let mut messages = hello().messages;
    messages.push(Message::Assistant {
        text: "yo".into(),
        calls: vec![],
        opaque: Some(json!({"kind": "anthropic", "content": content})),
    });
    messages.push(Message::User {
        text: "more".into(),
    });
    server.ask(request(messages)).await.0.unwrap();
    assert_eq!(server.body(0)["messages"][1]["content"], content);
    assert_eq!(
        server.body(1)["messages"][1]["content"],
        json!([{"type": "text", "text": "yo"}])
    );
}
