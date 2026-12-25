//! A server as a child process, one JSON message per line.

use crate::wire::*;
use rustix::process::{Pid, Signal, kill_process_group};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::process::Stdio as Io;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

/// How long the server gets to exit after its input is closed, and again after SIGTERM.
const EXIT_GRACE: Duration = Duration::from_millis(1500);
/// How long to go on reading once the process is gone. A stray child may hold the pipe open for ever.
const DRAIN: Duration = Duration::from_millis(300);
const STDERR_TAIL: usize = 4000;

pub struct Launch {
    pub command: String,
    pub args: Vec<String>,
    /// The complete environment. Nothing else is inherited.
    pub env: BTreeMap<String, String>,
    pub cwd: Option<PathBuf>,
}

#[derive(Clone)]
pub struct Stdio(Arc<Shared>);

struct Shared {
    out: mpsc::Sender<Vec<u8>>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Result<Value, Fail>>>>,
    inbound: Arc<Inbound>,
    /// The last of stderr, and of anything on stdout that is not a message.
    log: Mutex<String>,
    closing: CancellationToken,
    closed: CancellationToken,
    reason: Mutex<String>,
}

impl Stdio {
    pub fn start(l: Launch, inbound: Arc<Inbound>) -> Result<Self, Fail> {
        let mut program = PathBuf::from(&l.command);
        if let Some(cwd) = &l.cwd
            && program.is_relative()
            && l.command.contains('/')
        {
            program = cwd.join(program);
        }
        let mut cmd = Command::new(&program);
        cmd.args(&l.args)
            .env_clear()
            .envs(&l.env)
            .stdin(Io::piped())
            .stdout(Io::piped())
            .stderr(Io::piped())
            .process_group(0);
        if let Some(cwd) = &l.cwd {
            cmd.current_dir(cwd);
        }
        let mut child = cmd.spawn().map_err(|e| {
            Fail::Other(match e.kind() {
                std::io::ErrorKind::NotFound if l.cwd.as_ref().is_none_or(|d| d.is_dir()) => {
                    format!("cannot find the command `{}`", clean(&l.command))
                }
                _ => format!("cannot start `{}`: {e}", clean(&l.command)),
            })
        })?;
        let (stdin, stdout, stderr) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let (Some(stdin), Some(stdout), Some(stderr)) = (stdin, stdout, stderr) else {
            unreachable!("all three are piped")
        };
        let (out, rx) = mpsc::channel(64);
        let shared = Arc::new(Shared {
            out,
            pending: Mutex::default(),
            inbound,
            log: Mutex::default(),
            closing: CancellationToken::new(),
            closed: CancellationToken::new(),
            reason: Mutex::default(),
        });
        tokio::spawn(write(shared.clone(), stdin, rx));
        let reader = tokio::spawn(read(shared.clone(), BufReader::new(stdout)));
        let errors = tokio::spawn(read_log(shared.clone(), stderr));
        let group = Group(child.id().and_then(|id| Pid::from_raw(id as i32)));
        tokio::spawn(watch(shared.clone(), child, group, reader, errors));
        Ok(Self(shared))
    }

    pub async fn request(&self, id: u64, msg: &Value) -> Result<Value, Fail> {
        let s = &self.0;
        let (tx, rx) = oneshot::channel();
        lock(&s.pending).insert(id, tx);
        let mut waiting = Waiting {
            shared: s,
            id,
            sent: false,
        };
        let talk = async {
            if s.out.send(line(msg)).await.is_err() {
                s.closed.cancelled().await;
            }
            waiting.sent = true;
            rx.await
        };
        tokio::select! {
            biased;
            r = talk => r.unwrap_or_else(|_| Err(Fail::Other("the answer got lost".into()))),
            _ = s.closed.cancelled() => Err(Fail::Closed(self.why_closed())),
        }
    }

    pub async fn notify(&self, msg: &Value) {
        tokio::select! {
            _ = self.0.out.send(line(msg)) => {}
            _ = self.0.closed.cancelled() => {}
        }
    }

    pub fn closed(&self) -> &CancellationToken {
        &self.0.closed
    }

    pub fn why_closed(&self) -> String {
        lock(&self.0.reason).clone()
    }

    pub fn log(&self) -> String {
        self.0.log_tail()
    }

    /// Returns once the process and its children are gone.
    pub async fn close(&self) {
        self.0.closing.cancel();
        self.0.closed.cancelled().await;
    }
}

/// Dropped when the answer came, and also when the caller stopped waiting for one.
struct Waiting<'a> {
    shared: &'a Shared,
    id: u64,
    sent: bool,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        if lock(&self.shared.pending).remove(&self.id).is_some() && self.sent {
            let msg = json!({
                "jsonrpc": "2.0",
                "method": "notifications/cancelled",
                "params": {"requestId": self.id, "reason": "no longer needed"},
            });
            let _ = self.shared.out.try_send(line(&msg));
        }
    }
}

impl Shared {
    fn log_tail(&self) -> String {
        clean(lock(&self.log).trim())
    }

    fn note(&self, text: &str) {
        let mut log = lock(&self.log);
        log.push_str(text);
        if log.len() > STDERR_TAIL * 2 {
            *log = tail(&log, STDERR_TAIL).to_string();
        }
    }

    fn receive(&self, raw: &[u8]) {
        let Ok(v) = serde_json::from_slice::<Value>(raw) else {
            let text = String::from_utf8_lossy(&raw[..raw.len().min(500)]);
            if !text.trim().is_empty() {
                self.note(&format!("{}\n", text.trim_end()));
            }
            return;
        };
        for msg in messages(v) {
            if let Some(reply) = self.inbound.take(&msg) {
                // Never waited for: a server that asks but does not read must not stop us from reading.
                let _ = self.out.try_send(line(&reply));
            } else if let Some(id) = response_id(&msg)
                && let Some(tx) = lock(&self.pending).remove(&id)
            {
                let _ = tx.send(outcome(msg));
            }
        }
    }
}

fn line(msg: &Value) -> Vec<u8> {
    let mut v = msg.to_string().into_bytes();
    v.push(b'\n');
    v
}

async fn write(s: Arc<Shared>, mut stdin: ChildStdin, mut rx: mpsc::Receiver<Vec<u8>>) {
    let all = async {
        while let Some(msg) = rx.recv().await {
            if stdin.write_all(&msg).await.is_err() {
                break;
            }
        }
    };
    tokio::select! {
        _ = all => {}
        _ = s.closing.cancelled() => {}
        _ = s.closed.cancelled() => {}
    }
}

async fn read(s: Arc<Shared>, mut from: impl AsyncBufRead + Unpin) {
    let mut buf = vec![];
    loop {
        match bounded_line(&mut from, &mut buf).await {
            Ok(Line::Whole) => s.receive(&buf),
            // Its id is somewhere in what was thrown away, so everyone waiting has to be told.
            Ok(Line::TooLong) => {
                for (_, tx) in lock(&s.pending).drain() {
                    let _ = tx.send(Err(too_large()));
                }
            }
            Ok(Line::End) | Err(_) => break,
        }
    }
    s.closing.cancel();
}

pub fn too_large() -> Fail {
    Fail::Other(format!(
        "the server sent a message larger than {} MB, which was thrown away. Ask for less at once",
        MAX_MESSAGE >> 20
    ))
}

enum Line {
    Whole,
    TooLong,
    End,
}

async fn bounded_line(
    from: &mut (impl AsyncBufRead + Unpin),
    buf: &mut Vec<u8>,
) -> std::io::Result<Line> {
    buf.clear();
    buf.shrink_to(64 << 10);
    let mut too_long = false;
    loop {
        let chunk = from.fill_buf().await?;
        if chunk.is_empty() {
            return Ok(if buf.is_empty() {
                Line::End
            } else {
                Line::Whole
            });
        }
        let end = chunk.iter().position(|b| *b == b'\n');
        let part = &chunk[..end.unwrap_or(chunk.len())];
        too_long |= buf.len() + part.len() > MAX_MESSAGE;
        if too_long {
            buf.clear();
        } else {
            buf.extend_from_slice(part);
        }
        let used = part.len() + end.is_some() as usize;
        from.consume(used);
        if end.is_some() {
            return Ok(if too_long { Line::TooLong } else { Line::Whole });
        }
    }
}

async fn read_log(s: Arc<Shared>, mut from: impl AsyncRead + Unpin) {
    let mut buf = [0; 4096];
    while let Ok(n @ 1..) = from.read(&mut buf).await {
        s.note(&String::from_utf8_lossy(&buf[..n]));
    }
}

/// Kills the whole group when dropped, which also covers the runtime shutting down without a goodbye.
struct Group(Option<Pid>);

impl Group {
    fn signal(&self, signal: Signal) {
        if let Some(pid) = self.0 {
            let _ = kill_process_group(pid, signal);
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.signal(Signal::KILL);
    }
}

async fn watch(
    s: Arc<Shared>,
    mut child: Child,
    group: Group,
    mut reader: tokio::task::JoinHandle<()>,
    mut errors: tokio::task::JoinHandle<()>,
) {
    let mut status = tokio::select! {
        r = child.wait() => Some(r),
        _ = s.closing.cancelled() => None,
    };
    if status.is_none() {
        status = timeout(EXIT_GRACE, child.wait()).await.ok();
    }
    if status.is_none() {
        group.signal(Signal::TERM);
        status = timeout(EXIT_GRACE, child.wait()).await.ok();
    }
    // Always: the leader may have left children behind.
    drop(group);
    let status = match status {
        Some(s) => s,
        None => child.wait().await,
    };
    for task in [&mut reader, &mut errors] {
        if timeout(DRAIN, &mut *task).await.is_err() {
            task.abort();
        }
    }
    let mut why = match status {
        Ok(status) => format!("the server stopped ({status})"),
        Err(e) => format!("the server stopped ({e})"),
    };
    let log = s.log_tail();
    if !log.is_empty() {
        why.push_str(&format!(". It said:\n{}", tail(&log, 2000)));
    }
    *lock(&s.reason) = why;
    s.closing.cancel();
    s.closed.cancel();
}
