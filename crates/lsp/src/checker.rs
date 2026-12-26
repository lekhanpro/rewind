//! A command that looks at all files and prints problems. It stays in its sandbox between runs, so each run finds the
//! caches of the one before.

use crate::{client, table::Format};
use anyhow::{Context, Result};
use rw_core::{Diagnostic, Severity};
use rw_layers::Service;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{ChildStdin, ChildStdout},
    sync::watch,
    time::{Instant, timeout_at},
};

const DONE: &str = "@@done ";
/// Lines of one run that are kept.
const MAX_LINES: usize = 20_000;

pub struct Checker {
    format: Format,
    stdin: tokio::sync::Mutex<ChildStdin>,
    state: Arc<Mutex<State>>,
    /// Counts the runs that have ended.
    ended: watch::Receiver<u64>,
}

#[derive(Default)]
struct State {
    started: u64,
    ended: u64,
    /// The run that has seen the files as they are.
    wanted: u64,
    files: Vec<PathBuf>,
    found: Vec<Diagnostic>,
    /// Why the last run could not say anything.
    trouble: String,
}

/// Runs `command` once for every line on its input.
pub fn looped(command: &str, format: Format) -> String {
    if format == Format::Files {
        return command.into();
    }
    format!("while IFS= read -r _; do {command} 2>&1 </dev/null; echo; echo \"{DONE}$?\"; done")
}

impl Checker {
    pub fn start(
        service: &mut Service,
        format: Format,
        project: &Path,
        root: &Path,
    ) -> Result<Checker> {
        let stdin = service.stdin.take().context("the checker has no input")?;
        let stdout = service.stdout.take().context("the checker has no output")?;
        if let Some(mut stderr) = service.stderr.take() {
            tokio::spawn(async move { client::pump(&mut stderr, &mut |_| {}).await });
        }
        let state = Arc::new(Mutex::new(State {
            wanted: 1,
            ..State::default()
        }));
        let (tell, ended) = watch::channel(0);
        let parser = Parser {
            format,
            project: project.into(),
            root: root.into(),
        };
        tokio::spawn(read(stdout, parser, state.clone(), tell));
        Ok(Checker {
            format,
            stdin: tokio::sync::Mutex::new(stdin),
            state,
            ended,
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Files have changed, so what is known is out of date.
    pub fn moved(&self) {
        let mut state = self.state();
        state.wanted = state.started + 1;
    }

    /// Only for the format `Files`: look at this one as well.
    pub fn show(&self, path: &Path) {
        let mut state = self.state();
        if self.format == Format::Files && !state.files.iter().any(|f| f == path) {
            state.files.push(path.into());
            state.wanted = state.started + 1;
        }
    }

    pub fn open_files(&self) -> Vec<PathBuf> {
        self.state().files.clone()
    }

    pub fn is_busy(&self) -> bool {
        let state = self.state();
        state.ended < state.started
    }

    pub fn trouble(&self) -> String {
        self.state().trouble.clone()
    }

    pub async fn settle(&self, until: Instant) -> bool {
        let mut ended = self.ended.clone();
        loop {
            let run = {
                let mut state = self.state();
                if state.ended >= state.wanted {
                    return true;
                }
                // One that began before the last change must end first; it fills the caches for the next.
                let run = state.ended == state.started;
                state.started += u64::from(run);
                run.then(|| json!(state.files).to_string() + "\n")
            };
            if let Some(line) = run {
                let mut stdin = self.stdin.lock().await;
                if stdin.write_all(line.as_bytes()).await.is_err() {
                    return false;
                }
            }
            ended.borrow_and_update();
            if !self.is_busy() {
                continue;
            }
            if !matches!(timeout_at(until, ended.changed()).await, Ok(Ok(()))) {
                return false;
            }
        }
    }

    pub fn problems(&self) -> Vec<Diagnostic> {
        self.state().found.clone()
    }
}

async fn read(
    from: ChildStdout,
    parser: Parser,
    state: Arc<Mutex<State>>,
    tell: watch::Sender<u64>,
) {
    let mut from = BufReader::new(from);
    let (mut found, mut trouble, mut lines) = (vec![], String::new(), 0);
    let mut line = vec![];
    while let Ok(1..) = from.read_until(b'\n', &mut line).await {
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end();
        if let Some(code) = text.strip_prefix(DONE) {
            let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
            state.trouble = String::new();
            if code != "0" && found.is_empty() {
                state.trouble = match trouble.is_empty() {
                    true => format!("it ended with exit code {code}"),
                    false => std::mem::take(&mut trouble),
                };
            }
            state.found = std::mem::take(&mut found);
            state.ended += 1;
            (trouble, lines) = (String::new(), 0);
            let _ = tell.send(state.ended);
        } else if lines < MAX_LINES && !text.is_empty() {
            lines += 1;
            match parser.line(text) {
                Some(problem) => found.push(problem),
                None if !text.starts_with(['{', '#']) && trouble.is_empty() => {
                    trouble = text.chars().take(200).collect();
                }
                None => {}
            }
        }
        line.clear();
    }
}

struct Parser {
    format: Format,
    project: PathBuf,
    /// Where the command runs; paths that it prints begin there.
    root: PathBuf,
}

impl Parser {
    /// Relative to the project, or None if it lies elsewhere.
    fn path(&self, name: &str) -> Option<PathBuf> {
        let full = self.project.join(&self.root).join(name);
        let mut out = PathBuf::new();
        for part in full.strip_prefix(&self.project).ok()?.components() {
            match part {
                std::path::Component::ParentDir => {
                    if !out.pop() {
                        return None;
                    }
                }
                part => out.push(part),
            }
        }
        Some(out)
    }

    fn line(&self, text: &str) -> Option<Diagnostic> {
        match self.format {
            Format::Cargo => self.cargo(&serde_json::from_str(text).ok()?),
            Format::Tsc => self.tsc(text),
            Format::Plain => self.plain(text.strip_prefix("vet: ").unwrap_or(text), "go"),
            Format::Files => self.plain(text, "python"),
        }
    }

    fn cargo(&self, line: &Value) -> Option<Diagnostic> {
        if line["reason"] != "compiler-message" {
            return None;
        }
        let message = &line["message"];
        let severity = match message["level"].as_str()? {
            "error" | "error: internal compiler error" => Severity::Error,
            "warning" => Severity::Warning,
            _ => return None,
        };
        let spans = message["spans"].as_array()?;
        // Those without a place only count the others.
        let mut span = spans.iter().find(|s| s["is_primary"] == true)?;
        // In a macro of another crate the place that uses it is meant.
        while self.path(span["file_name"].as_str()?).is_none()
            || span["file_name"].as_str()?.starts_with('<')
        {
            span = &span["expansion"]["span"];
        }
        let mut text = message["message"].as_str()?.to_string();
        if let Some(label) = span["label"].as_str().filter(|l| !l.is_empty()) {
            text += &format!("\n{label}");
        }
        for child in message["children"].as_array().into_iter().flatten() {
            let level = child["level"].as_str().unwrap_or("");
            let note = child["message"].as_str().unwrap_or("");
            if level == "help" && !note.starts_with("for further information") {
                text += &format!("\nhelp: {note}");
            }
        }
        if let Some(code) = message["code"]["code"].as_str() {
            text += &format!(" [{code}]");
        }
        let lint = message["code"]["code"]
            .as_str()
            .is_some_and(|c| c.starts_with("clippy::"));
        Some(Diagnostic {
            path: self.path(span["file_name"].as_str()?)?,
            line: span["line_start"].as_u64()? as u32,
            column: span["column_start"].as_u64()? as u32,
            severity,
            message: text,
            source: if lint { "clippy" } else { "rustc" }.into(),
        })
    }

    fn tsc(&self, text: &str) -> Option<Diagnostic> {
        let (place, rest) = text.split_once("): ")?;
        let (file, place) = place.rsplit_once('(')?;
        let (line, column) = place.split_once(',')?;
        let (kind, message) = rest.split_once(' ')?;
        let (code, message) = message.split_once(": ")?;
        Some(Diagnostic {
            path: self.path(file)?,
            line: line.parse().ok()?,
            column: column.parse().ok()?,
            severity: match kind {
                "error" => Severity::Error,
                _ => Severity::Warning,
            },
            message: format!("{message} [{}]", code.trim_start_matches("TS")),
            source: "ts".into(),
        })
    }

    fn plain(&self, text: &str, source: &str) -> Option<Diagnostic> {
        let mut parts = text.splitn(4, ':');
        let file = parts.next()?;
        let line = parts.next()?.parse().ok()?;
        let column = parts.next()?.parse().ok()?;
        let message = parts.next()?.trim();
        Some(Diagnostic {
            path: self.path(file)?,
            line,
            column,
            severity: Severity::Error,
            message: message.strip_prefix("error: ").unwrap_or(message).into(),
            source: source.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(format: Format, root: &str, text: &str) -> Option<String> {
        let parser = Parser {
            format,
            project: "/p".into(),
            root: root.into(),
        };
        let d = parser.line(text)?;
        let place = format!("{}:{}:{}", d.path.display(), d.line, d.column);
        Some(format!(
            "{place} {:?} {} {}",
            d.severity, d.source, d.message
        ))
    }

    #[test]
    fn plain_and_tsc() {
        let plain = |t| parse(Format::Plain, "sub", t);
        assert_eq!(
            plain("vet: ./a.go:3:5: undefined: x").unwrap(),
            "sub/a.go:3:5 Error go undefined: x"
        );
        assert_eq!(plain("../b/a.go:3:5: m").unwrap(), "b/a.go:3:5 Error go m");
        assert_eq!(plain("/p/a.go:3:5: m").unwrap(), "a.go:3:5 Error go m");
        for none in [
            "# pkg",
            "/usr/a.go:1:1: m",
            "../../a.go:1:1: m",
            "a.go:x:1: m",
            "exit",
        ] {
            assert_eq!(plain(none), None, "{none}");
        }
        assert_eq!(
            parse(
                Format::Tsc,
                "",
                "src/a (1).ts(3,14): error TS2322: Type 'a (b): c' is wrong."
            )
            .unwrap(),
            "src/a (1).ts:3:14 Error ts Type 'a (b): c' is wrong. [2322]"
        );
        assert_eq!(parse(Format::Tsc, "", "  more about it"), None);
    }

    #[test]
    fn cargo() {
        let span = |file: &str, more: Value| {
            let mut s = json!({"file_name": file, "line_start": 2, "column_start": 9, "is_primary": true,
                "label": "expected `u8`"});
            s["expansion"] = json!({"span": more});
            s
        };
        let line = |level: &str, spans: Value| {
            let message = json!({"level": level, "message": "mismatched types", "spans": spans,
                "code": {"code": "E0308"}, "children": [{"level": "help", "message": "try this"}]});
            json!({"reason": "compiler-message", "message": message}).to_string()
        };
        let parse = |t: String| parse(Format::Cargo, "ws", &t);
        assert_eq!(
            parse(line("error", json!([span("src/a.rs", json!(null))]))).unwrap(),
            "ws/src/a.rs:2:9 Error rustc mismatched types\nexpected `u8`\nhelp: try this [E0308]"
        );
        let outside = span("/usr/lib/m.rs", span("src/b.rs", json!(null)));
        assert!(
            parse(line("warning", json!([outside])))
                .unwrap()
                .starts_with("ws/src/b.rs")
        );
        assert_eq!(parse(line("error", json!([]))), None);
        assert_eq!(
            parse(line("error", json!([span("/usr/x.rs", json!(null))]))),
            None
        );
        assert_eq!(parse("{\"reason\":\"build-finished\"}".into()), None);
    }
}
