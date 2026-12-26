//! A model that follows a script and rejects conversations a real API would reject.

use crate::{Violations, check_conversation};
use anyhow::bail;
use async_trait::async_trait;
use rw_core::*;
use serde_json::Value;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tokio::sync::mpsc;

/// Shared by all models, since a second one may continue the session of the first.
static IDS: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Debug)]
pub enum Act {
    Text(String),
    Think(String),
    /// Tool name and arguments. Gets an id of its own.
    Call(&'static str, Value),
    CallId(String, &'static str, Value),
    Sleep(u64),
    Fail(&'static str),
    /// The server wants a pause, until hurried or cancelled.
    Wait,
    /// Until cancelled.
    Hang,
    /// Forever, even when cancelled.
    Stuck,
    Panic,
    Truncated,
    Opaque(Value),
    Usage(Usage),
}

impl Act {
    pub fn text(s: impl Into<String>) -> Self {
        Act::Text(s.into())
    }
}

/// One request the engine made.
#[derive(Clone, Debug)]
pub struct Seen {
    /// Counts all requests of the session from 0.
    pub n: usize,
    pub system: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub lane: u32,
}

impl Seen {
    /// Model replies since the last thing the user said.
    pub fn turn(&self) -> usize {
        self.messages
            .iter()
            .rev()
            .take_while(|m| !matches!(m, Message::User { .. }))
            .filter(|m| matches!(m, Message::Assistant { .. }))
            .count()
    }
    pub fn said(&self) -> &str {
        self.messages
            .iter()
            .rev()
            .find_map(|m| {
                if let Message::User { text } = m {
                    Some(text.as_str())
                } else {
                    None
                }
            })
            .unwrap_or("")
    }
    /// Results that came back last, in order.
    pub fn results(&self) -> Vec<(bool, String)> {
        let mut out: Vec<_> = self
            .messages
            .iter()
            .rev()
            .map_while(|m| {
                if let Message::Tool { ok, output, .. } = m {
                    Some((*ok, output.clone()))
                } else {
                    None
                }
            })
            .collect();
        out.reverse();
        out
    }
}

type Script = dyn Fn(&Seen) -> Vec<Act> + Send + Sync;

pub struct Model {
    script: Box<Script>,
    seen: Mutex<Vec<Seen>>,
    hurried: tokio::sync::Notify,
    pub violations: Violations,
}

impl Model {
    pub fn new(script: impl Fn(&Seen) -> Vec<Act> + Send + Sync + 'static) -> Self {
        Self {
            script: Box::new(script),
            seen: Mutex::default(),
            hurried: Default::default(),
            violations: Violations::default(),
        }
    }
    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

#[async_trait]
impl Provider for Model {
    fn name(&self) -> String {
        "fake-model".into()
    }
    fn hurry(&self) {
        self.hurried.notify_waiters();
    }
    async fn reply(
        &self,
        req: Request,
        out: mpsc::Sender<Delta>,
        cancel: CancellationToken,
    ) -> anyhow::Result<Reply> {
        if let Err(e) = check_conversation(&req.messages, true) {
            self.violations.add(format!(
                "a real API would refuse this request: {e}\n{:#?}",
                req.messages
            ));
        }
        let seen = {
            let mut all = self.seen.lock().unwrap();
            let n = all.len();
            all.push(Seen {
                n,
                system: req.system,
                messages: req.messages,
                tools: req.tools,
                lane: req.lane,
            });
            all[n].clone()
        };
        let mut r = Reply::default();
        for act in (self.script)(&seen) {
            if cancel.is_cancelled() && !matches!(act, Act::Stuck) {
                bail!("cancelled");
            }
            let delta = match act {
                Act::Text(t) => {
                    r.text.push_str(&t);
                    Delta::Text(t)
                }
                Act::Think(t) => Delta::Thinking(t),
                Act::Call(name, args) => {
                    let id = format!("call-{}", IDS.fetch_add(1, Ordering::Relaxed));
                    r.calls.push(ToolCall {
                        id,
                        name: name.into(),
                        args,
                    });
                    continue;
                }
                Act::CallId(id, name, args) => {
                    r.calls.push(ToolCall {
                        id,
                        name: name.into(),
                        args,
                    });
                    continue;
                }
                Act::Sleep(ms) => {
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_millis(ms)) => {}
                        _ = cancel.cancelled() => {}
                    }
                    continue;
                }
                Act::Wait => {
                    let hurried = self.hurried.notified();
                    let wait = Delta::Wait {
                        seconds: 60,
                        reason: "busy".into(),
                    };
                    let _ = out.send(wait).await;
                    tokio::select! {
                        _ = hurried => {}
                        _ = cancel.cancelled() => {}
                    }
                    continue;
                }
                Act::Fail(why) => bail!("{why}"),
                Act::Hang => {
                    cancel.cancelled().await;
                    continue;
                }
                Act::Stuck => std::future::pending().await,
                Act::Panic => panic!("the scripted model panics on purpose"),
                Act::Truncated => {
                    r.truncated = true;
                    continue;
                }
                Act::Opaque(v) => {
                    r.opaque = Some(v);
                    continue;
                }
                Act::Usage(u) => {
                    r.usage = u;
                    continue;
                }
            };
            tokio::select! {
                _ = out.send(delta) => {}
                _ = cancel.cancelled() => {}
            }
        }
        if cancel.is_cancelled() {
            bail!("cancelled");
        }
        Ok(r)
    }
}
