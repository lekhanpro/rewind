//! Plays a made-up session through the real interface and writes every frame as a line of JSON, for
//! `scripts/frames.py` to turn into pictures.
//!
//!     cargo run -p rw-tui --example record -- [out.jsonl] [--size 140x42] [--light] [--colors 256|none] [--big]
//!
//! `--big` plays a resumed session of 500 steps instead.
//!
//! A line is {"t": ms, "width": w, "height": h, "cursor": [x, y] or null, "cells": [[symbol, fg, bg, flags], ...]}.
//! Colours are 0xRRGGBB, flags are bold 1, dim 2, italic 4, underline 8, reversed 16. A frame that is the same as
//! the one before has "same": true and no cells.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    Terminal,
    backend::TestBackend,
    style::{Color, Modifier},
};
use rw_core::*;
use rw_tui::{App, Colors, Mode, Theme, draw};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{BufWriter, Write},
    time::Duration,
};

const TICK: u64 = 33;

enum Do {
    Send(Event),
    Key(KeyCode, KeyModifiers),
}

/// The fake engine: a list of things to happen, each at its time.
struct Script {
    now: u64,
    queue: Vec<(u64, Do)>,
    steps: u32,
    call: u32,
    diffs: HashMap<StepId, String>,
    clock: u64,
}

impl Script {
    fn wait(&mut self, ms: u64) -> &mut Self {
        self.now += ms;
        self
    }
    fn send(&mut self, e: Event) -> &mut Self {
        self.queue.push((self.now, Do::Send(e)));
        self
    }
    fn key(&mut self, code: KeyCode) -> &mut Self {
        self.queue
            .push((self.now, Do::Key(code, KeyModifiers::NONE)));
        self
    }
    fn keys(&mut self, code: KeyCode, times: usize, every: u64) -> &mut Self {
        for _ in 0..times {
            self.key(code).wait(every);
        }
        self
    }
    fn write(&mut self, text: &str) -> &mut Self {
        for (i, c) in text.chars().enumerate() {
            self.key(KeyCode::Char(c)).wait(if c == ' ' {
                52
            } else {
                24 + (i as u64 * 7) % 22
            });
        }
        self.wait(260)
    }
    fn state(&mut self, run: RunId, state: RunState, note: &str) -> &mut Self {
        self.send(Event::RunChanged {
            run,
            state,
            note: note.into(),
        })
    }
    fn say(&mut self, run: RunId, text: &str) -> &mut Self {
        for part in text.split_inclusive(' ').collect::<Vec<_>>().chunks(2) {
            self.send(Event::Text {
                run,
                text: part.concat(),
            })
            .wait(38);
        }
        self
    }
    fn think(&mut self, run: RunId, text: &str, ms: u64) -> &mut Self {
        self.state(run, RunState::Thinking, "");
        let words: Vec<_> = text.split_inclusive(' ').collect();
        for w in &words {
            self.send(Event::Thinking {
                run,
                text: w.to_string(),
            })
            .wait(ms / words.len() as u64);
        }
        self
    }
    fn call(&mut self, name: &str, args: Value) -> ToolCall {
        self.call += 1;
        ToolCall {
            id: format!("c{}", self.call),
            name: name.into(),
            args,
        }
    }
    fn tool(&mut self, run: RunId, call: &ToolCall, ms: u64, lines: &[&str]) -> &mut Self {
        self.state(run, RunState::Working, "");
        if !lines.first().is_some_and(|l| l.contains("Updating")) {
            self.send(Event::ToolStarted {
                run,
                call: call.clone(),
            });
        }
        let each = ms / (lines.len() as u64 + 1);
        for l in lines {
            self.wait(each);
            self.send(Event::ToolOutput {
                run,
                call_id: call.id.clone(),
                text: format!("{l}\n"),
            });
        }
        self.wait(each);
        let ok = !lines
            .last()
            .is_some_and(|l| l.contains("error") || l.contains("FAILED"));
        self.send(Event::ToolEnded {
            run,
            call_id: call.id.clone(),
            ok,
            output: lines.join("\n"),
        })
    }
    fn user(&mut self, parent: StepId, run: RunId, text: &str) -> StepId {
        self.step(
            parent,
            run,
            StepKind::User,
            text,
            vec![Message::User { text: text.into() }],
            "",
            &[],
        )
    }
    #[allow(clippy::too_many_arguments)]
    fn model(
        &mut self,
        parent: StepId,
        run: RunId,
        title: &str,
        text: &str,
        calls: &[(ToolCall, &str)],
        diff: &str,
        shell: &[&str],
    ) -> StepId {
        let mut messages = vec![Message::Assistant {
            text: text.into(),
            calls: calls.iter().map(|c| c.0.clone()).collect(),
            opaque: None,
        }];
        for (c, out) in calls {
            let ok = !out.contains("error") && !out.contains("FAILED");
            messages.push(Message::Tool {
                call_id: c.id.clone(),
                output: out.to_string(),
                ok,
            });
        }
        self.step(parent, run, StepKind::Model, title, messages, diff, shell)
    }
    #[allow(clippy::too_many_arguments)]
    fn step(
        &mut self,
        parent: StepId,
        run: RunId,
        kind: StepKind,
        title: &str,
        messages: Vec<Message>,
        diff: &str,
        shell: &[&str],
    ) -> StepId {
        let id = self.steps;
        self.steps += 1;
        self.clock += 19_000;
        let model = kind == StepKind::Model;
        let step = Step {
            id,
            parent: Some(parent),
            run,
            kind,
            title: title.into(),
            messages,
            layer: model.then_some(id),
            changes: changes(diff, shell),
            usage: Usage {
                input: 9_200 * model as u64,
                output: 640 * model as u64,
                cached: 0,
            },
            at: self.clock,
            took_ms: 14_000,
        };
        self.diffs.insert(id, diff.into());
        self.send(Event::StepAdded { step });
        id
    }
}

/// Counts come from the diff itself, so what is shown always adds up.
fn changes(diff: &str, shell: &[&str]) -> Vec<Change> {
    let mut out: Vec<Change> = vec![];
    let mut kind = ChangeKind::Modified;
    for l in diff.lines() {
        if let Some(p) = l.strip_prefix("--- ") {
            kind = if p == "/dev/null" {
                ChangeKind::Added
            } else {
                ChangeKind::Modified
            };
        } else if let Some(p) = l.strip_prefix("+++ b/") {
            out.push(Change {
                path: p.into(),
                kind,
                added: 0,
                removed: 0,
                by_shell: shell.contains(&p),
            });
        } else if let Some(c) = out.last_mut() {
            c.added += l.starts_with('+') as u32;
            c.removed += l.starts_with('-') as u32;
        }
    }
    out
}

/// A diff with correct hunk headers from `file` lines and bodies.
fn patch(files: &[(&str, bool, u32, &str)]) -> String {
    let mut out = String::new();
    for (path, new, at, body) in files {
        let body = body.trim_matches('\n');
        let count = |skip: char| body.lines().filter(|l| !l.starts_with(skip)).count();
        let old = if *new {
            "/dev/null".to_string()
        } else {
            format!("a/{path}")
        };
        let (a, b) = (count('+'), count('-'));
        let from = if *new { 0 } else { *at };
        out += &format!("--- {old}\n+++ b/{path}\n@@ -{from},{a} +{at},{b} @@\n{body}\n");
    }
    out
}

fn lock_lines(names: &[&str]) -> String {
    names.iter().enumerate().fold(String::new(), |s, (i, n)| {
        s + &format!(
            "+[[package]]\n+name = \"{n}\"\n+version = \"1.{i}.4\"\n+source = \"registry+https://github.com/rust-lang/crates.io-index\"\n+checksum = \"{:016x}\"\n+\n",
            (i as u64 + 3).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        )
    })
}

const ROWS: &str = r#"
 use crate::ledger::{Entry, Ledger};
-use std::io::Write;
+use crate::cli::Format;
+use anyhow::Result;
+use std::io::{BufWriter, Write};

-pub fn export(ledger: &Ledger, out: &mut impl Write) {
-    for e in ledger.entries() {
-        writeln!(out, "{},{},{}", e.date, e.account, e.cents).unwrap();
-    }
-}
+/// Write every entry to `out` in the given format.
+pub fn export(ledger: &Ledger, format: Format, out: impl Write) -> Result<()> {
+    let mut out = BufWriter::new(out);
+    match format {
+        Format::Csv => {
+            for e in ledger.entries() {
+                writeln!(out, "{},{},{}", e.date, e.account, e.cents)?;
+            }
+        }
+        Format::Json => {
+            let rows: Vec<Row> = ledger.entries().map(Row::from).collect();
+            serde_json::to_writer_pretty(&mut out, &rows)?;
+        }
+    }
+    out.flush()?;
+    Ok(())
+}
"#;

const CLI: &str = r#"
 #[derive(clap::Args)]
 pub struct Export {
     /// Where to write. Standard output if left out.
     pub output: Option<PathBuf>,
+    /// One JSON array instead of CSV.
+    #[arg(long)]
+    pub json: bool,
 }
+
+#[derive(Clone, Copy, PartialEq)]
+pub enum Format {
+    Csv,
+    Json,
+}
"#;

const STREAM: &str = r#"
         Format::Json => {
-            let rows: Vec<Row> = ledger.entries().map(Row::from).collect();
-            serde_json::to_writer_pretty(&mut out, &rows)?;
+            let mut seq = serde_json::Serializer::new(&mut out);
+            let mut rows = seq.serialize_seq(None)?;
+            for e in ledger.entries() {
+                rows.serialize_element(&Row::from(e))?;
+            }
+            rows.end()?;
         }
"#;

const TEST: &str = r#"
+use ledger::{cli::Format, export::export, Ledger};
+
+#[test]
+fn json_round_trips() {
+    let ledger = Ledger::sample(250);
+    let mut out = vec![];
+    export(&ledger, Format::Json, &mut out).unwrap();
+    let rows: Vec<serde_json::Value> = serde_json::from_slice(&out).unwrap();
+    assert_eq!(rows.len(), 250);
+    assert_eq!(rows[0]["account"], "assets:cash");
+}
+
+#[test]
+fn an_empty_ledger_is_an_empty_array() {
+    let mut out = vec![];
+    export(&Ledger::default(), Format::Json, &mut out).unwrap();
+    assert_eq!(out, b"[]");
+}
"#;

const BUILD: &[&str] = &[
    "   Compiling itoa v1.0.17",
    "   Compiling ryu v1.0.22",
    "   Compiling serde_json v1.0.151",
    "   Compiling ledger v0.4.0 (/project)",
    "    Finished `test` profile [unoptimized] target(s) in 3.41s",
    "     Running tests/export.rs",
    "test an_empty_ledger_is_an_empty_array ... ok",
    "test csv_is_unchanged ... ok",
    "test json_round_trips ... ok",
    "test result: ok. 3 passed; 0 failed; finished in 0.02s",
];

fn story() -> Script {
    let mut s = Script {
        now: 0,
        queue: vec![],
        steps: 1,
        call: 0,
        diffs: HashMap::new(),
        clock: 1_760_000_000_000,
    };
    let root = Step {
        id: 0,
        parent: None,
        run: 0,
        kind: StepKind::Root,
        title: String::new(),
        messages: vec![],
        layer: None,
        changes: vec![],
        usage: Usage::default(),
        at: s.clock,
        took_ms: 0,
    };
    let home = std::env::var("HOME").unwrap_or_default();
    s.send(Event::Ready {
        project: format!("{home}/code/ledger").into(),
        model: "claude-opus-5-6".into(),
        tree: Tree { steps: vec![root] },
    });

    // A first request, straight through.
    s.wait(1700);
    let ask = "add a --json flag to the export command and test it";
    s.write(ask).key(KeyCode::Enter).wait(90);
    let a = s.user(0, 1, ask);
    s.send(Event::RunStarted {
        run: 1,
        from: a,
        race: None,
        lane: 0,
    });
    s.think(1, "The export command writes CSV by hand. I should see how the ledger exposes its entries first.", 900);
    s.say(1, "I'll start with how export works today.");
    let (r1, r2) = (
        s.call("read", json!({"path": "src/export.rs"})),
        s.call("read", json!({"path": "src/cli.rs"})),
    );
    s.tool(1, &r1, 160, &[]).tool(1, &r2, 160, &[]);
    let file = "use std::io::Write;\n".repeat(48);
    let b = s.model(
        a,
        1,
        "read the export code",
        "I'll start with how export works today.",
        &[(r1, &file), (r2, &file[..620])],
        "",
        &[],
    );

    s.think(
        1,
        "Two callers. A Format enum keeps the signature honest.",
        600,
    );
    let text = "Export writes straight to the output, so the format can be chosen in **one place**. The plan:\n\n\
                1. a `Format` enum and the `--json` flag in `src/cli.rs`\n\
                2. `export` takes the format and returns errors instead of calling `unwrap`\n\
                3. a round trip test\n\n```rust\npub fn export(ledger: &Ledger, format: Format, out: impl Write) -> Result<()>\n```\n";
    s.say(1, text);
    let (e1, e2) = (
        s.call("edit", json!({"path": "src/export.rs"})),
        s.call("edit", json!({"path": "src/cli.rs"})),
    );
    s.tool(1, &e1, 220, &[]).tool(1, &e2, 220, &[]);
    let d = patch(&[
        ("src/export.rs", false, 1, ROWS),
        ("src/cli.rs", false, 31, CLI),
    ]);
    let c = s.model(
        b,
        1,
        "add Format and the flag",
        text,
        &[(e1, "ok"), (e2, "ok")],
        &d,
        &[],
    );

    s.think(1, "serde_json is not a dependency yet.", 400);
    let add = s.call(
        "shell",
        json!({"command": "cargo add serde_json && cargo build"}),
    );
    s.state(1, RunState::Waiting, "");
    s.send(Event::ToolStarted {
        run: 1,
        call: add.clone(),
    })
    .wait(120);
    s.send(Event::Ask {
        id: 1,
        run: 1,
        question: "Let this command use the network?".into(),
        detail: "cargo add serde_json && cargo build".into(),
    });
    s.wait(1500).key(KeyCode::Char('y')).wait(120);
    s.tool(
        1,
        &add,
        1100,
        &[
            "    Updating crates.io index",
            "      Adding serde_json v1.0.151 to dependencies",
            "   Compiling serde_json v1.0.151",
            "    Finished `dev` profile in 2.90s",
        ],
    );
    let toml = " serde = { version = \"1\", features = [\"derive\"] }\n+serde_json = \"1.0.151\"";
    let locked = lock_lines(&["itoa", "memchr", "ryu", "serde_json", "zmij"]);
    let d = patch(&[
        ("Cargo.toml", false, 14, toml),
        ("Cargo.lock", false, 212, &locked),
    ]);
    let e = s.model(c, 1, "cargo add serde_json", "", &[(add, "    Updating crates.io index\n      Adding serde_json v1.0.151 to dependencies\n   Compiling serde_json v1.0.151\n    Finished `dev` profile in 2.90s")], &d, &["Cargo.toml", "Cargo.lock"]);

    s.think(1, "Now the tests, then run everything.", 400);
    s.say(
        1,
        "Now the tests. The CSV output gets one too, so this change cannot alter it unnoticed.",
    );
    let w = s.call("write", json!({"path": "tests/export.rs"}));
    let t = s.call("shell", json!({"command": "cargo test"}));
    s.tool(1, &w, 200, &[]).tool(1, &t, 1900, BUILD);
    let snap = "+date,account,cents\n+2026-01-04,assets:cash,125000\n+2026-01-05,expenses:rent,-98000\n+2026-01-09,income:salary,412000";
    let d = patch(&[
        ("tests/export.rs", true, 1, TEST),
        ("tests/snapshots/export.csv", true, 1, snap),
    ]);
    let f = s.model(
        e,
        1,
        "test both formats",
        "Now the tests. The CSV output gets one too, so this change cannot alter it unnoticed.",
        &[(w, "ok"), (t, &BUILD.join("\n"))],
        &d,
        &["tests/snapshots/export.csv"],
    );
    let done = "`ledger export --json` works and all three tests pass.\n\nOne thing to know: it collects every row before writing, so a very large ledger is held in memory twice.";
    s.state(1, RunState::Thinking, "").wait(300).say(1, done);
    s.wait(150);
    s.model(f, 1, "summary", done, &[], "", &[]);
    s.state(1, RunState::Done { passed: None }, "");

    // Back to before the dependency, look around, and take another road.
    s.wait(1300).keys(KeyCode::Left, 3, 300);
    s.wait(1500);
    let ask = "stream the rows instead of collecting them";
    s.write(ask).key(KeyCode::Enter).wait(90);
    let g = s.user(c, 2, ask);
    s.send(Event::RunStarted {
        run: 2,
        from: g,
        race: None,
        lane: 0,
    });
    s.think(2, "serialize_seq lets me write one element at a time.", 700);
    let text = "`serialize_seq` writes one row at a time, so memory stays flat however long the ledger is.";
    s.say(2, text);
    let ed = s.call("edit", json!({"path": "src/export.rs"}));
    s.tool(2, &ed, 300, &[]);
    let d = patch(&[("src/export.rs", false, 21, STREAM)]);
    let h = s.model(
        g,
        2,
        "stream with serialize_seq",
        text,
        &[(ed, "ok")],
        &d,
        &[],
    );
    let sh = s.call(
        "shell",
        json!({"command": "cargo add serde_json && cargo test"}),
    );
    s.think(2, "Same dependency as before.", 300);
    s.tool(2, &sh, 1200, BUILD);
    let locked = lock_lines(&["itoa", "ryu", "serde_json"]);
    let d = patch(&[
        ("Cargo.toml", false, 14, toml),
        ("Cargo.lock", false, 212, &locked),
    ]);
    let i = s.model(
        h,
        2,
        "add serde_json and test",
        "",
        &[(sh, &BUILD.join("\n"))],
        &d,
        &["Cargo.toml", "Cargo.lock"],
    );
    s.state(2, RunState::Done { passed: None }, "");

    // Three goes at once, with a check to choose by.
    s.wait(900)
        .write("/race 3 cargo bench --bench export -- --under 1s")
        .key(KeyCode::Enter)
        .wait(500);
    let ask = "make a million rows export in under a second";
    s.write(ask).key(KeyCode::Enter).wait(90);
    let j = s.user(i, 3, ask);
    for lane in 0..3 {
        s.send(Event::RunStarted {
            run: 3 + lane,
            from: j,
            race: Some(1),
            lane,
        });
    }
    race(&mut s, j);

    // The winner goes into the real folder, once it has been looked at.
    s.wait(1900)
        .key(KeyCode::Char('a'))
        .wait(2600)
        .key(KeyCode::Enter)
        .wait(2600);
    s.key(KeyCode::Esc)
        .wait(1300)
        .keys(KeyCode::Left, 5, 110)
        .wait(700)
        .key(KeyCode::End)
        .wait(1200);
    s.key(KeyCode::Char('?'))
        .wait(1500)
        .key(KeyCode::Esc)
        .wait(900);
    s
}

/// 500 steps on many tracks, to see that the tape stays readable.
fn long_session() -> Script {
    let mut s = story();
    s.queue.clear();
    s.now = 0;
    let mut tree = Tree::default();
    let mut tip = 0;
    for id in 0..500u32 {
        let dice = (id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40;
        if id > 0 && id % 61 == 0 {
            tip = id - 15 - (dice % 20) as u32;
        }
        let model = id % 9 != 1 && id > 0;
        let changes = (0..if model { dice % 4 } else { 0 })
            .map(|k| Change {
                path: format!("src/part_{}.rs", (dice >> k) % 30).into(),
                kind: if (dice >> 5).is_multiple_of(11) {
                    ChangeKind::Deleted
                } else {
                    ChangeKind::Modified
                },
                added: ((dice >> (k * 3)) % 19 * (dice % 23)) as u32,
                removed: ((dice >> (k * 2)) % 17) as u32,
                by_shell: (dice + k).is_multiple_of(5),
            })
            .collect();
        let text = format!("Step {id} of a long afternoon.");
        tree.steps.push(Step {
            id,
            parent: (id > 0).then_some(tip),
            run: id / 9,
            kind: if id == 0 {
                StepKind::Root
            } else if model {
                StepKind::Model
            } else {
                StepKind::User
            },
            title: format!("work item {id}"),
            messages: vec![if model {
                Message::Assistant {
                    text,
                    calls: vec![],
                    opaque: None,
                }
            } else {
                Message::User { text }
            }],
            layer: model.then_some(id),
            changes,
            usage: Usage::default(),
            at: s.clock + id as u64 * 21_000,
            took_ms: 9_000,
        });
        tip = id;
    }
    let project = "/srv/ledger".into();
    s.send(Event::Ready {
        project,
        model: "claude-opus-5-6".into(),
        tree,
    })
    .wait(1500);
    s.keys(KeyCode::Left, 30, 60)
        .wait(700)
        .key(KeyCode::Down)
        .wait(700);
    s.keys(KeyCode::Char('-'), 3, 500)
        .wait(700)
        .key(KeyCode::Home)
        .wait(900)
        .key(KeyCode::End)
        .wait(900);
    s
}

fn race(s: &mut Script, from: StepId) {
    struct Lane {
        texts: [&'static str; 2],
        file: &'static str,
        body: &'static str,
        extra: Option<(&'static str, &'static str)>,
        bench: &'static str,
        passed: bool,
        note: &'static str,
        pace: u64,
    }
    let lanes = [
        Lane {
            texts: [
                "Rows are formatted one by one. I'll split the ledger and format the parts on all cores.",
                "Parts are joined in order, so the output is unchanged.",
            ],
            file: "src/export.rs",
            body: "-            for e in ledger.entries() {\n-                rows.serialize_element(&Row::from(e))?;\n-            }\n-            rows.end()?;\n+            let parts: Vec<Vec<u8>> = ledger\n+                .chunks(64 * 1024)\n+                .par_bridge()\n+                .map(encode)\n+                .collect::<Result<_>>()?;\n+            out.write_all(b\"[\")?;\n+            for (i, part) in parts.iter().enumerate() {\n+                if i > 0 {\n+                    out.write_all(b\",\")?;\n+                }\n+                out.write_all(part)?;\n+            }\n+            out.write_all(b\"]\")?;",
            extra: Some(("Cargo.lock", "rayon")),
            bench: "export/json 1M     time: [1.38 s 1.41 s 1.44 s]",
            passed: false,
            note: "✕ 1.41 s, over the 1 s limit",
            pace: 940,
        },
        Lane {
            texts: [
                "The time goes into `Row::from`, which copies two strings per entry. Borrowing them is enough.",
                "No new dependency, and 9 lines.",
            ],
            file: "src/ledger.rs",
            body: " #[derive(Serialize)]\n-pub struct Row {\n-    date: String,\n-    account: String,\n+pub struct Row<'a> {\n+    date: Date,\n+    account: &'a str,\n     cents: i64,\n }\n \n-impl From<&Entry> for Row {\n-    fn from(e: &Entry) -> Self {\n+impl<'a> From<&'a Entry> for Row<'a> {\n+    fn from(e: &'a Entry) -> Self {",
            extra: None,
            bench: "export/json 1M     time: [402 ms 409 ms 417 ms]",
            passed: true,
            note: "✓ 409 ms",
            pace: 700,
        },
        Lane {
            texts: [
                "A hand written encoder avoids serde for the hot loop.",
                "Escaping is done by table, eight bytes at a time.",
            ],
            file: "src/encode.rs",
            body: "+//! JSON for rows only.\n+\n+const ESCAPE: [u8; 256] = table();\n+\n+pub fn row(out: &mut Vec<u8>, e: &Entry) {\n+    out.extend_from_slice(b\"{\\\"date\\\":\\\"\");\n+    date(out, e.date);\n+    out.extend_from_slice(b\"\\\",\\\"account\\\":\\\"\");\n+    escaped(out, e.account.as_bytes());\n+    out.extend_from_slice(b\"\\\",\\\"cents\\\":\");\n+    out.extend_from_slice(itoa::Buffer::new().format(e.cents).as_bytes());\n+    out.push(b'}');\n+}\n+\n+fn escaped(out: &mut Vec<u8>, s: &[u8]) {\n+    let mut from = 0;\n+    for (i, &b) in s.iter().enumerate() {\n+        if ESCAPE[b as usize] != 0 {\n+            out.extend_from_slice(&s[from..i]);\n+            out.extend_from_slice(&[b'\\\\', ESCAPE[b as usize]]);\n+            from = i + 1;\n+        }\n+    }\n+    out.extend_from_slice(&s[from..]);\n+}",
            extra: Some(("src/export.rs", "")),
            bench: "export/json 1M     time: [611 ms 618 ms 630 ms]",
            passed: true,
            note: "✓ 618 ms",
            pace: 1050,
        },
    ];
    let start = s.now;
    let mut ends = vec![];
    // Steps get their numbers in order of time, so all lanes are laid out in rounds.
    let mut tips = [from; 3];
    let mut at = [start, start + 60, start + 110];
    let mut calls = vec![];
    for (i, l) in lanes.iter().enumerate() {
        let run = 3 + i as u32;
        s.now = at[i];
        s.think(run, "Where does the time go? A profile first.", l.pace);
        let p = s.call("shell", json!({"command": "cargo bench --bench export"}));
        s.tool(
            run,
            &p,
            l.pace,
            &[
                "   Compiling ledger v0.4.0 (/project)",
                "     Running benches/export.rs",
                "export/json 1M     time: [2.71 s 2.74 s 2.78 s]",
            ],
        );
        calls.push(p);
        at[i] = s.now;
    }
    for i in [1usize, 0, 2] {
        let l = &lanes[i];
        let run = 3 + i as u32;
        s.now = at[i];
        tips[i] = s.model(tips[i], run, "measure first", "", &[(calls[i].clone(), "   Compiling ledger v0.4.0 (/project)\n     Running benches/export.rs\nexport/json 1M     time: [2.71 s 2.74 s 2.78 s]")], "", &[]);
        s.think(run, "Found it.", l.pace / 2).say(run, l.texts[0]);
        let e = s.call("edit", json!({"path": l.file}));
        s.tool(run, &e, l.pace / 2, &[]);
        calls[i] = e;
        at[i] = s.now;
    }
    let mut order = [1usize, 0, 2];
    order.sort_by_key(|&i| at[i]);
    for i in order {
        let l = &lanes[i];
        let run = 3 + i as u32;
        s.now = at[i];
        let new = l.file == "src/encode.rs";
        let more = l.extra.map(|(p, dep)| {
            (
                p,
                if dep.is_empty() {
                    STREAM.to_string()
                } else {
                    lock_lines(&[dep, "rayon-core", "crossbeam-deque"])
                },
            )
        });
        let mut files = vec![(l.file, new, 18, l.body)];
        if let Some((p, body)) = &more {
            files.push((p, false, 21, body));
        }
        tips[i] = s.model(
            tips[i],
            run,
            "the change",
            l.texts[0],
            &[(calls[i].clone(), "ok")],
            &patch(&files),
            &["Cargo.lock"],
        );
        s.think(run, "Check it again.", l.pace / 2);
        let t = s.call("shell", json!({"command": "cargo test"}));
        s.tool(run, &t, l.pace + 300, &BUILD[4..]);
        calls[i] = t;
        at[i] = s.now;
    }
    for i in order {
        let l = &lanes[i];
        let run = 3 + i as u32;
        s.now = at[i];
        tips[i] = s.model(
            tips[i],
            run,
            "tests pass",
            l.texts[1],
            &[(calls[i].clone(), &BUILD[4..].join("\n"))],
            "",
            &[],
        );
        s.state(
            run,
            RunState::Checking,
            "cargo bench --bench export -- --under 1s",
        )
        .wait(l.pace + 200);
        let _ = l.bench;
        s.state(
            run,
            RunState::Done {
                passed: Some(l.passed),
            },
            l.note,
        );
        ends.push(s.now);
    }
    s.now = ends.into_iter().max().unwrap_or(start);
    s.wait(450).send(Event::RaceEnded {
        race: 1,
        winner: Some(tips[1]),
    });
}

fn color(c: Color, or: u32) -> u32 {
    match c {
        Color::Rgb(r, g, b) => (r as u32) << 16 | (g as u32) << 8 | b as u32,
        Color::Indexed(i) if i >= 232 => (8 + (i as u32 - 232) * 10) * 0x010101,
        Color::Indexed(i) if i >= 16 => {
            let level = |v: u32| if v == 0 { 0 } else { 55 + v * 40 };
            let i = i as u32 - 16;
            level(i / 36) << 16 | level(i / 6 % 6) << 8 | level(i % 6)
        }
        _ => or,
    }
}

fn main() -> anyhow::Result<()> {
    let mut out = "target/tui/frames.jsonl".to_string();
    let (mut w, mut h) = (140, 42);
    let (mut mode, mut colors) = (Mode::Dark, Colors::True);
    let mut big = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--size" => {
                let v = args.next().unwrap_or_default();
                let (a, b) = v
                    .split_once('x')
                    .ok_or_else(|| anyhow::anyhow!("--size takes WxH"))?;
                (w, h) = (a.parse()?, b.parse()?);
            }
            "--big" => big = true,
            "--light" => mode = Mode::Light,
            "--colors" => {
                colors = match args.next().as_deref() {
                    Some("256") => Colors::Indexed,
                    Some("none") => Colors::None,
                    _ => Colors::True,
                }
            }
            _ => out = a,
        }
    }
    let mut file = BufWriter::new(std::fs::File::create(&out)?);
    let mut app = App::new(Theme::new(mode, colors), false);
    app.play_intro();
    let mut term = Terminal::new(TestBackend::new(w, h))?;
    let mut script = if big { long_session() } else { story() };
    let end = script.now;
    script.queue.sort_by_key(|q| q.0);
    let mut queue = script.queue.into_iter().peekable();
    let mut files = 0;
    let mut late: Vec<(u64, Event)> = vec![];
    let (mut frames, mut fresh) = (0, 0);
    let mut now = 0;
    while now <= end {
        app.tick(Duration::from_millis(if now == 0 { 0 } else { TICK }));
        let mut commands = app.take_commands();
        while let Some((_, what)) = queue.next_if(|q| q.0 <= now) {
            match what {
                Do::Send(e) => app.update(e),
                Do::Key(code, mods) => commands.extend(app.on_key(KeyEvent::new(code, mods))),
            }
        }
        commands.extend(app.take_commands());
        for c in commands {
            // Only what the script does not foresee is answered here.
            match c {
                Command::Diff { step, whole } => {
                    let of = if whole {
                        app.tree.path(step)
                    } else {
                        vec![step]
                    };
                    let text = of
                        .iter()
                        .filter_map(|s| script.diffs.get(s).cloned())
                        .collect::<String>();
                    late.push((now + 40, Event::Diff { step, whole, text }));
                }
                Command::PlanApply { step } => {
                    let mut all: Vec<Change> = vec![];
                    for c in app
                        .tree
                        .path(step)
                        .iter()
                        .flat_map(|&s| app.tree.steps[s as usize].changes.clone())
                    {
                        match all.iter_mut().find(|a| a.path == c.path) {
                            Some(a) => {
                                (a.added, a.removed) = (a.added + c.added, a.removed + c.removed)
                            }
                            None => all.push(c),
                        }
                    }
                    files = all.len() as u32;
                    all.sort_by(|a, b| a.path.cmp(&b.path));
                    let skipped = vec![
                        ("target".into(), "ignored build output".into()),
                        (".git/index".into(), "belongs to git".into()),
                    ];
                    late.push((
                        now + 250,
                        Event::ApplyPlanned {
                            step,
                            plan: ApplyPlan {
                                changes: all,
                                conflicts: vec![],
                                skipped,
                            },
                        },
                    ));
                }
                Command::Apply { step } => late.push((
                    now + 420,
                    Event::Applied {
                        step,
                        id: "1".into(),
                        files,
                    },
                )),
                _ => {}
            }
        }
        late.retain(|(at, e)| {
            let wait = *at > now;
            if !wait {
                app.update(e.clone());
            }
            wait
        });

        frames += 1;
        if app.take_dirty() {
            fresh += 1;
            term.draw(|f| draw(&mut app, f))?;
            let cells: Vec<Value> = term
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|c| {
                    let flags = [
                        Modifier::BOLD,
                        Modifier::DIM,
                        Modifier::ITALIC,
                        Modifier::UNDERLINED,
                        Modifier::REVERSED,
                    ];
                    let flags: u32 = flags
                        .iter()
                        .enumerate()
                        .map(|(i, m)| (c.modifier.contains(*m) as u32) << i)
                        .sum();
                    json!([
                        c.symbol(),
                        color(c.fg, 0xd8d0c4),
                        color(c.bg, 0x101010),
                        flags
                    ])
                })
                .collect();
            let backend = term.backend();
            let at = backend
                .cursor_visible()
                .then(|| backend.cursor_position())
                .map(|p| [p.x, p.y]);
            serde_json::to_writer(
                &mut file,
                &json!({"t": now, "width": w, "height": h, "cursor": at, "cells": cells}),
            )?;
        } else {
            serde_json::to_writer(&mut file, &json!({"t": now, "same": true}))?;
        }
        file.write_all(b"\n")?;
        now += TICK;
    }
    file.flush()?;
    println!(
        "{frames} frames, {fresh} of them drawn, {:.1} s, {out}",
        end as f32 / 1000.0
    );
    Ok(())
}
