//! What the system prompt and the messages promise about commands, tried in the real sandbox. And PDFs, read there by a
//! real tool.

mod common;

use common::*;
use rw_core::*;
use rw_layers::Layers;
use serde_json::json;
use std::path::Path;
use std::sync::Arc;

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
