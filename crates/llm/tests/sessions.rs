//! Whole sessions against `rw_llm::fake`: every wire format, with everything that goes wrong on the way.

use rw_core::{CancellationToken, Delta, Media, Message, Provider, Reply, Request, ToolSpec};
use rw_llm::{
    Config, Interrupted, Kind, Server, Timing,
    fake::{Calls, Fake, Fault, Options, Planned, replay},
    model_info,
    scripted::{Scripted, Turn},
};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

const KINDS: [Kind; 3] = [Kind::OpenAi, Kind::Responses, Kind::Anthropic];
const TEXT: &str =
    "Two files are here. The second one, notes.md, has all the answers that you asked for.";

fn story() -> Vec<Turn> {
    vec![
        Turn::say("I'll look around.")
            .think("What is here?")
            .call("ls", json!({"path": "."}))
            .call("read", json!({"path": "a \"b\"\n</tool_call>.md"})),
        Turn::default().call("ls", json!({"path": "docs"})),
        Turn::say(TEXT).think("Now I know."),
    ]
}

fn timing() -> Timing {
    Timing {
        idle: Duration::from_millis(500),
        load: Duration::from_millis(500),
        backoff: Duration::from_millis(5),
        retries: 2,
        longest_wait: Duration::from_secs(3600),
    }
}

fn client(server: &Fake, kind: Kind) -> Server {
    connect(&server.url(), kind, "claude-opus-5-6")
}

fn connect(base_url: &str, kind: Kind, model: &str) -> Server {
    let config = Config {
        kind,
        base_url: base_url.into(),
        model: model.into(),
        api_key: Some("key-123".into()),
        max_output: 0,
        headers: vec![],
    };
    Server::with_timing(config, timing()).unwrap()
}

async fn fake(turns: Vec<Turn>, faults: &[&str]) -> Fake {
    let options = Options {
        faults: faults.iter().map(|f| f.parse().unwrap()).collect(),
        key: Some("key-123".into()),
        ..Options::default()
    };
    Fake::start(Arc::new(replay(turns)), options).await.unwrap()
}

fn request(messages: Vec<Message>) -> Request {
    let tool = |name: &str| ToolSpec {
        name: name.into(),
        description: "x".into(),
        schema: json!({"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}),
    };
    Request {
        system: "Be brief.".into(),
        messages,
        tools: vec![tool("ls"), tool("read")],
        lane: 0,
    }
}

fn user(text: &str) -> Message {
    Message::User { text: text.into() }
}

#[derive(Default)]
struct Heard {
    text: String,
    thinking: String,
    waits: Vec<(u64, String)>,
}

async fn ask(model: &dyn Provider, messages: &[Message]) -> (anyhow::Result<Reply>, Heard) {
    let (tx, mut rx) = mpsc::channel(4);
    let listen = async {
        let mut heard = Heard::default();
        while let Some(delta) = rx.recv().await {
            match delta {
                Delta::Text(t) => heard.text += &t,
                Delta::Thinking(t) => heard.thinking += &t,
                Delta::Wait { seconds, reason } => heard.waits.push((seconds, reason)),
                Delta::Handed { .. } => {}
            }
        }
        heard
    };
    let request = request(messages.to_vec());
    tokio::join!(model.reply(request, tx, CancellationToken::new()), listen)
}

/// Plays the agent: asks, answers every call, and goes on until there are none.
async fn session(model: &dyn Provider) -> (Vec<Reply>, Vec<Heard>) {
    let mut talk = vec![user("What is here?")];
    let (mut replies, mut all) = (vec![], vec![]);
    loop {
        let (reply, heard) = ask(model, &talk).await;
        let reply = reply.unwrap();
        assert_eq!(reply.text, heard.text);
        talk.push(Message::Assistant {
            text: reply.text.clone(),
            calls: reply.calls.clone(),
            opaque: reply.opaque.clone(),
        });
        for (i, call) in reply.calls.iter().enumerate() {
            talk.push(Message::Tool {
                call_id: call.id.clone(),
                output: format!("output of {}", call.name),
                ok: i == 0,
            });
        }
        let done = reply.calls.is_empty();
        replies.push(reply);
        all.push(heard);
        if done {
            return (replies, all);
        }
    }
}

fn check(replies: &[Reply], what: &str) {
    assert_eq!(replies.len(), 3, "{what}");
    for (reply, turn) in replies.iter().zip(story()) {
        assert_eq!(reply.text.trim_end(), turn.text, "{what}");
        let calls: Vec<_> = reply
            .calls
            .iter()
            .map(|c| (c.name.clone(), c.args.clone()))
            .collect();
        assert_eq!(calls, turn.calls, "{what}");
    }
}

#[tokio::test]
async fn a_session_in_every_format() {
    for kind in KINDS {
        let server = fake(story(), &[]).await;
        let (replies, heard) = session(&*client(&server, kind).provider(None, None).unwrap()).await;
        check(&replies, &format!("{kind:?}"));
        assert_eq!(heard[0].thinking, "What is here?");
        assert!(replies[2].usage.input > 0 && replies[2].usage.cached > 0);
        assert_eq!(server.seen().len(), 3);
    }
}

#[tokio::test]
async fn calls_printed_as_text() {
    for calls in [
        Calls::Hermes,
        Calls::QwenCoder,
        Calls::Llama,
        Calls::DeepSeek,
    ] {
        let options = Options {
            calls,
            ..Options::default()
        };
        let server = Fake::start(Arc::new(replay(story())), options)
            .await
            .unwrap();
        let model = client(&server, Kind::OpenAi).provider(None, None).unwrap();
        check(&session(&*model).await.0, &format!("{calls:?}"));
        // They go back as real ones.
        assert!(server.seen()[1].body["messages"][2]["tool_calls"][1].is_object());
    }
}

#[tokio::test]
async fn trouble_before_the_first_word_is_only_a_delay() {
    for kind in KINDS {
        let server = fake(story(), &["1=429:0", "2=500", "4=503", "6=stall"]).await;
        let model = client(&server, kind).provider(None, None).unwrap();
        let (replies, heard) = session(&*model).await;
        check(&replies, &format!("{kind:?}"));
        assert_eq!(heard[0].waits.len(), 2);
        let (seconds, reason) = &heard[0].waits[0];
        assert!(
            *seconds == 1 && reason.contains("Rate limit reached"),
            "{reason}"
        );
        // The third reply stalled after its first thought, so nothing was lost by starting over.
        assert!(
            heard[2].waits[0].1.contains("no answer"),
            "{}",
            heard[2].waits[0].1
        );
        assert_eq!(server.seen().len(), 7);
    }
}

#[tokio::test]
async fn hurry_ends_a_long_wait() {
    let server = fake(story(), &["1=429:3000", "2=429:3000"]).await;
    let model = client(&server, Kind::OpenAi).provider(None, None).unwrap();
    let start = Instant::now();
    let (tx, mut rx) = mpsc::channel(4);
    let hurry = async {
        let mut waits = vec![];
        while let Some(delta) = rx.recv().await {
            if let Delta::Wait { seconds, .. } = delta {
                waits.push(seconds);
                // At once, so none may get lost.
                model.hurry();
            }
        }
        waits
    };
    let reply = model.reply(request(vec![user("hi")]), tx, CancellationToken::new());
    let (reply, waits) = tokio::join!(reply, hurry);
    assert_eq!(reply.unwrap().text, "I'll look around.");
    assert_eq!(waits, [3001, 3001]);
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn waits_have_a_limit() {
    let server = fake(story(), &["1=429:7300"]).await;
    let model = client(&server, Kind::OpenAi).provider(None, None).unwrap();
    let (reply, heard) = ask(&*model, &[user("hi")]).await;
    let error = reply.unwrap_err().to_string();
    assert!(error.contains("asks to wait 2 h 1 min"), "{error}");
    assert!(heard.waits.is_empty());
}

#[tokio::test]
async fn claude_goes_on_after_a_cut() {
    let ask_cut = async |model: &str, cut: &[&str], turns: Vec<Turn>| {
        let server = fake(turns, cut).await;
        let model = connect(&server.url(), Kind::Anthropic, model)
            .provider(None, None)
            .unwrap();
        let (reply, heard) = ask(&*model, &[user("hi")]).await;
        let reply = reply.unwrap();
        assert_eq!(heard.text, reply.text);
        assert_eq!(heard.waits.len(), cut.len());
        (reply, server.seen())
    };
    let turn = || vec![Turn::say(TEXT).call("ls", json!({"path": "x"}))];
    let (reply, seen) = ask_cut("claude-opus-5-6", &["1=cut:20", "2=cut:15"], turn()).await;
    assert_eq!((reply.text.as_str(), reply.calls.len()), (TEXT, 1));
    assert!(reply.opaque.is_none());
    let last = &seen[2].body["messages"];
    assert_eq!(last.as_array().unwrap().len(), 1);
    let text = last[0]["content"][1]["text"].as_str().unwrap();
    assert!(
        text.contains("<interrupted>\nTwo files are here. The second one,"),
        "{text}"
    );
    // Older models take their own words back.
    let (reply, seen) = ask_cut("claude-haiku-4-5", &["1=cut:20"], turn()).await;
    assert_eq!(reply.text, TEXT);
    let last = &seen[1].body["messages"][1];
    assert_eq!(last["role"], "assistant");
    let text = last["content"][0]["text"].as_str().unwrap();
    assert!(TEXT.starts_with(text) && !text.ends_with(' '));

    // A model that repeats itself or starts anew.
    for again in [
        "The second one, notes.md, has it.",
        "Two files are here. The second one, notes.md, has it.",
    ] {
        let model = Scripted::new(move |req| match req.messages.len() {
            1 if !format!("{:?}", req.messages).contains("interrupted") => {
                Turn::say("Two files are here. The second one, ")
            }
            _ => Turn::say(again),
        });
        let options = Options {
            faults: vec![Planned(1, Fault::Cut(1000))],
            ..Options::default()
        };
        let server = Fake::start(Arc::new(model), options).await.unwrap();
        let model = client(&server, Kind::Anthropic)
            .provider(None, None)
            .unwrap();
        let (reply, heard) = ask(&*model, &[user("hi")]).await;
        let reply = reply.unwrap();
        assert_eq!(reply.text, heard.text);
        assert_eq!(
            reply.text,
            "Two files are here. The second one, notes.md, has it."
        );
    }
}

#[tokio::test]
async fn others_say_what_had_arrived() {
    for kind in [Kind::OpenAi, Kind::Responses] {
        let server = fake(vec![Turn::say(TEXT)], &["1=cut:20"]).await;
        let model = client(&server, kind).provider(None, None).unwrap();
        let (reply, heard) = ask(&*model, &[user("hi")]).await;
        let error = reply.unwrap_err();
        let cut: &Interrupted = error.downcast_ref().unwrap();
        assert_eq!(cut.received, heard.text);
        assert!(cut.temporary);
        let error = error.to_string();
        assert!(
            error.contains("broke off") && error.contains("Two files are here."),
            "{error}"
        );
        assert_eq!(server.seen().len(), 1);
    }
}

fn picture(dir: &Path, name: &str) -> Media {
    // One red pixel.
    const PNG: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2,
        0, 0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 0, 0,
        3, 1, 1, 0, 201, 254, 146, 239, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    media(dir, name, PNG)
}

fn media(dir: &Path, name: &str, bytes: &[u8]) -> Media {
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    Media {
        name: name.into(),
        mime: "image/png".into(),
        path,
    }
}

#[tokio::test]
async fn pictures_and_documents_in_every_format() {
    let dir = tempfile::tempdir().unwrap();
    let files = |f: Vec<Media>| Message::Files { files: f };
    let pdf = media(dir.path(), "paper.pdf", b"%PDF-1.7");
    let call = |id: &str| rw_core::ToolCall {
        id: id.into(),
        name: "read".into(),
        args: json!({"path": "x"}),
    };
    let result = |id: &str| Message::Tool {
        call_id: id.into(),
        output: "done".into(),
        ok: true,
    };
    let talk = [
        user("What is this?"),
        files(vec![picture(dir.path(), "a.png"), pdf]),
        Message::Assistant {
            text: String::new(),
            calls: vec![call("c1"), call("c2")],
            opaque: None,
        },
        result("c1"),
        files(vec![picture(dir.path(), "b.png")]),
        result("c2"),
    ];
    let sent = async |kind| {
        let server = fake(vec![], &[]).await;
        let model = client(&server, kind).provider(None, None).unwrap();
        assert_eq!(ask(&*model, &talk).await.0.unwrap().text, "Done.");
        server.seen().remove(0).body
    };
    let short = |v: &Value| {
        let text = v.to_string();
        let cut = |t: String, start: &str| {
            let mut out = String::new();
            for (i, part) in t.split(start).enumerate() {
                let rest = if i == 0 {
                    part
                } else {
                    &part[part.find('"').unwrap()..]
                };
                out += &if i == 0 {
                    rest.to_string()
                } else {
                    format!("{start}..{rest}")
                };
            }
            out
        };
        let text = cut(cut(text, "iVBOR"), "JVBER");
        serde_json::from_str::<Value>(&text).unwrap()
    };

    let body = short(&sent(Kind::OpenAi).await);
    let url = |u: &str| json!({"type": "image_url", "image_url": {"url": u}});
    let png = "data:image/png;base64,iVBOR..";
    assert_eq!(
        body["messages"][1]["content"],
        json!([{"type": "text", "text": "a.png:"}, url(png),
            {"type": "file", "file": {"filename": "paper.pdf", "file_data": "data:application/pdf;base64,JVBER.."}},
            {"type": "text", "text": "What is this?"}])
    );
    // Results stay together, and what they show comes after them.
    assert_eq!(
        (&body["messages"][3]["role"], &body["messages"][4]["role"]),
        (&json!("tool"), &json!("tool"))
    );
    assert_eq!(
        body["messages"][5],
        json!({"role": "user", "content": [{"type": "text", "text": "b.png:"}, url(png), {"type": "text", "text": "From the tools:"}]})
    );

    let body = short(&sent(Kind::Responses).await);
    let image = json!({"type": "input_image", "image_url": png, "detail": "auto"});
    assert_eq!(
        body["input"][0]["content"],
        json!([{"type": "input_text", "text": "a.png:"}, image,
            {"type": "input_file", "filename": "paper.pdf", "file_data": "data:application/pdf;base64,JVBER.."},
            {"type": "input_text", "text": "What is this?"}])
    );
    assert_eq!(body["input"][3]["output"][1], image);
    assert_eq!(body["input"][4]["output"], "done");

    let body = short(&sent(Kind::Anthropic).await);
    let image = json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBOR.."}});
    let mut content = body["messages"][0]["content"].clone();
    content[3].as_object_mut().unwrap().remove("cache_control");
    assert_eq!(
        content,
        json!([{"type": "text", "text": "a.png:"}, image,
            {"type": "document", "title": "paper.pdf", "source": {"type": "base64", "media_type": "application/pdf", "data": "JVBER.."}},
            {"type": "text", "text": "What is this?"}])
    );
    let results = &body["messages"][2]["content"];
    assert_eq!(results[0]["content"][2], image);
    assert_eq!(results[1]["tool_use_id"], "c2");
}

/// Answers a number of requests with an error, then says "ok".
async fn refusing(errors: Vec<(u16, &'static str)>) -> (String, Arc<std::sync::Mutex<Vec<Value>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let seen = Arc::new(std::sync::Mutex::new(vec![]));
    let log = seen.clone();
    tokio::spawn(async move {
        let mut errors = errors.into_iter();
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut got = vec![];
            loop {
                socket.read_buf(&mut got).await.unwrap();
                let text = String::from_utf8_lossy(&got);
                if let Some((_, body)) = text.split_once("\r\n\r\n")
                    && let Ok(body) = serde_json::from_str(body)
                {
                    log.lock().unwrap().push(body);
                    break;
                }
            }
            let good = "data: {\"choices\": [{\"delta\": {\"content\": \"ok\"}, \"finish_reason\": \"stop\"}]}\n\n";
            let (status, kind, body) = match errors.next() {
                Some((200, page)) => (200, "text/html", page.to_string()),
                Some((status, m)) => (
                    status,
                    "application/json",
                    json!({"error": {"message": m}}).to_string(),
                ),
                None => (200, "text/event-stream", good.to_string()),
            };
            let head = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: {kind}\r\nconnection: close\r\ncontent-length: {}\r\n\r\n",
                body.len()
            );
            socket.write_all((head + &body).as_bytes()).await.unwrap();
        }
    });
    (url, seen)
}

#[tokio::test]
async fn a_model_that_cannot_see() {
    let dir = tempfile::tempdir().unwrap();
    let shot = Message::Files {
        files: vec![picture(dir.path(), "shot.png")],
    };
    let blind = (404, "No endpoints found that support image input");
    let (url, seen) = refusing(vec![blind, blind]).await;
    let server = connect(&url, Kind::OpenAi, "m");
    let model = server.provider(None, None).unwrap();
    // The user should know right away.
    let mut talk = vec![user("What is this?"), shot];
    let error = ask(&*model, &talk).await.0.unwrap_err().to_string();
    assert_eq!(error, "shot.png cannot be sent: m cannot look at pictures");
    assert_eq!(seen.lock().unwrap().len(), 1);
    // But the conversation can go on.
    talk.push(user("Never mind."));
    for _ in 0..2 {
        assert_eq!(ask(&*model, &talk).await.0.unwrap().text, "ok");
    }
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 4);
    assert_eq!(
        seen[3]["messages"][1]["content"],
        "[shot.png is not shown here: m cannot look at pictures]\nWhat is this?"
    );
}

#[tokio::test]
async fn a_picture_that_a_server_refuses_does_not_end_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let call = rw_core::ToolCall {
        id: "c".into(),
        name: "read".into(),
        args: json!({"path": "x"}),
    };
    let talk = [
        user("Look at x"),
        Message::Assistant {
            text: String::new(),
            calls: vec![call],
            opaque: None,
        },
        Message::Tool {
            call_id: "c".into(),
            output: String::new(),
            ok: true,
        },
        Message::Files {
            files: vec![picture(dir.path(), "x.png")],
        },
    ];
    let (url, seen) = refusing(vec![(400, "Could not process image")]).await;
    let model = connect(&url, Kind::OpenAi, "m")
        .provider(None, None)
        .unwrap();
    for _ in 0..2 {
        assert_eq!(ask(&*model, &talk).await.0.unwrap().text, "ok");
    }
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    let note = seen[2]["messages"][3]["content"].as_str().unwrap();
    assert!(
        note.contains("the server refused it (400: Could not process image)"),
        "{note}"
    );
}

#[tokio::test]
async fn learns_what_vllm_wants() {
    let (url, seen) = refusing(vec![(
        400,
        "\"auto\" tool choice requires --enable-auto-tool-choice and --tool-call-parser to be set",
    )])
    .await;
    let model = connect(&url, Kind::OpenAi, "m")
        .provider(None, None)
        .unwrap();
    assert_eq!(ask(&*model, &[user("hi")]).await.0.unwrap().text, "ok");
    let seen = seen.lock().unwrap();
    assert!(seen[0].get("tool_choice").is_none());
    assert!(seen[1]["tool_choice"] == "none" && seen[1]["tools"].is_array());
}

#[tokio::test]
async fn says_what_to_do() {
    for (status, said, advice) in [
        (
            400,
            "This model's maximum context length is 8192 tokens",
            "compact it",
        ),
        (
            400,
            "registry.ollama.ai/library/x does not support tools",
            "choose another one",
        ),
        (200, "<html>Welcome</html>", "not that of an API"),
        (
            429,
            "Quota exceeded, limit: 0, model: gemini-x",
            "not part of your plan",
        ),
    ] {
        let (url, seen) = refusing(vec![(status, said)]).await;
        let model = connect(&url, Kind::OpenAi, "m")
            .provider(None, None)
            .unwrap();
        let error = ask(&*model, &[user("hi")]).await.0.unwrap_err().to_string();
        assert!(error.contains(advice), "{error}");
        assert_eq!(seen.lock().unwrap().len(), 1);
    }
    // Nobody there: no use in trying for minutes.
    let model = connect("http://127.0.0.1:1/v1", Kind::OpenAi, "m")
        .provider(None, None)
        .unwrap();
    let (reply, heard) = ask(&*model, &[user("hi")]).await;
    let error = reply.unwrap_err().to_string();
    assert!(
        error.contains("is the server running? Tried http://127.0.0.1:1/v1")
            && heard.waits.is_empty(),
        "{error}"
    );
}

#[tokio::test]
async fn a_wrong_address_is_named() {
    let missing = "there is no /chat/completions here";
    let ask_at = async |path: &str, said: &'static str| {
        let (url, _) = refusing(vec![(404, said)]).await;
        let url = url.replace("/v1", path);
        let server = connect(&url, Kind::OpenAi, "m");
        let model = server.provider(None, None).unwrap();
        let error = ask(&*model, &[user("hi")]).await.0.unwrap_err().to_string();
        (url, error)
    };
    let (url, error) = ask_at("", missing).await;
    let want = format!(
        "Most servers want /v1 at the end: {}/v1)",
        url.trim_end_matches('/')
    );
    assert!(error.contains(&want), "{error}");
    let (url, error) = ask_at("/v1", missing).await;
    assert!(error.ends_with(&format!("(tried {url})")), "{error}");
    // Here the address is right.
    let (_, error) = ask_at("/v1", "no such model: m").await;
    assert!(
        error.contains("check the model name") && !error.contains("tried"),
        "{error}"
    );
}

#[tokio::test]
async fn silence_after_some_words_is_told_and_can_be_ended() {
    let options = Options {
        faults: vec![Planned(1, Fault::Stall)],
        ..Options::default()
    };
    let server = Fake::start(Arc::new(replay(vec![Turn::say(TEXT)])), options)
        .await
        .unwrap();
    let slow = Timing {
        idle: Duration::from_secs(4),
        ..timing()
    };
    let config = connect(&server.url(), Kind::OpenAi, "m").config().clone();
    let model = Server::with_timing(config, slow)
        .unwrap()
        .provider(None, None)
        .unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let request = Request {
        system: String::new(),
        messages: vec![user("hi")],
        tools: vec![],
        lane: 0,
    };
    let asked = model.clone();
    let reply = tokio::spawn(async move { asked.reply(request, tx, Default::default()).await });
    let start = Instant::now();
    while let Some(delta) = rx.recv().await {
        if let Delta::Wait { seconds, reason } = delta {
            assert!(
                seconds == 2 && reason.contains("no word from the server for 2 s"),
                "{seconds} {reason}"
            );
            model.hurry();
        }
    }
    let error = reply.await.unwrap().unwrap_err();
    let cut: &Interrupted = error.downcast_ref().unwrap();
    assert!(cut.temporary && !cut.received.is_empty());
    assert!(
        start.elapsed() < Duration::from_millis(3500),
        "it did not wait for the end"
    );
}

async fn ollama(context: u64) -> Fake {
    let options = Options {
        ollama_context: Some(context),
        ..Options::default()
    };
    let model = replay(story()).named("qwen");
    Fake::start(Arc::new(model), options).await.unwrap()
}

#[tokio::test]
async fn ollama_must_not_forget_the_start() {
    let server = ollama(4096).await;
    let llm = connect(&server.url(), Kind::OpenAi, "qwen");
    let model = llm.provider(None, None).unwrap();
    // It fits, and then it is known what this server is.
    let (reply, heard) = ask(&*model, &[user("hi")]).await;
    assert_eq!(
        (reply.unwrap().calls.len(), heard.thinking.as_str()),
        (2, "What is here?")
    );
    let info = model_info(llm.config());
    assert_eq!(
        (info.context, info.pictures, info.tools),
        (Some(4096), Some(true), Some(true))
    );
    // Later it does not.
    let long = user(&"many words ".repeat(5000));
    let error = ask(&*model, std::slice::from_ref(&long))
        .await
        .0
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("a context of 4,096") && error.contains("OLLAMA_CONTEXT_LENGTH"),
        "{error}"
    );
    assert_eq!(server.seen().len(), 1);
    let (_, warnings) = llm.inspect(None).await;
    assert!(warnings[0].contains("only 4,096 tokens"), "{warnings:?}");

    let server = ollama(64_000).await;
    let llm = connect(&server.url(), Kind::OpenAi, "qwen");
    let model = llm.provider(None, None).unwrap();
    ask(&*model, &[long]).await.0.unwrap();
    assert_eq!(llm.inspect(None).await.1, Vec::<String>::new());
}

#[tokio::test]
async fn lists_are_remembered() {
    let server = fake(vec![], &[]).await;
    let llm = connect(&server.url(), Kind::OpenAi, "scripted");
    assert_eq!(model_info(llm.config()).context, None);
    let (info, warnings) = llm.inspect(None).await;
    assert_eq!((info.context, warnings.len()), (Some(200_000), 0));
    assert_eq!(model_info(llm.config()), info);
    let (_, warnings) = llm.inspect(Some("typo")).await;
    assert_eq!(warnings, ["The server does not list a model called typo."]);
}

#[tokio::test]
async fn the_fake_server_is_strict() {
    let server = fake(vec![], &[]).await;
    let model = client(&server, Kind::OpenAi).provider(None, None).unwrap();
    let orphan = Message::Tool {
        call_id: "x".into(),
        output: String::new(),
        ok: true,
    };
    let error = ask(&*model, &[user("hi"), orphan])
        .await
        .0
        .unwrap_err()
        .to_string();
    assert!(error.contains("no such call"), "{error}");
    let config = Config {
        api_key: Some("wrong-key".into()),
        ..client(&server, Kind::OpenAi).config().clone()
    };
    let model = rw_llm::connect(config).unwrap();
    let error = ask(&*model, &[user("hi")]).await.0.unwrap_err().to_string();
    assert!(error.contains("401"), "{error}");
}
