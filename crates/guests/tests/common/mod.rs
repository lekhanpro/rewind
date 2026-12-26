//! A project, real layers, and guests that are Python programs (see `fake/play.py` for what they can be told).

#![allow(dead_code)]

pub mod den;

use rw_core::*;
use rw_guests::*;
use rw_layers::Layers;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::mpsc;

pub const ALL: [Speaks; 3] = [Speaks::Acp, Speaks::Claude, Speaks::Codex];

pub struct Bench {
    pub temp: TempDir,
    pub project: PathBuf,
    pub files: Layers,
    pub den: Arc<dyn Den>,
    pub next: Arc<AtomicU32>,
    pub tree: Tree,
    pub options: Options,
}

pub fn bench() -> Bench {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let project = base.join("my prôject");
    fs::create_dir_all(project.join("sub")).unwrap();
    fs::write(project.join("a.txt"), "old\n").unwrap();
    fs::write(project.join("sub/b.txt"), "b\n").unwrap();
    fs::write(project.join("sub/c.txt"), "c\n").unwrap();
    let corner = base.join("corner");
    fs::create_dir_all(&corner).unwrap();
    fs::create_dir_all(base.join("state")).unwrap();
    let files = Layers::open(&project, &base.join("data"), Default::default()).unwrap();
    let next = Arc::new(AtomicU32::new(1));
    let count = next.clone();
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
        at: 0,
        took_ms: 0,
        typed: None,
    };
    Bench {
        temp,
        project,
        den: Arc::new(den::Rooms(files.clone())),
        files,
        next,
        tree: Tree { steps: vec![root] },
        options: Options {
            model: None,
            effort: None,
            trust: Trust::Files,
            next_layer: Arc::new(move || count.fetch_add(1, Ordering::Relaxed)),
            corner,
            patience: Patience {
                start: Duration::from_secs(20),
                quiet: Duration::from_secs(20),
                stop: Duration::from_secs(2),
            },
        },
    }
}

/// Waits until the sandboxes are gone, or the temporary folder could not be removed. With `REWIND_GUEST_LOG` set to a
/// folder, all that was said is kept there for `check.py`.
impl Drop for Bench {
    fn drop(&mut self) {
        let services = self.temp.path().join("data/services");
        let busy = || fs::read_dir(&services).is_ok_and(|mut d| d.next().is_some());
        for _ in 0..250 {
            if !busy() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let Some(to) = std::env::var_os("REWIND_GUEST_LOG") else {
            return;
        };
        let logs = fs::read_dir(self.temp.path().join("state"))
            .into_iter()
            .flatten();
        for file in logs.flatten().map(|f| f.path()) {
            if file.extension().is_some_and(|e| e == "log") {
                let own = self
                    .temp
                    .path()
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                let own = own.trim_start_matches('.');
                let name = format!("{own}-{}", file.file_name().unwrap().to_string_lossy());
                let _ = fs::copy(&file, Path::new(&to).join(name));
            }
        }
    }
}

/// What one turn gave.
#[derive(Default)]
pub struct Got {
    pub text: String,
    pub thought: String,
    pub started: Vec<ToolCall>,
    pub output: String,
    pub ended: Vec<(bool, String)>,
    pub steps: Vec<StepId>,
    pub drafts: Vec<Draft>,
    pub asked: Vec<(Kind, String, String)>,
    pub todos: Vec<Todo>,
    pub notes: Vec<String>,
    pub unheard: Vec<String>,
    pub context: Option<(u64, u64)>,
    pub waits: Vec<(u64, String)>,
    pub quiet: u32,
    pub end: Option<Result<End, Trouble>>,
}

impl Got {
    pub fn stop(&self) -> &Stop {
        match self.end.as_ref().unwrap() {
            Ok(end) => &end.stop,
            Err(e) => panic!("it failed: {e}"),
        }
    }

    pub fn trouble(&self) -> &Trouble {
        self.end.as_ref().unwrap().as_ref().unwrap_err()
    }
}

impl Bench {
    /// The fake that speaks so, made to misbehave by `how`.
    pub fn found(&self, speaks: Speaks, how: &str) -> Found {
        let name = match speaks {
            Speaks::Acp => "acp",
            Speaks::Claude => "claude",
            Speaks::Codex => "codex",
        };
        let known = rw_guests::known();
        let id = if name == "acp" { "opencode" } else { name };
        let mut program = known.into_iter().find(|p| p.id == id).unwrap();
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fake")
            .join(format!("{name}.py"));
        let real = Path::new("/usr/bin/python3").canonicalize().unwrap();
        let mut args = vec!["-B".to_string(), script.to_str().unwrap().into()];
        args.append(&mut program.args);
        program.args = args;
        let state = self.temp.path().canonicalize().unwrap().join("state");
        Found {
            program,
            path: real,
            own: vec![state.clone()],
            aside: vec![],
            seen: vec![],
            code: vec![script.parent().unwrap().into()],
            copies: vec![],
            absent: vec![],
            blocked: None,
            env: vec![
                ("FAKE".into(), how.into()),
                ("FAKE_STATE".into(), state.to_str().unwrap().into()),
            ],
        }
    }

    pub fn guest(&self, speaks: Speaks) -> Guest {
        self.guest_with(speaks, "", |_| {})
    }

    pub fn guest_with(
        &self,
        speaks: Speaks,
        how: &str,
        change: impl FnOnce(&mut Options),
    ) -> Guest {
        let mut options = self.options.clone();
        change(&mut options);
        Guest::new(self.den.clone(), self.found(speaks, how), options)
    }

    pub fn add(
        &mut self,
        parent: StepId,
        messages: Vec<Message>,
        layer: Option<LayerId>,
        changes: Vec<Change>,
    ) -> StepId {
        let id = self.tree.steps.len() as StepId;
        self.tree.steps.push(Step {
            id,
            parent: Some(parent),
            run: 1,
            kind: StepKind::Model,
            title: String::new(),
            messages,
            layer,
            changes,
            usage: Usage::default(),
            at: 0,
            took_ms: 0,
            typed: None,
        });
        id
    }

    /// Says `text` on top of `at` and waits until all is done, answering every question with `answer`.
    pub async fn say(
        &mut self,
        guest: &mut Guest,
        at: StepId,
        text: &str,
        answer: impl Fn(Ask),
    ) -> Got {
        self.say_until(guest, at, text, answer, |_| false).await
    }

    /// The same, and stops it when `enough`.
    pub async fn say_until(
        &mut self,
        guest: &mut Guest,
        at: StepId,
        text: &str,
        answer: impl Fn(Ask),
        enough: impl Fn(&Got) -> bool,
    ) -> Got {
        let user = Message::User { text: text.into() };
        let mut tip = self.add(at, vec![user], None, vec![]);
        let id = guest.found().program.id.clone();
        let work = Work::at(&self.tree, tip, &id, false);
        let (tx, mut rx) = mpsc::channel(64);
        let cancel = CancellationToken::new();
        let mut got = Got::default();
        let working = async {
            let end = guest.work(&work, &tx, &cancel).await;
            drop(tx);
            end
        };
        let listening = async {
            while let Some(news) = rx.recv().await {
                match news {
                    News::Text(t) => got.text += &t,
                    News::Thinking(t) => got.thought += &t,
                    News::ToolStarted(call) => got.started.push(call),
                    News::ToolOutput { text, .. } => got.output += &text,
                    News::ToolEnded { ok, output, .. } => got.ended.push((ok, output)),
                    News::Step(draft) => {
                        let (messages, layer) = (draft.messages.clone(), draft.layer);
                        tip = self.add(tip, messages, layer, draft.changes.clone());
                        got.steps.push(tip);
                        got.drafts.push(draft);
                    }
                    News::Ask(ask) => {
                        let about = (ask.kind, ask.question.clone(), ask.detail.clone());
                        got.asked.push(about);
                        answer(ask);
                    }
                    News::Todos(todos) => got.todos = todos,
                    News::Context { used, limit } => got.context = Some((used, limit)),
                    News::Wait { seconds, reason } => got.waits.push((seconds, reason)),
                    News::Note(note) => got.notes.push(note),
                    News::Quiet { .. } => got.quiet += 1,
                    News::Unheard(text) => got.unheard.push(text),
                }
                if enough(&got) {
                    cancel.cancel();
                }
            }
        };
        let both = async { tokio::join!(working, listening).0 };
        let end = tokio::time::timeout(Duration::from_secs(60), both).await;
        got.end = Some(end.expect("it takes too long"));
        got
    }

    pub fn tip(&self) -> StepId {
        self.tree.steps.len() as StepId - 1
    }

    /// The files of the project as seen at a step, with their contents.
    pub async fn files_at(&self, step: StepId) -> BTreeMap<String, String> {
        let layer = self.next.fetch_add(1, Ordering::Relaxed);
        self.files
            .begin(layer, &self.tree.layers(step))
            .await
            .unwrap();
        let (tx, _rx) = mpsc::channel(1);
        let list = "find . -mindepth 1 -not -type d | sort | while read -r f; do echo \"$f\"; \
                    if [ -L \"$f\" ]; then readlink \"$f\"; else head -1 \"$f\"; fi; done";
        let command = Exec {
            command: list.into(),
            timeout_secs: 20,
            network: false,
        };
        let done = self
            .files
            .exec(layer, command, tx, CancellationToken::new())
            .await;
        let output = done.unwrap().output;
        self.files.abandon(layer).await.unwrap();
        let lines: Vec<&str> = output.lines().collect();
        let (pairs, _) = lines.as_chunks::<2>();
        let pairs = pairs.iter().map(|[a, b]| {
            let name = a.trim_start_matches("./").to_string();
            (name, b.to_string())
        });
        pairs.collect()
    }

    /// The project itself must stay as it was, whatever a guest does.
    pub fn assert_untouched(&self) {
        let read = |p: &str| fs::read_to_string(self.project.join(p)).unwrap();
        assert_eq!(
            (read("a.txt"), read("sub/b.txt"), read("sub/c.txt")),
            ("old\n".into(), "b\n".into(), "c\n".into())
        );
        assert_eq!(fs::read_dir(&self.project).unwrap().count(), 2);
    }
}

pub fn yes(ask: Ask) {
    ask.decide(true)
}

pub fn no(ask: Ask) {
    ask.decide(false)
}

/// Whether a process on this machine has `word` on its command line.
pub fn runs(word: &str) -> bool {
    let all = fs::read_dir("/proc").unwrap().flatten();
    let mut lines = all.filter_map(|e| fs::read(e.path().join("cmdline")).ok());
    lines.any(|l| String::from_utf8_lossy(&l).contains(word))
}
