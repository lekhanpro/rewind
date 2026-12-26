//! Models that need no network: `Scripted` answers from a function, and `demo` is one that fixes a real bug in the
//! project `demo_project` writes, by calling real tools.

mod demo;

use anyhow::bail;
use async_trait::async_trait;
use rw_core::{CancellationToken, Delta, Message, Provider, Reply, Request, ToolCall, Usage};
use serde_json::Value;
use std::time::Duration;
use tokio::sync::mpsc;

pub use demo::{demo, demo_at, demo_project};

/// How fast a scripted model types.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Pace {
    /// No waiting at all, for tests.
    Instant,
    #[default]
    Natural,
    /// Natural, but this many times faster.
    Times(f32),
}

impl Pace {
    async fn wait(self, ms: u64) {
        let time = Duration::from_millis(ms);
        let time = match self {
            Pace::Instant => return,
            Pace::Natural => time,
            Pace::Times(x) => Duration::try_from_secs_f32(time.as_secs_f32() / x).unwrap_or(time),
        };
        tokio::time::sleep(time).await;
    }
}

/// One reply of a scripted model.
#[derive(Clone, Debug, Default)]
pub struct Turn {
    pub thinking: String,
    pub text: String,
    pub calls: Vec<(String, Value)>,
    /// Fail with this message once the text is out.
    pub error: Option<String>,
}

impl Turn {
    pub fn say(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }
    pub fn fail(message: impl Into<String>) -> Self {
        Self {
            error: Some(message.into()),
            ..Self::default()
        }
    }
    pub fn think(mut self, text: impl Into<String>) -> Self {
        self.thinking = text.into();
        self
    }
    pub fn call(mut self, tool: &str, args: Value) -> Self {
        self.calls.push((tool.into(), args));
        self
    }
}

type Script = Box<dyn Fn(&Request) -> Turn + Send + Sync>;

pub struct Scripted {
    name: String,
    pace: Pace,
    script: Script,
}

impl Scripted {
    /// Answers with whatever `script` makes of the request. Instant unless a pace is set.
    pub fn new(script: impl Fn(&Request) -> Turn + Send + Sync + 'static) -> Self {
        Self {
            name: "scripted".into(),
            pace: Pace::Instant,
            script: Box::new(script),
        }
    }

    /// Plays `turns` in order, starting over at every user message. After the last one it only says "Done.".
    pub fn turns(turns: Vec<Turn>) -> Self {
        Self::new(move |req| {
            let n = replies_since_user(&req.messages);
            turns.get(n).cloned().unwrap_or_else(|| Turn::say("Done."))
        })
    }

    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    pub fn pace(mut self, pace: Pace) -> Self {
        self.pace = pace;
        self
    }

    async fn play(&self, req: Request, out: mpsc::Sender<Delta>) -> anyhow::Result<Reply> {
        let turn = (self.script)(&req);
        self.pace.wait(300).await;
        for piece in pieces(&turn.thinking) {
            self.pace.wait(delay(piece) / 2).await;
            let _ = out.send(Delta::Thinking(piece.into())).await;
        }
        for piece in pieces(&turn.text) {
            self.pace.wait(delay(piece)).await;
            let _ = out.send(Delta::Text(piece.into())).await;
        }
        if let Some(message) = turn.error {
            bail!(message);
        }

        // Ids only have to be new on this path of the conversation.
        let made = req.messages.iter().map(|m| match m {
            Message::Assistant { calls, .. } => calls.len(),
            _ => 0,
        });
        let made: usize = made.sum();
        let mut written = turn.thinking.len() + turn.text.len();
        let mut calls = vec![];
        for (i, (name, args)) in turn.calls.into_iter().enumerate() {
            let size = args.to_string().len();
            self.pace.wait((150 + size as u64 * 2).min(1500)).await;
            written += size;
            calls.push(ToolCall {
                id: format!("call_{}_{}", req.lane, made + i),
                name,
                args,
            });
        }

        // Four characters per token is close enough to make the counters move like the real ones.
        let size =
            |messages: &[Message]| messages.iter().map(length).sum::<usize>() + req.system.len();
        let before = req
            .messages
            .iter()
            .rposition(|m| matches!(m, Message::Assistant { .. }));
        Ok(Reply {
            text: turn.text,
            calls,
            usage: Usage {
                input: (size(&req.messages) / 4) as u64,
                output: written.div_ceil(4) as u64,
                cached: before.map_or(0, |i| size(&req.messages[..i]) / 4) as u64,
            },
            ..Reply::default()
        })
    }
}

#[async_trait]
impl Provider for Scripted {
    fn name(&self) -> String {
        self.name.clone()
    }

    async fn reply(
        &self,
        req: Request,
        out: mpsc::Sender<Delta>,
        cancel: CancellationToken,
    ) -> anyhow::Result<Reply> {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => bail!("cancelled"),
            reply = self.play(req, out) => reply,
        }
    }
}

/// How many times the model has answered since the user last spoke.
pub fn replies_since_user(messages: &[Message]) -> usize {
    let since = messages
        .iter()
        .rev()
        .take_while(|m| !matches!(m, Message::User { .. }));
    since
        .filter(|m| matches!(m, Message::Assistant { .. }))
        .count()
}

fn length(m: &Message) -> usize {
    match m {
        Message::Files { .. } => 0,
        Message::User { text } => text.len(),
        Message::Assistant { text, calls, .. } => {
            text.len()
                + calls
                    .iter()
                    .map(|c| c.args.to_string().len())
                    .sum::<usize>()
        }
        Message::Tool { output, .. } => output.len(),
    }
}

pub(crate) fn pieces(text: &str) -> impl Iterator<Item = &str> {
    text.split_inclusive(char::is_whitespace)
}

/// Uneven like a real stream, but the same every time.
fn delay(piece: &str) -> u64 {
    let noise = piece
        .bytes()
        .fold(7u64, |h, b| h.wrapping_mul(31).wrapping_add(b.into()))
        % 30;
    let pause = match piece.trim_end().chars().last() {
        Some('.' | ':' | '?' | '!') => 140,
        Some(',' | ';') => 60,
        _ => 0,
    };
    20 + noise + pause
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Instant;

    fn request(messages: Vec<Message>) -> Request {
        Request {
            system: String::new(),
            messages,
            tools: vec![],
            lane: 0,
        }
    }

    async fn play(model: &Scripted, req: Request) -> (anyhow::Result<Reply>, String) {
        let (tx, mut rx) = mpsc::channel(4);
        let listen = async {
            let mut text = String::new();
            while let Some(d) = rx.recv().await {
                if let Delta::Text(t) = d {
                    text += &t;
                }
            }
            text
        };
        tokio::join!(model.reply(req, tx, CancellationToken::new()), listen)
    }

    #[tokio::test]
    async fn plays_turns_in_order() {
        let model = Scripted::turns(vec![
            Turn::say("one\n two ").call("ls", json!({"path": "."})),
            Turn::fail("boom"),
        ]);
        let user = Message::User { text: "hi".into() };
        let (reply, streamed) = play(&model, request(vec![user.clone()])).await;
        let reply = reply.unwrap();
        assert_eq!(reply.text, "one\n two ");
        assert_eq!(streamed, reply.text);
        let said = Message::Assistant {
            text: reply.text,
            calls: reply.calls,
            opaque: None,
        };
        let (reply, _) = play(&model, request(vec![user.clone(), said.clone()])).await;
        assert_eq!(reply.unwrap_err().to_string(), "boom");
        let (reply, _) = play(&model, request(vec![user.clone(), said, user])).await;
        assert_eq!(reply.unwrap().calls[0].id, "call_0_1");
    }

    #[tokio::test]
    async fn cancels_while_typing() {
        let model = Scripted::new(|_| Turn::say("word ".repeat(1000))).pace(Pace::Natural);
        let (tx, mut rx) = mpsc::channel(4);
        let cancel = CancellationToken::new();
        let stop = async {
            rx.recv().await.unwrap();
            cancel.cancel();
            Instant::now()
        };
        let (reply, at) = tokio::join!(model.reply(request(vec![]), tx, cancel.clone()), stop);
        assert!(reply.is_err() && at.elapsed() < Duration::from_millis(200));
    }
}
