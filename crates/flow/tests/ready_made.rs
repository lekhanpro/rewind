//! The workflows that come with Rewind, against agents that behave well, badly and not at all.

use rw_core::CancellationToken;
use rw_flow::fake::{Fake, Play};
use rw_flow::*;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

fn flow(dir: &Path, plan: impl Fn(&Task) -> Play + Send + Sync + 'static) -> (Flow, Arc<Fake>) {
    let fake = Arc::new(Fake::new(move |t, _| plan(t)));
    let flow = Flow {
        agents: fake.clone(),
        library: Arc::new(Library::new(dir, &dir.join("home"), &dir.join("config"))),
        folder: dir.join("runs"),
        limits: Limits {
            share: Duration::ZERO,
            ..Limits::default()
        },
    };
    (flow, fake)
}

async fn run(
    name: &str,
    args: Value,
    plan: impl Fn(&Task) -> Play + Send + Sync + 'static,
) -> (Arc<Outcome>, Arc<Fake>) {
    let dir = tempfile::tempdir().unwrap();
    let (flow, fake) = flow(dir.path(), plan);
    let script = flow.library.find(name).unwrap().script;
    let start = Start {
        args: Some(args).filter(|a| !a.is_null()),
        ..Start::default()
    };
    let out = flow
        .start(&script, start, CancellationToken::new())
        .unwrap()
        .outcome()
        .await
        .unwrap();
    (out, fake)
}

fn says(value: Value) -> Play {
    Play::says(value.to_string())
}

fn review(t: &Task) -> Play {
    let finding = |file: &str, line: u32, severity: &str| json!({"file": file, "line": line, "severity": severity, "problem": "p", "proof": "x", "fix": "f"});
    match &*t.label {
        "scope" => says(json!({"left_out": ["Cargo.lock"], "parts": [
            {"name": "core", "files": ["a.rs"], "how_to_see": "git diff a.rs", "purpose": "faster"},
            {"name": "ui", "files": ["b.rs"], "how_to_see": "git diff b.rs", "purpose": "nicer"}]})),
        "correctness: core" => says(
            json!({"findings": [finding("a.rs", 1, "low"), finding("a.rs", 2, "high"), finding("a.rs", 3, "high")]}),
        ),
        "security: core" => says(json!({"findings": [finding("a.rs", 2, "medium")]})),
        "design: ui" => Play::fails("the line broke"),
        // Forgets the third.
        "check correctness: core" => says(
            json!({"verdicts": [{"number": 0, "real": true, "why": "y"}, {"number": 1, "real": true, "why": "y"}]}),
        ),
        "check security: core" => {
            says(json!({"verdicts": [{"number": 0, "real": true, "why": "y"}]}))
        }
        _ => says(json!({"findings": []})),
    }
}

#[tokio::test]
async fn review_reports_what_holds_up() {
    let (out, fake) = run("review", "src".into(), review).await;
    assert_eq!(out.error, "");
    let findings = out.result["findings"].as_array().unwrap();
    let short: Vec<_> = findings
        .iter()
        .map(|f| {
            format!(
                "{}:{} {} {}",
                f["file"].as_str().unwrap(),
                f["line"],
                f["severity"].as_str().unwrap(),
                f["state"].as_str().unwrap()
            )
        })
        .collect();
    // The same place is reported once, and what nobody checked is not called refuted.
    assert_eq!(
        short,
        [
            "a.rs:2 high confirmed",
            "a.rs:3 high unchecked",
            "a.rs:1 low confirmed"
        ]
    );
    assert_eq!(findings[0]["also"][0], "security: p");
    assert_eq!(out.result["not_reviewed"], json!(["design: ui"]));
    let seen = fake.seen();
    assert!(seen[0].prompt.starts_with("We are about to review: src"));
    assert_eq!(seen.len(), 1 + 6 + 2);
    let check = seen
        .iter()
        .find(|t| t.label == "check correctness: core")
        .unwrap();
    assert!(check.prompt.contains("1. a.rs:2 [high] p"));
}

#[tokio::test]
async fn review_of_nothing() {
    let (out, _) = run("review", Value::Null, |_| {
        says(json!({"parts": [], "left_out": []}))
    })
    .await;
    assert_eq!(out.result["note"], "There was nothing to review.");
    let (out, _) = run("review", Value::Null, |_| Play::fails("x")).await;
    assert_eq!(
        (out.how, &out.result["findings"]),
        (How::Failed, &json!([]))
    );
    assert_eq!(out.failures.len(), 1);
}

fn plan() -> Value {
    json!({"rules": "R", "check_command": "make test", "check_now": "ok", "search_for_leftovers": "grep moment",
        "shared": {"files": ["package.json"], "what": "add date-fns"},
        "groups": [{"name": "g1", "files": ["a.js", "b.js"], "notes": ""}, {"name": "g2", "files": ["b.js", "c.js", "package.json"], "notes": ""}]})
}

fn migrate(t: &Task) -> Play {
    match &*t.label {
        "plan" => says(plan()),
        "shared files" => says(json!({"done": true, "note": ""})).writes("package.json", "new"),
        "g1" => says(json!({"done": true, "note": ""}))
            .writes("a.js", "1")
            .writes("b.js", "1")
            .takes(20),
        "g2" => says(json!({"done": true, "note": ""})).writes("c.js", "1"),
        "check g1" => says(json!({"done": true, "note": ""})).writes("a.js", "2"),
        "check g2" => says(json!({"done": false, "note": "c.js is odd"})),
        "whole, round 1" => {
            says(json!({"passes": false, "repaired": [], "problems": ["one test"]}))
                .writes("c.js", "2")
        }
        "whole, round 2" => says(json!({"passes": true, "repaired": ["c.js"], "problems": []})),
        other => panic!("{other}"),
    }
}

#[tokio::test]
async fn migrate_changes_checks_and_repairs() {
    let (out, fake) = run("migrate", "moment to date-fns".into(), migrate).await;
    assert_eq!(out.error, "");
    assert_eq!(
        (&out.result["passes"], &out.result["files"]),
        (&json!(true), &json!(4))
    );
    assert!(out.conflicts.is_empty());
    let files = fake.files("", &out.files);
    let files: Vec<_> = files
        .iter()
        .map(|(p, c)| format!("{}={c}", p.display()))
        .collect();
    assert_eq!(files, ["a.js=2", "b.js=1", "c.js=2", "package.json=new"]);
    let seen = fake.seen();
    let task = |label: &str| seen.iter().find(|t| t.label == label).unwrap();
    // A file belongs to one group only, and the shared one was there before.
    assert!(task("g2").prompt.contains("Your files: c.js\n"));
    assert!(
        task("g1")
            .files
            .iter()
            .any(|p| p.path == Path::new("package.json"))
    );
    // The checker sees the change it checks.
    assert!(
        task("check g1")
            .files
            .iter()
            .any(|p| p.path == Path::new("a.js"))
    );
    assert!(
        task("whole, round 2")
            .prompt
            .contains("Still wrong after the last round: one test")
    );
    assert!(
        task("whole, round 1")
            .prompt
            .contains("Known to be unfinished: g2 (c.js is odd)")
    );
}

#[tokio::test]
async fn migrate_ends_when_it_gets_nowhere() {
    let stuck = |t: &Task| match t.label.starts_with("whole") {
        true => says(json!({"passes": false, "repaired": [], "problems": ["same"]})),
        false => migrate(t),
    };
    let (out, fake) = run("migrate", "x".into(), stuck).await;
    assert_eq!(
        (&out.result["passes"], &out.result["problems"]),
        (&json!(false), &json!(["same"]))
    );
    assert_eq!(out.result["unfinished"][0]["group"], "g2");
    assert_eq!(
        fake.seen()
            .iter()
            .filter(|t| t.label.starts_with("whole"))
            .count(),
        2
    );

    let (out, _) = run("migrate", Value::Null, migrate).await;
    assert!(
        out.how == How::Failed && out.error.contains("Say what to migrate"),
        "{}",
        out.error
    );
    let nothing = |_: &Task| {
        let mut p = plan();
        (p["groups"], p["shared"]["files"]) = (json!([]), json!([]));
        says(p)
    };
    let (out, fake) = run("migrate", "x".into(), nothing).await;
    assert_eq!(
        (out.result["note"].as_str(), fake.seen().len()),
        (Some("Nothing in this project needs this change."), 1)
    );
}

fn research(t: &Task) -> Play {
    let claim = |c: &str| json!({"claim": c, "source": "https://a.example/x", "quote": "q", "date": "2026-01-01"});
    match &*t.label {
        "split" => says(
            json!({"parts": [{"name": "p1", "find_out": "f", "where": "w"}, {"name": "p2", "find_out": "f", "where": "w"}, {"name": "p3", "find_out": "f", "where": "w"}]}),
        ),
        "p1" => says(json!({"claims": [claim("good one"), claim("bad one")], "not_found": ["n"]})),
        "p2" => says(json!({"claims": [claim("nobody looked")], "not_found": []})),
        "p3" => Play::fails("x"),
        "check p1" => says(
            json!({"verdicts": [{"number": 0, "verdict": "confirmed", "why": "y"}, {"number": 1, "verdict": "wrong", "why": "y"}]}),
        ),
        "check p2" => Play::fails("x"),
        "write the answer" => Play::says("# The answer"),
        other => panic!("{other}"),
    }
}

#[tokio::test]
async fn research_uses_only_what_was_checked() {
    let (out, fake) = run("research", "why?".into(), research).await;
    assert_eq!((&*out.error, &out.result), ("", &json!("# The answer")));
    let seen = fake.seen();
    let write = seen.iter().find(|t| t.label == "write the answer").unwrap();
    assert!(write.prompt.contains("\"claim\": \"good one\""));
    assert!(write.prompt.contains("\"verdict\": \"unclear\""));
    assert!(write.prompt.contains("do not use it: [\"bad one\"]"));
    assert!(
        write.prompt.contains("Not found: [\"n\",\"p3\"]"),
        "{}",
        write.prompt
    );

    let silent = |t: &Task| match &*t.label {
        "write the answer" => Play::fails("x"),
        _ => research(t),
    };
    let (out, _) = run("research", "why?".into(), silent).await;
    assert_eq!(out.result["claims"].as_array().unwrap().len(), 2);
    let empty = |t: &Task| match &*t.label {
        "split" => research(t),
        _ => says(json!({"claims": [], "not_found": ["x"]})),
    };
    let (out, _) = run("research", "why?".into(), empty).await;
    assert_eq!(
        out.result["answer"],
        "No claim could be backed by a source."
    );
    let (out, _) = run("research", Value::Null, research).await;
    assert!(out.error.contains("Ask a question"), "{}", out.error);
}

/// None of them grows without limit, and all their options and schemas are right.
#[tokio::test]
async fn previews_of_all() {
    let dir = tempfile::tempdir().unwrap();
    let (flow, _) = flow(dir.path(), |_| Play::says(""));
    for (name, args, least, most) in [
        ("review", None, 5, 31),
        ("migrate", Some("a to b"), 5, 15),
        ("research", Some("why?"), 4, 12),
    ] {
        let script = flow.library.find(name).unwrap().script;
        let p = flow
            .preview(&script, args.map(Value::from), None)
            .await
            .unwrap();
        println!("{name}: {}", p.agents_text());
        assert_eq!((p.open_ended, &p.unsure), (false, &None), "{name}");
        assert!(
            p.agents.least >= least && p.agents.most <= most,
            "{name}: {}",
            p.agents
        );
        // Every phase that is announced exists, and no other.
        for s in &p.stages {
            assert!(
                s.agents.most > 0 && !s.detail.is_empty(),
                "{name}: {}",
                s.title
            );
        }
    }
}
