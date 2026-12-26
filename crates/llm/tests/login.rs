//! A session on a ChatGPT plan: tokens that end on the way, what a request may hold, and errors in plain words.

use async_trait::async_trait;
use rw_core::{CancellationToken, Message, Reply, Request, ToolCall, ToolSpec};
use rw_llm::{Config, Kind, Login, NoToken, Server, Timing};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{Arc, Mutex},
    time::Duration,
};

type Seen = Arc<Mutex<Vec<(String, Value)>>>;

/// Answers each request with the next of these, and keeps its token and body.
fn serve(answers: Vec<(u16, String)>) -> (String, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let seen = Seen::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        for (status, text) in answers {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let (mut size, mut token) = (0, String::new());
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let line = line.trim();
                if line.is_empty() {
                    break;
                }
                let (name, value) = line.split_once(": ").unwrap_or((line, ""));
                match name {
                    "content-length" => size = value.parse().unwrap(),
                    "authorization" => token = value.trim_start_matches("Bearer ").into(),
                    _ => {}
                }
            }
            let mut body = vec![0; size];
            reader.read_exact(&mut body).unwrap();
            let body = serde_json::from_slice(&body).unwrap();
            log.lock().unwrap().push((token, body));
            let kind = match status {
                200 => "text/event-stream",
                _ => "application/json",
            };
            let head = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                text.len()
            );
            stream.write_all((head + &text).as_bytes()).unwrap();
        }
    });
    (url, seen)
}

fn good(items: Value) -> (u16, String) {
    let mut text = String::new();
    for (i, item) in items.as_array().unwrap().iter().enumerate() {
        let done = json!({"type": "response.output_item.done", "output_index": i, "item": item});
        text += &format!("data: {done}\n\n");
    }
    let end = json!({"type": "response.completed", "response": {"status": "completed",
        "output": items, "usage": {"input_tokens": 3, "output_tokens": 2}}});
    (200, text + &format!("data: {end}\n\n"))
}

fn bad(status: u16, code: &str) -> (u16, String) {
    let error = json!({"error": {"code": code, "message": "in the words of a server"}});
    (status, error.to_string())
}

/// Gives out these tokens, the next one after each refusal.
struct Account(Mutex<VecDeque<Result<String, NoToken>>>, Mutex<Vec<String>>);

impl Account {
    fn new(tokens: Vec<Result<&str, NoToken>>) -> Arc<Self> {
        let all = tokens.into_iter().map(|t| t.map(str::to_string));
        Arc::new(Self(Mutex::new(all.collect()), Mutex::default()))
    }
}

#[async_trait]
impl Login for Account {
    async fn token(&self, refused: Option<&str>) -> Result<String, NoToken> {
        let mut left = self.0.lock().unwrap();
        if let Some(refused) = refused {
            self.1.lock().unwrap().push(refused.into());
            left.pop_front();
        }
        match left.front().cloned() {
            Some(Err(e)) => {
                left.pop_front();
                Err(e)
            }
            Some(token) => token,
            None => panic!("asked too often"),
        }
    }
    fn explain(&self, error: &str) -> Option<String> {
        error
            .contains("subscription_sharing_usage")
            .then(|| "Your plan is used up for now.".into())
    }
}

async fn reply(server: &Server, messages: Vec<Message>) -> anyhow::Result<Reply> {
    let tool = ToolSpec {
        name: "read".into(),
        description: "Reads a file".into(),
        schema: json!({"type": "object"}),
    };
    let request = Request {
        system: "Be brief.".into(),
        messages,
        tools: vec![tool],
        lane: 0,
    };
    let (out, _deltas) = tokio::sync::mpsc::channel(64);
    let model = server.provider(None, None)?;
    model.reply(request, out, CancellationToken::new()).await
}

fn account(url: &str, login: Arc<Account>) -> Server {
    let config = Config {
        kind: Kind::Responses,
        base_url: url.into(),
        model: "gpt-6.2-sol".into(),
        api_key: None,
        // A plan refuses it.
        max_output: 5000,
        headers: vec![],
    };
    let timing = Timing {
        backoff: Duration::from_millis(1),
        retries: 2,
        ..Timing::default()
    };
    Server::with_login(config, timing, login).unwrap()
}

fn hello() -> Vec<Message> {
    vec![Message::User { text: "hi".into() }]
}

#[tokio::test]
async fn a_token_that_ends_in_the_middle_of_a_session_is_replaced() {
    let call = json!([{"type": "function_call", "call_id": "c1", "namespace": "rewind", "name": "read",
        "arguments": "{\"path\":\"a\"}"}]);
    let (url, seen) = serve(vec![
        good(call),
        bad(401, "subscription_sharing_invalid_user"),
        good(json!([{"type": "message", "content": [{"type": "output_text", "text": "Done."}]}])),
    ]);
    let login = Account::new(vec![Ok("token-one"), Ok("token-two")]);
    let server = account(&url, login.clone());

    let first = reply(&server, hello()).await.unwrap();
    assert_eq!(first.calls[0].name, "read");
    let mut talk = hello();
    talk.push(Message::Assistant {
        text: first.text,
        calls: first.calls,
        opaque: first.opaque,
    });
    talk.push(Message::Tool {
        call_id: "c1".into(),
        output: "x".into(),
        ok: true,
    });
    assert_eq!(reply(&server, talk).await.unwrap().text, "Done.");

    let seen = seen.lock().unwrap();
    let tokens: Vec<_> = seen.iter().map(|s| s.0.as_str()).collect();
    assert_eq!(tokens, ["token-one", "token-one", "token-two"]);
    assert_eq!(*login.1.lock().unwrap(), ["token-one"]);
    assert_eq!(seen[1].1, seen[2].1, "the same request again");
    let body = &seen[2].1;
    assert_eq!(
        (&body["store"], &body["stream"]),
        (&json!(false), &json!(true))
    );
    assert!(body.get("max_output_tokens").is_none());
    assert_eq!(body["tools"][0]["type"], "namespace");
    assert_eq!(body["tools"][0]["tools"][0]["name"], "read");
}

#[tokio::test]
async fn a_conversation_from_another_model_goes_on_with_the_plan() {
    let (url, seen) = serve(vec![good(json!([]))]);
    let server = account(&url, Account::new(vec![Ok("token-one")]));
    let mut talk = hello();
    talk.push(Message::Assistant {
        text: "Looking.".into(),
        calls: vec![ToolCall {
            id: "toolu_1".into(),
            name: "read".into(),
            args: json!({"path": "a"}),
        }],
        // The same company, but paid with a key: that is another account.
        opaque: Some(
            json!({"kind": "responses", "source": "127.0.0.1", "items": [
            {"type": "reasoning", "encrypted_content": "e"},
            {"type": "function_call", "call_id": "toolu_1", "name": "read", "arguments": "{}"}]}),
        ),
    });
    talk.push(Message::Tool {
        call_id: "toolu_1".into(),
        output: "x".into(),
        ok: true,
    });
    reply(&server, talk).await.unwrap();
    let body = seen.lock().unwrap()[0].1.to_string();
    assert!(!body.contains("encrypted_content\":"), "{body}");
    assert!(body.contains("\"namespace\":\"rewind\""), "{body}");
}

#[tokio::test]
async fn errors_say_what_to_do_and_hide_the_token() {
    // Used up: no waiting around for it.
    let (url, seen) = serve(vec![bad(429, "subscription_sharing_usage_limit_exceeded")]);
    let server = account(&url, Account::new(vec![Ok("token-one")]));
    let e = reply(&server, hello()).await.unwrap_err();
    assert_eq!(e.to_string(), "Your plan is used up for now.");
    assert_eq!(seen.lock().unwrap().len(), 1);

    // The same in the middle of the stream.
    let failed = json!({"type": "response.failed", "response": {"error":
        {"code": "subscription_sharing_usage_limit_exceeded", "message": "no"}}});
    let (url, _) = serve(vec![(200, format!("data: {failed}\n\n"))]);
    let server = account(&url, Account::new(vec![Ok("token-one")]));
    let e = reply(&server, hello()).await.unwrap_err();
    assert_eq!(e.to_string(), "Your plan is used up for now.");

    // It repeats what it got.
    let (url, _) = serve(vec![(
        403,
        json!({"detail": "no token-one here"}).to_string(),
    )]);
    let server = account(&url, Account::new(vec![Ok("token-one")]));
    let e = reply(&server, hello()).await.unwrap_err().to_string();
    assert!(e.contains("[hidden]") && !e.contains("token-one"), "{e}");
    assert!(!e.contains("API key"), "{e}");
}

#[tokio::test]
async fn without_a_token_nothing_is_sent() {
    let ended = NoToken {
        message: "sign in again".into(),
        retry: false,
    };
    let (url, seen) = serve(vec![]);
    let server = account(&url, Account::new(vec![Err(ended)]));
    let e = reply(&server, hello()).await.unwrap_err();
    assert_eq!(e.to_string(), "sign in again");
    assert!(seen.lock().unwrap().is_empty());

    // No connection for a moment.
    let offline = NoToken {
        message: "cannot reach OpenAI".into(),
        retry: true,
    };
    let (url, _) = serve(vec![good(json!([]))]);
    let server = account(&url, Account::new(vec![Err(offline), Ok("token-one")]));
    reply(&server, hello()).await.unwrap();
}
