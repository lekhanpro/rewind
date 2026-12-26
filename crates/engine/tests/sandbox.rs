//! What the system prompt and the messages promise about commands, tried in the real sandbox. And PDFs, read there by a
//! real tool.

mod common;

use common::*;
use rw_core::*;
use rw_engine::Options;
use rw_layers::Layers;
use serde_json::json;
use std::path::Path;
use std::sync::Arc;

const DONE: RunState = RunState::Done { passed: None };

fn layers(dir: &Path) -> Arc<Layers> {
    std::fs::create_dir(dir.join("project")).unwrap();
    Arc::new(Layers::open(&dir.join("project"), &dir.join("data"), Default::default()).unwrap())
}

/// The command from the system prompt.
fn recipe() -> String {
    let source = include_str!("../src/context.rs");
    let start = source.split_once("in one command: `").unwrap().1;
    let line = start.split_once('`').unwrap().0;
    line.replace("{{", "{").replace("}}", "}")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_can_be_tried_in_one_command() {
    let missing = |name: &str| !Path::new("/usr/bin").join(name).exists();
    if missing("python3") || missing("curl") {
        eprintln!("skipped: needs python3 and curl");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let files = layers(dir.path());
    std::fs::write(dir.path().join("project/x"), "it works").unwrap();
    std::fs::write(
        dir.path().join("project/server"),
        "#!/bin/sh\nsleep 0.5\necho ready\nexec python3 -m http.server 8000\n",
    )
    .unwrap();
    files.begin(1, &[]).await.unwrap();
    let started = std::time::Instant::now();
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let cmd = Exec {
        command: format!("chmod +x server; {}", recipe()),
        timeout_secs: 60,
        network: false,
    };
    let done = files
        .exec(1, cmd, tx, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(done.code, Some(0), "{}", done.output);
    assert!(
        done.output.contains("200 OK") && done.output.contains("it works"),
        "{}",
        done.output
    );
    assert!(
        done.output.contains("ready"),
        "the log is shown: {}",
        done.output
    );
    // It ends with the command, although the server would go on.
    assert!(started.elapsed().as_secs() < 30);
}

/// The smallest PDF with a line of text on each page.
fn pdf(pages: &[&str]) -> Vec<u8> {
    let mut out = String::from("%PDF-1.4\n");
    let mut at = vec![];
    let mut add = |out: &mut String, body: String| {
        at.push(out.len());
        out.push_str(&format!("{} 0 obj\n{body}\nendobj\n", at.len()));
    };
    add(&mut out, "<< /Type /Catalog /Pages 2 0 R >>".into());
    let kids: Vec<_> = (0..pages.len())
        .map(|n| format!("{} 0 R", 4 + 2 * n))
        .collect();
    add(
        &mut out,
        format!(
            "<< /Type /Pages /Count {} /Kids [{}] >>",
            pages.len(),
            kids.join(" ")
        ),
    );
    add(
        &mut out,
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
    );
    for (n, text) in pages.iter().enumerate() {
        let page = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>",
            5 + 2 * n
        );
        add(&mut out, page);
        let draw = format!("BT /F1 12 Tf 20 200 Td ({text}) Tj ET");
        add(
            &mut out,
            format!("<< /Length {} >>\nstream\n{draw}\nendstream", draw.len()),
        );
    }
    let start = out.len();
    out.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", at.len() + 1));
    for a in &at {
        out.push_str(&format!("{a:010} 00000 n \n"));
    }
    out.push_str(&format!(
        "trailer << /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n",
        at.len() + 1
    ));
    out.into_bytes()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_real_pdf_becomes_text() {
    if !Path::new("/usr/bin/pdftotext").exists() {
        eprintln!("skipped: needs pdftotext");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let files = layers(dir.path());
    let project = dir.path().join("project");
    let data = pdf(&["The answer is 42.", "Page two."]);
    std::fs::write(project.join("a.pdf"), &data).unwrap();
    // Outside the project, as from the downloads.
    let outside = dir.path().join("b.pdf");
    std::fs::write(&outside, pdf(&["From outside."])).unwrap();
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![
            ("read", json!({"path": "a.pdf", "offset": 1})),
            bash("ls -A"),
        ]),
        _ => Act::Say("Read."),
    });
    let opts = rw_engine::Options::new(&project, dir.path().join("s/session.jsonl"));
    let (tx, mut rx) = rw_engine::start(files, model.clone(), opts).unwrap();
    let text = format!("sum up @a.pdf and @{}", outside.display());
    tx.send(Command::Prompt { at: ROOT, text }).await.unwrap();
    let mut results = vec![];
    while let Some(e) = rx.recv().await {
        match e {
            Event::StepAdded { step } => results.extend(outputs(&step)),
            Event::RunChanged { state, .. } if over(&state) => break,
            _ => {}
        }
    }
    let seen = model.seen.lock().unwrap();
    let Message::User { text } = &seen[0].1[0] else {
        panic!()
    };
    assert!(
        text.contains("The text of a.pdf, 2 pages")
            && text.contains("The answer is 42.")
            && text.contains("Page two."),
        "{text}"
    );
    assert!(text.contains("From outside."), "{text}");
    assert!(
        results[0].0 && results[0].1.contains("The answer is 42."),
        "{results:?}"
    );
    // Reading it left nothing in the files of the step.
    assert_eq!(results[1].1, "a.pdf\n[exit code 0]");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_output_can_be_read_later_and_goes_back_in_time() {
    let dir = tempfile::tempdir().unwrap();
    let files = layers(dir.path());
    let named = |text: &str| {
        let from = text.find("/tmp/rewind/output-")?;
        text[from..].split(':').next().map(String::from)
    };
    let model = FakeModel::new(move |r| {
        let last = last_user(r).to_string();
        let path = r.messages.iter().find_map(|m| match m {
            Message::Tool { output, .. } => named(output),
            _ => None,
        });
        match (results(r).len(), last.split_once(' ')) {
            (0, None) => Act::Call(vec![bash("seq 200000; exit 3")]),
            // Somewhere in the part that was cut, by either tool.
            (1, None) => Act::Call(vec![
                (
                    "read",
                    json!({"path": path.unwrap(), "offset": 100_000, "limit": 2}),
                ),
                bash("grep -c . /tmp/rewind/output-*"),
            ]),
            (0, Some(("read", path))) => Act::Call(vec![("read", json!({"path": path}))]),
            _ => Act::Say("Done."),
        }
    });
    let mut o = Options::new(dir.path().join("project"), dir.path().join("s/steps.jsonl"));
    o.context_tokens = 40_000;
    let mut ui = Ui::start(&files, &model, o.clone()).await;
    let (state, end) = ui.turn(ROOT, "count").await;
    assert_eq!(state, DONE, "{}", ui.errors());
    let first = outputs(&ui.tree.steps[2]).remove(0);
    let text = &first.1;
    assert!(!first.0 && text.starts_with("1\n2\n") && text.ends_with("\n200000\n[exit code 3]"));
    assert!(text.len() < 31_000, "{}", text.len());
    // 1,288,895 bytes, more than the sandbox gives back itself.
    assert!(
        text.contains("[... 1,258,895 bytes cut here. The whole output is in /tmp/rewind/output-")
    );
    assert_eq!(
        outputs(&ui.tree.steps[3]),
        [
            (
                true,
                "100000\t100000\n100001\t100001\n[lines 100000 to 100001 of 200000. Continue with offset 100002.]"
                    .to_string()
            ),
            (true, "200000\n[exit code 0]".into())
        ]
    );
    // It is nothing that the user would get.
    assert!(ui.tree.steps.iter().all(|s| s.changes.is_empty()));
    ui.send(Command::PlanApply { step: end.id }).await;
    let plan = ui.until(|e| matches!(e, Event::ApplyPlanned { .. })).await;
    assert!(
        matches!(plan, Event::ApplyPlanned { plan, .. } if plan.changes.is_empty() && plan.skipped.is_empty())
    );

    // Still there in the next session, and before that step it says plainly that it is not.
    let path = named(text).unwrap();
    ui.quit().await;
    let mut ui = Ui::start(&files, &model, o).await;
    for (at, there) in [(end.id, true), (ROOT, false)] {
        let (state, _) = ui.turn(at, &format!("read {path}")).await;
        assert_eq!(state, DONE, "{}", ui.errors());
        let steps = &ui.tree.steps;
        let (ok, text) = outputs(&steps[steps.len() - 2]).remove(0);
        assert_eq!(ok, there, "{text}");
        assert!(text.contains(if there {
            "    1\t1\n"
        } else {
            "is not here. It belongs to a step"
        }));
    }
}
