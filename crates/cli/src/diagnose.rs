//! Language servers and compilers for the engine, and how they are doing for the user.

use crate::config::Diagnostics as Wish;
use async_trait::async_trait;
use rw_core::{CodeAsk, LayerId};
use rw_engine::{Code, Diagnose, Findings};
use rw_layers::Layers;
use rw_lsp::{Diagnostics, Options, State, Status};
use rw_tui::clean;
use std::{path::PathBuf, time::Duration};

#[derive(Clone)]
pub struct Tools(Diagnostics);

impl Tools {
    /// Starts nothing yet. Turned off, it starts nothing at all and can only draw a map of the code.
    pub fn new(files: Layers, wish: &Wish) -> Self {
        let options = Options {
            off: match wish.enabled {
                true => wish.skip.clone(),
                false => vec!["*".into()],
            },
            ..Options::default()
        };
        Self(Diagnostics::new(files, options))
    }
}

#[async_trait]
impl Diagnose for Tools {
    fn prepare(&self, layer: LayerId, paths: &[PathBuf]) {
        self.0.prepare(Some(layer), paths);
    }

    async fn after(&self, layer: LayerId, paths: &[PathBuf], budget: Duration) -> Findings {
        let report = self.0.after(layer, paths, budget).await;
        Findings {
            text: report.text(),
            items: report.items,
            complete: report.complete,
            checked: report.checked,
            note: report.note,
        }
    }

    fn status(&self) -> String {
        describe(&self.0.status())
    }

    async fn shutdown(&self) {
        self.0.shutdown().await;
    }
}

#[async_trait]
impl Code for Tools {
    async fn languages(&self, layer: LayerId) -> Option<Vec<String>> {
        self.0.spoken(layer).await
    }

    async fn ask(&self, layer: LayerId, ask: CodeAsk) -> anyhow::Result<String> {
        self.0.ask(layer, ask).await.map(|text| clean(&text))
    }
}

fn describe(all: &[Status]) -> String {
    if all.is_empty() {
        return "Nothing was needed so far. A tool starts when the model works on a file it knows."
            .into();
    }
    let lines = all.iter().map(|s| {
        let state = match s.state {
            State::Starting => "starting",
            State::Working => "working",
            State::Ready => "ready",
            State::Stopped => "stopped",
            State::Failed => "does not work here",
            State::Missing => "nothing installed",
        };
        let name = match s.name.as_str() {
            "" => String::new(),
            name => format!("{name}, "),
        };
        let note = match s.note.trim() {
            "" => String::new(),
            note => format!("\n    {}", note.replace('\n', "\n    ")),
        };
        format!("{}: {name}{state}{note}", s.language)
    });
    clean(&lines.collect::<Vec<_>>().join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words() {
        let status = |name: &str, state, note: &str| Status {
            language: "Rust".into(),
            name: name.into(),
            state,
            note: note.into(),
        };
        assert_eq!(
            describe(&[
                status("rust-analyzer", State::Failed, "it is not there"),
                status("cargo check", State::Ready, ""),
                status("", State::Missing, "install one of these"),
            ]),
            "Rust: rust-analyzer, does not work here\n    it is not there\nRust: cargo check, ready\nRust: nothing installed\n    \
             install one of these"
        );
        assert!(describe(&[]).starts_with("Nothing"));
    }
}
