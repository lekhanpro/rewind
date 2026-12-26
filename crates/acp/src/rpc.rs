//! JSON-RPC 2.0 over lines of text, in both directions.

use rw_core::CancellationToken;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fmt;
use std::io::{Error, ErrorKind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};

/// A prompt can hold several pictures. Longer lines are dropped without being kept in memory.
pub const MAX_LINE: usize = 64 << 20;

pub const PARSE: i32 = -32700;
pub const INVALID_REQUEST: i32 = -32600;
pub const NO_METHOD: i32 = -32601;
pub const PARAMS: i32 = -32602;
pub const INTERNAL: i32 = -32603;
pub const NOT_FOUND: i32 = -32002;
pub const CANCELLED: i32 = -32800;

#[derive(Clone, Debug, PartialEq)]
pub struct Fault {
    pub code: i32,
    pub message: String,
    pub data: Option<Value>,
}

pub type Outcome = Result<Value, Fault>;

impl Fault {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    pub fn params(message: impl Into<String>) -> Self {
        Self::new(PARAMS, message)
    }

    pub fn no_session(id: &str) -> Self {
        Self {
            data: Some(json!({ "sessionId": id })),
            ..Self::new(NOT_FOUND, format!("There is no open session {id:?}."))
        }
    }
}

impl From<anyhow::Error> for Fault {
    fn from(e: anyhow::Error) -> Self {
        Self::new(INTERNAL, format!("{e:#}"))
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.message)
    }
}

pub fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn params<T: DeserializeOwned>(params: Value) -> Result<T, Fault> {
    serde_json::from_value(params).map_err(|e| Fault::params(format!("Invalid params: {e}")))
}

/// The other side of the connection.
#[derive(Clone)]
pub struct Peer(Arc<Shared>);

struct Shared {
    out: mpsc::Sender<String>,
    asked: Mutex<HashMap<u64, oneshot::Sender<Outcome>>>,
    next: AtomicU64,
    /// Nobody is there any more.
    gone: CancellationToken,
}

/// Tells the client that nobody waits for an answer any more, unless it came.
struct Asking<'a> {
    peer: &'a Peer,
    id: u64,
}

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        if lock(&self.peer.0.asked).remove(&self.id).is_some() {
            let note = line(None, "$/cancel_request", json!({"requestId": self.id}));
            // When the client reads nothing, it does not need to know this either.
            let _ = self.peer.0.out.try_send(note);
        }
    }
}

fn line(id: Option<u64>, method: &str, params: Value) -> String {
    let mut message = json!({"jsonrpc": "2.0", "method": method, "params": params});
    if let Some(id) = id {
        message["id"] = id.into();
    }
    message.to_string()
}

impl Peer {
    pub fn new(out: mpsc::Sender<String>, gone: CancellationToken) -> Self {
        Self(Arc::new(Shared {
            out,
            asked: Mutex::default(),
            next: AtomicU64::new(1),
            gone,
        }))
    }

    async fn send(&self, line: String) {
        tokio::select! {
            biased;
            _ = self.0.gone.cancelled() => {}
            _ = self.0.out.send(line) => {}
        }
    }

    pub async fn notify(&self, method: &str, params: Value) {
        self.send(line(None, method, params)).await
    }

    pub async fn answer(&self, id: &Value, outcome: Outcome) {
        let message = match outcome {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(f) => {
                let mut error = json!({"code": f.code, "message": f.message});
                if let Some(data) = f.data {
                    error["data"] = data;
                }
                json!({"jsonrpc": "2.0", "id": id, "error": error})
            }
        };
        self.send(message.to_string()).await
    }

    /// Dropping this takes the request back.
    pub async fn ask(&self, method: &str, params: Value) -> Outcome {
        let id = self.0.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        lock(&self.0.asked).insert(id, tx);
        let _asking = Asking { peer: self, id };
        self.send(line(Some(id), method, params)).await;
        let gone = || Fault::new(CANCELLED, "The editor has closed the connection.");
        tokio::select! {
            biased;
            answer = rx => answer.unwrap_or_else(|_| Err(gone())),
            _ = self.0.gone.cancelled() => Err(gone()),
        }
    }

    /// An answer of the client.
    pub fn answered(&self, id: &Value, outcome: Outcome) {
        let waiting = id.as_u64().and_then(|id| lock(&self.0.asked).remove(&id));
        if let Some(waiting) = waiting {
            let _ = waiting.send(outcome);
        }
    }
}

/// Writes lines until every sender is gone.
pub async fn write(
    mut out: impl AsyncWrite + Unpin,
    mut lines: mpsc::Receiver<String>,
) -> std::io::Result<()> {
    while let Some(mut line) = lines.recv().await {
        line.push('\n');
        out.write_all(line.as_bytes()).await?;
        // What is waiting already goes out together.
        while let Ok(mut line) = lines.try_recv() {
            line.push('\n');
            out.write_all(line.as_bytes()).await?;
        }
        out.flush().await?;
    }
    out.shutdown().await
}

/// The next line, None at the end, or an error of kind `InvalidData` for one that is too long.
pub async fn read(input: &mut (impl AsyncBufRead + Unpin)) -> std::io::Result<Option<Vec<u8>>> {
    let mut line = vec![];
    let mut part = (&mut *input).take(MAX_LINE as u64);
    if part.read_until(b'\n', &mut line).await? == 0 {
        return Ok(None);
    }
    if line.len() < MAX_LINE || line.ends_with(b"\n") {
        return Ok(Some(line));
    }
    drop(line);
    loop {
        let buffer = input.fill_buf().await?;
        if buffer.is_empty() {
            break;
        }
        let end = buffer.iter().position(|b| *b == b'\n');
        let n = end.map_or(buffer.len(), |i| i + 1);
        input.consume(n);
        if end.is_some() {
            break;
        }
    }
    Err(Error::new(ErrorKind::InvalidData, "too long"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer() -> (Peer, mpsc::Receiver<String>) {
        let (tx, rx) = mpsc::channel(8);
        (Peer::new(tx, CancellationToken::new()), rx)
    }

    async fn next(rx: &mut mpsc::Receiver<String>) -> Value {
        serde_json::from_str(&rx.recv().await.unwrap()).unwrap()
    }

    #[tokio::test]
    async fn requests_get_their_own_answers() {
        let (peer, mut rx) = peer();
        let (a, b) = (peer.clone(), peer.clone());
        let a = tokio::spawn(async move { a.ask("a", json!({})).await });
        let first = next(&mut rx).await;
        let b = tokio::spawn(async move { b.ask("b", json!({})).await });
        let second = next(&mut rx).await;
        peer.answered(&second["id"], Ok(json!(2)));
        peer.answered(&json!("nobody"), Ok(json!(3)));
        peer.answered(&first["id"], Err(Fault::params("no")));
        assert_eq!(b.await.unwrap(), Ok(json!(2)));
        assert_eq!(a.await.unwrap().unwrap_err().code, PARAMS);
        assert!(
            rx.try_recv().is_err(),
            "answered requests are not cancelled"
        );
    }

    #[tokio::test]
    async fn a_dropped_request_is_taken_back() {
        let (peer, mut rx) = peer();
        let mut ask = Box::pin(peer.ask("a", json!({})));
        assert!(futures::poll!(&mut ask).is_pending());
        drop(ask);
        let id = next(&mut rx).await["id"].clone();
        let cancel = next(&mut rx).await;
        assert_eq!(cancel["method"], "$/cancel_request");
        assert_eq!(cancel["params"]["requestId"], id);
        assert!(lock(&peer.0.asked).is_empty());
    }

    #[tokio::test]
    async fn nobody_waits_for_an_editor_that_is_gone() {
        let gone = CancellationToken::new();
        let (tx, _rx) = mpsc::channel(1);
        let peer = Peer::new(tx, gone.clone());
        let ask = tokio::spawn({
            let peer = peer.clone();
            async move { peer.ask("a", json!({})).await }
        });
        tokio::task::yield_now().await;
        gone.cancel();
        assert_eq!(ask.await.unwrap().unwrap_err().code, CANCELLED);
        // The channel is full by now, or has nobody at its end.
        peer.notify("x", json!({})).await;
        peer.notify("x", json!({})).await;
    }

    #[tokio::test]
    async fn lines_are_read_whole() {
        let mut input = &b"one\n\ntwo"[..];
        assert_eq!(read(&mut input).await.unwrap().unwrap(), b"one\n");
        assert_eq!(read(&mut input).await.unwrap().unwrap(), b"\n");
        assert_eq!(read(&mut input).await.unwrap().unwrap(), b"two");
        assert_eq!(read(&mut input).await.unwrap(), None);

        let mut long = vec![b'x'; MAX_LINE + 10];
        long.extend(b"\nnext\n");
        let mut input = &long[..];
        assert_eq!(
            read(&mut input).await.unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(read(&mut input).await.unwrap().unwrap(), b"next\n");
    }
}
