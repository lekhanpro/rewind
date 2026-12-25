//! The searching tools build shell commands, so they are tested with a real shell, with and without ripgrep.

mod common;

use async_trait::async_trait;
use common::{Act, FakeModel, outputs, over, results};
use rw_core::*;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc;

/// A plain folder without layers.
struct Folder {
    dir: PathBuf,
    path: Option<PathBuf>,
}

#[async_trait]
impl Files for Folder {
    async fn begin(&self, _: LayerId, _: &[LayerId]) -> anyhow::Result<()> {
        Ok(())
    }
    async fn exec(
        &self,
        _: LayerId,
        cmd: Exec,
        _: mpsc::Sender<(Stream, String)>,
        _: CancellationToken,
    ) -> anyhow::Result<ExecResult> {
        let mut c = tokio::process::Command::new("/bin/sh");
        c.arg("-c").arg(&cmd.command).current_dir(&self.dir);
        c.stdin(std::process::Stdio::null());
        if let Some(path) = &self.path {
            c.env("PATH", path);
        }
        let out = c.output().await?;
        let text = [out.stdout, out.stderr].concat();
        Ok(ExecResult {
            code: out.status.code(),
            output: String::from_utf8_lossy(&text).into(),
            timed_out: false,
        })
    }
    async fn read(&self, _: LayerId, _: &str) -> anyhow::Result<Option<Vec<u8>>> {
        Ok(None)
    }
    async fn write(&self, _: LayerId, _: &str, _: &[u8]) -> anyhow::Result<()> {
        anyhow::bail!("read only")
    }
    async fn commit(&self, _: LayerId) -> anyhow::Result<Vec<Change>> {
        Ok(vec![])
    }
    async fn abandon(&self, _: LayerId) -> anyhow::Result<()> {
        Ok(())
    }
    async fn diff(&self, _: LayerId, _: bool) -> anyhow::Result<String> {
        Ok(String::new())
    }
    async fn plan_apply(&self, _: LayerId) -> anyhow::Result<ApplyPlan> {
        Ok(ApplyPlan::default())
    }
    async fn apply(&self, _: LayerId) -> anyhow::Result<String> {
        Ok(String::new())
    }
    async fn unapply(&self, _: &str) -> anyhow::Result<()> {
        Ok(())
    }
}

async fn check(with_rg: bool) {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("p");
    let put = |path: &str, text: &str| {
        let path = project.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    put("src/main.rs", "fn main() { it's }\n");
    put("src/deep/er.rs", "fn Deep() {}\n");
    put("-dash's $(touch pwned).txt", "needle\n");
    put(".git/config", "needle fn\n");
    put(".hidden", "x\n");

    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    for tool in ["ls", "grep", "find"] {
        let real = PathBuf::from("/usr/bin").join(tool);
        std::os::unix::fs::symlink(real, bin.join(tool)).unwrap();
    }
    let calls: Vec<(&'static str, Value, bool, &str)> = vec![
        (
            "ls",
            json!({}),
            true,
            "-dash's $(touch pwned).txt\n.git/\n.hidden\nsrc/",
        ),
        ("ls", json!({"path": "src"}), true, "deep/\nmain.rs"),
        ("ls", json!({"path": "nope"}), false, "nope"),
        (
            "grep",
            json!({"pattern": "it's"}),
            true,
            "src/main.rs:1:fn main() { it's }",
        ),
        (
            "grep",
            json!({"pattern": "needle"}),
            true,
            "-dash's $(touch pwned).txt:1:needle",
        ),
        (
            "grep",
            json!({"pattern": "fn deep", "ignore_case": true, "path": "src/deep/er.rs"}),
            true,
            "src/deep/er.rs:1:fn Deep() {}",
        ),
        (
            "grep",
            json!({"pattern": "needle", "glob": "*.rs"}),
            true,
            "No matches.",
        ),
        (
            "grep",
            json!({"pattern": "-e; touch pwned"}),
            true,
            "No matches.",
        ),
        ("grep", json!({"pattern": "("}), false, "("),
        (
            "glob",
            json!({"pattern": "*.rs"}),
            true,
            "src/deep/er.rs\nsrc/main.rs",
        ),
        (
            "glob",
            json!({"pattern": "src/**/*.rs"}),
            true,
            "src/deep/er.rs\nsrc/main.rs",
        ),
        (
            "glob",
            json!({"pattern": "*.rs", "path": "src/deep"}),
            true,
            "src/deep/er.rs",
        ),
        (
            "glob",
            json!({"pattern": "'; touch pwned; '"}),
            true,
            "No files match.",
        ),
        (
            "glob",
            json!({"pattern": "*.rs", "path": "nope"}),
            false,
            "nope",
        ),
    ];
    let sent: Vec<_> = calls.iter().map(|c| (c.0, c.1.clone())).collect();
    let model = FakeModel::new(move |r| match results(r).len() {
        0 => Act::Call(sent.clone()),
        _ => Act::Say("Done."),
    });
    let files = Folder {
        dir: project.clone(),
        path: (!with_rg).then_some(bin),
    };
    let opts = rw_engine::Options::new(&project, dir.path().join("session.jsonl"));
    let (tx, mut rx) = rw_engine::start(Arc::new(files), model, opts).unwrap();
    tx.send(Command::Prompt {
        at: ROOT,
        text: "go".into(),
    })
    .await
    .unwrap();
    let mut got = vec![];
    while let Some(e) = rx.recv().await {
        match e {
            Event::StepAdded { step } if step.id == 2 => got = outputs(&step),
            Event::RunChanged { state, .. } if over(&state) => break,
            _ => {}
        }
    }
    assert_eq!(got.len(), calls.len());
    for ((name, args, ok, want), (was_ok, out)) in calls.iter().zip(&got) {
        assert_eq!(ok, was_ok, "{name} {args}: {out}");
        let right = if *ok { out == want } else { out.contains(want) };
        assert!(right, "{name} {args}: {out}");
    }
    assert!(!project.join("pwned").exists() && !project.join("src/deep/pwned").exists());
}

#[tokio::test]
async fn with_ripgrep() {
    let has_rg = std::process::Command::new("rg")
        .arg("--version")
        .output()
        .is_ok();
    if has_rg {
        check(true).await;
    } else {
        eprintln!("skipped: ripgrep is not installed");
    }
}

#[tokio::test]
async fn without_ripgrep() {
    check(false).await;
}
