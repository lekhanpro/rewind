//! Lines of JSON to and from a program that may be slow, silent, broken or gone.

use crate::den::{Input, Output, Pipes};
use serde_json::Value;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;

/// A tool's result can hold a picture. Longer lines are dropped without being kept in memory.
const MAX_LINE: usize = 32 << 20;
/// How much of its other output is kept, to explain a failure.
const MAX_LOG: usize = 4000;
/// A program that has not read a line for so long is stuck.
const UNREAD: Duration = Duration::from_secs(30);

#[derive(Debug, PartialEq)]
pub enum Line {
    Message(Value),
    /// Something else came where a message should be. It is in the log, too.
    Garbage,
    /// A message of so many bytes, which is more than we take. Something is missing now.
    TooLong(usize),
    /// The program has closed its output, which is the end.
    End,
}

/// What the program printed besides messages, the last of it.
#[derive(Clone, Default)]
pub struct Log(Arc<Mutex<String>>);

impl Log {
    fn add(&self, text: &str) {
        let mut log = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        log.push_str(text);
        if log.len() > 2 * MAX_LOG {
            let mut cut = log.len() - MAX_LOG;
            while !log.is_char_boundary(cut) {
                cut += 1;
            }
            log.drain(..cut);
        }
    }

    /// The last lines, without colours and other control characters.
    pub fn tail(&self) -> String {
        let log = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let text = plain(&log);
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        lines[lines.len().saturating_sub(8)..].join("\n")
    }
}

/// Text for a terminal, with nothing in it that would steer the terminal.
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.next() {
                // Up to the letter that ends it.
                Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
                // Up to a bell or the escape of a string terminator.
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' {
                            break;
                        }
                        if c == '\u{1b}' {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else if c == '\n' || c == '\t' || !c.is_control() {
            out.push(c);
        }
    }
    out
}

pub struct Wire {
    out: mpsc::Sender<Vec<u8>>,
    lines: mpsc::Receiver<Line>,
    pub log: Log,
    tasks: [JoinHandle<()>; 3],
    ended: bool,
}

impl Drop for Wire {
    fn drop(&mut self) {
        self.tasks.iter().for_each(JoinHandle::abort);
    }
}

impl Wire {
    pub fn new(pipes: Pipes) -> Wire {
        let log = Log::default();
        let (out, out_rx) = mpsc::channel(32);
        // Room for a burst. When we are slow, the program waits.
        let (lines_tx, lines) = mpsc::channel(256);
        let tasks = [
            tokio::spawn(write(pipes.stdin, out_rx)),
            tokio::spawn(read(pipes.stdout, lines_tx, log.clone())),
            tokio::spawn(listen(pipes.stderr, log.clone())),
        ];
        Wire {
            out,
            lines,
            log,
            tasks,
            ended: false,
        }
    }

    /// False when the program does not read any more. Its end shows in `next`.
    pub async fn send(&self, message: &Value) -> bool {
        let mut line = message.to_string().into_bytes();
        line.push(b'\n');
        matches!(timeout(UNREAD, self.out.send(line)).await, Ok(Ok(())))
    }

    /// Safe to drop while it waits.
    pub async fn next(&mut self) -> Line {
        if self.ended {
            return Line::End;
        }
        let line = self.lines.recv().await.unwrap_or(Line::End);
        if line == Line::End {
            self.ended = true;
            // The last words on the other pipe explain the end.
            let _ = timeout(Duration::from_millis(300), &mut self.tasks[2]).await;
        }
        line
    }

    /// What has come already.
    pub fn waiting(&mut self) -> Option<Line> {
        let line = self.lines.try_recv().ok()?;
        self.ended |= line == Line::End;
        Some(line)
    }

    pub fn has_ended(&self) -> bool {
        self.ended
    }
}

async fn write(mut to: Input, mut lines: mpsc::Receiver<Vec<u8>>) {
    while let Some(line) = lines.recv().await {
        if to.write_all(&line).await.is_err() || to.flush().await.is_err() {
            return;
        }
    }
}

async fn read(from: Output, lines: mpsc::Sender<Line>, log: Log) {
    let mut from = BufReader::with_capacity(64 << 10, from);
    loop {
        let line = match next_line(&mut from).await {
            Ok(Ok(line)) => line,
            Ok(Err(size)) => {
                log.add("[a line too long to be a message was left out]\n");
                if lines.send(Line::TooLong(size)).await.is_err() {
                    return;
                }
                continue;
            }
            Err(_) => {
                let _ = lines.send(Line::End).await;
                return;
            }
        };
        let text = line.trim_ascii();
        if text.is_empty() {
            continue;
        }
        let line = match serde_json::from_slice::<Value>(text) {
            // Several in one line are allowed in older versions of JSON-RPC.
            Ok(Value::Array(all)) if !all.is_empty() && all.iter().all(Value::is_object) => {
                for message in all {
                    if lines.send(Line::Message(message)).await.is_err() {
                        return;
                    }
                }
                continue;
            }
            Ok(message) if message.is_object() => Line::Message(message),
            _ => {
                let start = &text[..text.len().min(500)];
                log.add(&format!("{}\n", String::from_utf8_lossy(start)));
                Line::Garbage
            }
        };
        if lines.send(line).await.is_err() {
            return;
        }
    }
}

/// Only the size of a line that is too long, and an error at the end.
async fn next_line(
    from: &mut (impl AsyncBufRead + Unpin),
) -> std::io::Result<Result<Vec<u8>, usize>> {
    let (mut line, mut size) = (vec![], 0);
    loop {
        let buffer = from.fill_buf().await?;
        if buffer.is_empty() {
            // The last line may have no end.
            if size == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            break;
        }
        let end = buffer.iter().position(|b| *b == b'\n');
        let n = end.map_or(buffer.len(), |i| i + 1);
        size += n;
        if size > MAX_LINE {
            line = vec![];
        } else {
            line.extend_from_slice(&buffer[..n]);
        }
        from.consume(n);
        if end.is_some() {
            break;
        }
    }
    Ok(if size > MAX_LINE { Err(size) } else { Ok(line) })
}

async fn listen(mut from: Output, log: Log) {
    let mut buffer = [0; 4096];
    while let Ok(n) = from.read(&mut buffer).await {
        if n == 0 {
            return;
        }
        log.add(&String::from_utf8_lossy(&buffer[..n]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn wire(text: &[u8], errors: &[u8]) -> Wire {
        Wire::new(Pipes {
            stdin: Box::new(tokio::io::sink()),
            stdout: Box::new(std::io::Cursor::new(text.to_vec())),
            stderr: Box::new(std::io::Cursor::new(errors.to_vec())),
        })
    }

    #[tokio::test]
    async fn messages_come_through_whatever_is_between_them() {
        let text =
            b"hello\n\n{\"a\":1}\r\n[{\"b\":2},{\"c\":3}]\n5\n\xff\xfe\n{\"half\":\n{\"d\":4}";
        let mut wire = wire(text, b"\x1b[31mred\x1b[0m\x07 words\n");
        let mut got = vec![];
        loop {
            match wire.next().await {
                Line::Message(m) => got.push(m),
                Line::Garbage => got.push(Value::Null),
                Line::TooLong(size) => panic!("{size}"),
                Line::End => break,
            }
        }
        let bad = Value::Null;
        assert_eq!(
            got,
            [
                bad.clone(),
                json!({"a": 1}),
                json!({"b": 2}),
                json!({"c": 3}),
                bad.clone(),
                bad.clone(),
                bad,
                json!({"d": 4})
            ]
        );
        assert_eq!(wire.next().await, Line::End);
        let log = wire.log.tail();
        assert!(log.contains("hello") && log.contains("red words"), "{log}");
        assert!(!log.contains('\u{1b}'));
    }

    #[tokio::test]
    async fn a_line_without_end_is_dropped() {
        let mut text = vec![b'x'; MAX_LINE + 5];
        text.extend(b"\n{}\n");
        let mut wire = wire(&text, b"");
        assert_eq!(wire.next().await, Line::TooLong(MAX_LINE + 6));
        assert_eq!(wire.next().await, Line::Message(json!({})));
    }

    #[test]
    fn the_log_stays_small() {
        let log = Log::default();
        for n in 0..5000 {
            log.add(&format!("lineé {n}\n"));
        }
        assert!(log.0.lock().unwrap().len() <= 2 * MAX_LOG);
        assert!(log.tail().ends_with("lineé 4999") && log.tail().lines().count() == 8);
    }

    #[test]
    fn control_characters_are_taken_out() {
        assert_eq!(plain("a\u{1b}]0;title\u{7}b\u{1b}[2Jc\rd\te"), "abcd\te");
    }
}
