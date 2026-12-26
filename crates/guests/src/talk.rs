//! What the three ways to talk have in common. Each is a small machine: messages in, `Heard` out. It does no input or
//! output of its own once the conversation is open.

use crate::find::Found;
use crate::news::{Answer, Choice, Cost, Kind, Trouble};
use crate::past::Mark;
use crate::wire::{Line, Wire, plain};
use async_trait::async_trait;
use base64::prelude::{BASE64_STANDARD, Engine};
use rw_core::{CancellationToken, Media, Todo, TodoState, ToolCall, Usage};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;
use tokio::time::{Instant, timeout_at};

pub const NO_METHOD: i64 = -32601;

#[derive(Debug, PartialEq)]
pub enum Heard {
    Text(String),
    Thinking(String),
    /// What follows is a message of its own.
    Break,
    /// A new call, or better arguments for one that is known.
    Call {
        call: ToolCall,
        edits: Vec<String>,
    },
    Output {
        id: String,
        text: String,
    },
    Done {
        id: String,
        ok: bool,
        output: String,
    },
    Todos(Vec<Todo>),
    Ask(Wanted),
    /// The question with this key needs no answer any more.
    Unask(String),
    Context {
        used: u64,
        limit: u64,
    },
    Usage(Usage),
    Cost(Cost),
    Wait {
        seconds: u64,
        reason: String,
    },
    Note(String),
    Unheard(String),
    /// To the program.
    Send(Value),
    /// To the second connection, see `Talk::desk`.
    Tell(Value),
    Over(Over),
}

#[derive(Debug, PartialEq)]
pub enum Over {
    Done,
    Cancelled,
    Unfinished(String),
    Failed(Trouble),
}

/// A question as the program asks it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wanted {
    pub key: String,
    /// The program's name for the call it is about.
    pub call: Option<String>,
    pub kind: Option<Kind>,
    pub question: String,
    pub detail: String,
    /// All files it is about, as the program names them. Empty when it does not say.
    pub paths: Vec<String>,
    pub always: Option<String>,
    pub choices: Vec<Choice>,
    pub several: bool,
    pub typed: bool,
}

/// How a conversation begins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Start {
    New,
    Resume {
        session: String,
    },
    /// A copy, so that the first one stays as it is.
    Fork {
        session: String,
        /// The last turn to take over. None for all.
        until: Option<String>,
    },
}

/// What does not change while a program runs.
#[derive(Clone, Debug)]
pub struct Setup {
    pub found: Found,
    pub project: PathBuf,
    pub start: Start,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Everything is allowed anyway.
    pub free: bool,
}

impl Setup {
    pub fn name(&self) -> &str {
        &self.found.program.name
    }

    pub fn not_signed_in(&self) -> Trouble {
        let p = &self.found.program;
        let mut text = match p.sign_in.is_empty() {
            true => format!(
                "{} is not signed in. Start it once in a terminal and sign in there.",
                p.name
            ),
            false => format!(
                "{} is not signed in. Sign in there with `{}`, then try again.",
                p.name,
                self.found.sign_in_line()
            ),
        };
        if !p.sign_in_note.is_empty() {
            text = format!("{text} {}", p.sign_in_note);
        }
        Trouble::SignIn(text)
    }
}

#[async_trait]
pub trait Talk: Send + Sync {
    /// Arguments besides those the program always gets.
    fn args(&self) -> Vec<String> {
        vec![]
    }
    /// Open the conversation. False when the program knows nothing of the earlier one, though it was asked to.
    async fn begin(&mut self, line: &mut Calls<'_>) -> Result<bool, Trouble>;
    /// Whether it has shown that it works. Before that, silence means that it does not.
    fn is_up(&self) -> bool {
        true
    }
    fn prompt(&mut self, text: &str, files: &[Attached]) -> Vec<Heard>;
    fn hear(&mut self, message: Value) -> Vec<Heard>;
    /// From the second connection.
    fn desk(&mut self, _message: Value) -> Vec<Heard> {
        vec![]
    }
    /// Whether something of the second connection waits for its counterpart on the first.
    fn holds_back(&self) -> bool {
        false
    }
    /// It has waited long enough.
    fn let_go(&mut self) -> Vec<Heard> {
        vec![]
    }
    fn answer(&mut self, key: &str, answer: Answer) -> Vec<Heard>;
    /// Nobody will answer, because the turn is cancelled.
    fn drop_question(&mut self, key: &str) -> Vec<Heard> {
        self.answer(key, Answer::No)
    }
    /// Tell it something while it works.
    fn steer(&mut self, text: &str) -> Vec<Heard> {
        vec![Heard::Unheard(text.into())]
    }
    fn cancel(&mut self) -> Vec<Heard>;
    /// Where the conversation is now.
    fn mark(&self, whole: bool) -> Option<Mark>;
}

/// A file of the prompt, read.
pub struct Attached {
    pub name: String,
    pub mime: String,
    /// In base64.
    pub data: String,
}

impl Attached {
    pub fn read(media: &Media) -> std::io::Result<Attached> {
        Ok(Attached {
            name: media.name.clone(),
            mime: media.mime.clone(),
            data: BASE64_STANDARD.encode(std::fs::read(&media.path)?),
        })
    }

    pub fn is_picture(&self) -> bool {
        self.mime.starts_with("image/")
    }
}

/// An error that the program answers with.
#[derive(Clone, Debug, PartialEq)]
pub struct Fault {
    pub code: i64,
    pub message: String,
    pub data: Value,
}

impl Fault {
    pub fn of(error: &Value) -> Fault {
        let message = error["message"].as_str().unwrap_or("it gave no reason");
        Fault {
            code: error["code"].as_i64().unwrap_or(0),
            message: plain(message),
            data: error["data"].clone(),
        }
    }

    /// The message with what `data` adds, in one line.
    pub fn text(&self) -> String {
        let mut more = ["message", "details", "error"].iter();
        let more = more
            .find_map(|k| self.data[*k].as_str())
            .or(self.data.as_str());
        let more = more
            .map(plain)
            .filter(|m| !self.message.contains(m.as_str()));
        match more {
            Some(more) => format!("{}: {more}", self.message.trim_end_matches(['.', ':'])),
            None => self.message.clone(),
        }
    }
}

pub fn request(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

pub fn notice(method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "method": method, "params": params})
}

pub fn result(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

/// The answer to a request that we cannot serve.
pub fn refuse(id: &Value, method: &str) -> Value {
    let message = format!(
        "Rewind does not offer {}",
        method.chars().take(80).collect::<String>()
    );
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": NO_METHOD, "message": message}})
}

/// Questions and answers while a conversation opens.
pub struct Calls<'a> {
    pub wire: &'a mut Wire,
    pub name: &'a str,
    pub until: Instant,
    pub cancel: &'a CancellationToken,
    /// Heard on the way, for later.
    pub aside: Vec<Value>,
    pub next: u64,
}

impl Calls<'_> {
    pub async fn tell(&mut self, message: &Value) -> Result<(), Trouble> {
        match self.wire.send(message).await {
            true => Ok(()),
            false => Err(self.gone()),
        }
    }

    pub async fn ask(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<Result<Value, Fault>, Trouble> {
        let id = self.next;
        self.next += 1;
        self.tell(&request(id, method, params)).await?;
        loop {
            let line = tokio::select! {
                biased;
                _ = self.cancel.cancelled() => return Err(Trouble::Cancelled),
                line = timeout_at(self.until, self.wire.next()) => line,
            };
            let mut message = match line {
                Err(_) => return Err(silent(self.name, self.wire, method)),
                Ok(Line::End) => return Err(self.gone()),
                Ok(Line::Garbage | Line::TooLong(_)) => continue,
                Ok(Line::Message(m)) => m,
            };
            if let Some(asked) = message["method"].as_str().map(String::from) {
                // Nothing can be asked before there is a conversation.
                match message.get("id") {
                    Some(id) => {
                        let answer = refuse(id, &asked);
                        self.tell(&answer).await?;
                    }
                    None if self.aside.len() < 1000 => self.aside.push(message),
                    None => {}
                }
                continue;
            }
            if message["id"].as_u64() != Some(id) {
                continue;
            }
            return Ok(match message.get("error").filter(|e| !e.is_null()) {
                Some(error) => Err(Fault::of(error)),
                None => Ok(message["result"].take()),
            });
        }
    }

    fn gone(&self) -> Trouble {
        gone(self.name, "", self.wire)
    }
}

/// `why` is what the sandbox says about the end.
pub fn gone(name: &str, why: &str, wire: &Wire) -> Trouble {
    let mut text = format!("{name} has ended without being asked to");
    if !why.is_empty() {
        text.push_str(&format!(": {why}"));
    }
    text.push('.');
    Trouble::Gone(with_log(text, wire))
}

pub fn silent(name: &str, wire: &Wire, what: &str) -> Trouble {
    let text = format!(
        "{name} started but does not answer (to {what}). Start it once in a terminal to see whether it works."
    );
    Trouble::Silent(with_log(text, wire))
}

fn with_log(text: String, wire: &Wire) -> String {
    match wire.log.tail() {
        log if log.is_empty() => text,
        log => format!("{text} The last it wrote:\n{log}"),
    }
}

/// A list of tasks in any of the spellings: `text` names the field, and the states are the same everywhere but for one.
pub fn todos(list: &Value, text: &str) -> Vec<Todo> {
    let list = list.as_array().map_or(&[][..], Vec::as_slice);
    let items = list.iter().filter_map(|item| {
        Some(Todo {
            text: item[text].as_str()?.to_string(),
            state: todo_state(item["status"].as_str().unwrap_or("")),
        })
    });
    items.collect()
}

pub fn todo_state(status: &str) -> TodoState {
    match status {
        "in_progress" | "inProgress" => TodoState::Active,
        "completed" => TodoState::Done,
        _ => TodoState::Open,
    }
}

/// The text of a list of content blocks, or of plain text.
pub fn blocks(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(all) => {
            let texts = all.iter().map(|b| match b["type"].as_str() {
                Some("text") => b["text"].as_str().unwrap_or("").to_string(),
                Some("content") => blocks(&json!([b["content"]])),
                Some("diff") => format!("Changed {}", b["path"].as_str().unwrap_or("a file")),
                Some("resource") => b["resource"]["text"].as_str().unwrap_or("[a file]").into(),
                Some("resource_link") => b["uri"].as_str().unwrap_or("[a link]").into(),
                Some(other) => format!("[{}]", other.replace('_', " ")),
                None => String::new(),
            });
            let texts: Vec<String> = texts.filter(|t| !t.is_empty()).collect();
            texts.join("\n")
        }
        _ => String::new(),
    }
}

/// 128 random bits as a UUID. The standard library seeds its hashers from the system.
pub fn unique() -> String {
    use std::hash::{BuildHasher, Hasher, RandomState};
    let half = || RandomState::new().build_hasher().finish();
    let (a, b) = (half(), half());
    let (a, b) = (a & !0xF000 | 0x4000, b & !(3 << 62) | 2 << 62);
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        a >> 32,
        a >> 16 & 0xFFFF,
        a & 0xFFFF,
        b >> 48,
        b & 0xFFFF_FFFF_FFFF
    )
}

pub fn seconds(ms: u64) -> u64 {
    Duration::from_millis(ms).as_secs_f64().ceil() as u64
}

#[cfg(test)]
pub fn test_setup(id: &str) -> Setup {
    let program = crate::program::known().into_iter().find(|p| p.id == id);
    Setup {
        found: Found {
            program: program.unwrap(),
            path: "/usr/bin/true".into(),
            own: vec![],
            aside: vec![],
            seen: vec![],
            code: vec![],
            copies: vec![],
            blocked: None,
            absent: vec![],
            env: vec![],
        },
        project: "/work/app".into(),
        start: Start::New,
        model: None,
        effort: None,
        free: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_names_are_uuids_and_differ() {
        let (a, b) = (unique(), unique());
        assert_ne!(a, b);
        assert_eq!((a.len(), a.as_bytes()[14]), (36, b'4'));
        assert!("89ab".contains(a.as_bytes()[19] as char), "{a}");
    }

    #[test]
    fn faults_say_all_they_know_once() {
        let of = |v: Value| Fault::of(&v).text();
        assert_eq!(of(json!({"code": 1, "message": "No."})), "No.");
        let more = json!({"message": "Internal error", "data": {"details": "disk \u{1b}[31mfull"}});
        assert_eq!(of(more), "Internal error: disk full");
        assert_eq!(of(json!({"message": "a b", "data": "b"})), "a b");
        assert_eq!(of(json!(null)), "it gave no reason");
    }

    #[test]
    fn content_becomes_text() {
        let all = json!([
            {"type": "content", "content": {"type": "text", "text": "a"}},
            {"type": "diff", "path": "/x", "newText": ""},
            {"type": "text", "text": "b"},
            {"type": "image"},
            {},
        ]);
        assert_eq!(blocks(&all), "a\nChanged /x\nb\n[image]");
        assert_eq!(blocks(&json!("plain")), "plain");
    }
}
