//! Long conversations: what the model still knows after any number of summaries, and what a user can set about them.

mod common;

use common::*;
use rw_core::*;
use rw_engine::Models;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const DONE: RunState = RunState::Done { passed: None };

fn is_summary(r: &Request) -> bool {
    r.system.contains("handover notes")
}

fn text(messages: &[Message]) -> String {
    messages
        .iter()
        .map(|m| match m {
            Message::User { text } | Message::Assistant { text, .. } => text.as_str(),
            Message::Tool { output, .. } => output,
            Message::Files { .. } => "",
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Every reply writes a file of 2000 bytes, until ten are done for the last thing the user said.
fn writer() -> Arc<FakeModel> {
    let n = AtomicUsize::new(0);
    FakeModel::new(move |r| {
        if is_summary(r) {
            return Act::Say("SUMMARY of the work.");
        }
        match n.fetch_add(1, Ordering::SeqCst) {
            n if n % 11 == 10 => Act::Say("Done."),
            n => Act::Call(vec![write(&format!("f{n}"), &"w".repeat(2000))]),
        }
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn every_instruction_survives_dozens_of_summaries() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = writer();
    let mut o = opts(dir.path());
    o.context_tokens = 12_000;
    let mut ui = Ui::start(&files, &model, o.clone()).await;
    let rules: Vec<String> = [
        "Build a shop. Prices are in øre, never floats.",
        "Use tabs.\nNever touch legacy/.",
        "The port is 8123, not 8080.",
        "Take back the tabs: four spaces.",
        "Name the binary `kiosk-7`.",
        "Error messages in Danish: \"Prøv igen\".",
    ]
    .map(String::from)
    .to_vec();
    let mut at = ROOT;
    let mut half = ROOT;
    for round in 0..18 {
        let said = match rules.get(round / 3).filter(|_| round % 3 == 0) {
            Some(rule) => rule.clone(),
            None => format!("Carry on, part {round}."),
        };
        let (state, end) = ui.turn(at, &said).await;
        assert_eq!(state, DONE, "{}", ui.errors());
        at = end.id;
        if round == 7 {
            half = at;
        }
    }
    let compacted = |ui: &Ui| {
        let all = ui
            .log
            .iter()
            .filter(|e| matches!(e, Event::Compacted { .. }));
        all.count()
    };
    assert!(compacted(&ui) >= 12, "{}", compacted(&ui));
    {
        let seen = model.seen.lock().unwrap();
        let normal: Vec<_> = seen
            .iter()
            .filter(|s| !s.0.contains("handover notes"))
            .collect();
        assert!(normal.len() > 190);
        let mut known = 0;
        for (system, messages) in normal {
            let all = text(messages);
            // Whatever was said once is there from then on, word for word and in order.
            while rules.get(known).is_some_and(|r| all.contains(r.as_str())) {
                known += 1;
            }
            let places: Vec<_> = rules[..known]
                .iter()
                .map(|r| all.find(r.as_str()))
                .collect();
            assert!(
                places.iter().all(Option::is_some) && places.is_sorted(),
                "{places:?}\n{all}"
            );
            let size = system.len() + serde_json::to_string(messages).unwrap().len();
            assert!(size < 12_000 * 4, "{size} bytes");
        }
        assert_eq!(known, rules.len());
    }
    // A branch from the middle knows what was said up to there, and nothing of what came later.
    ui.turn(half, "Something else.").await;
    let last = |model: &FakeModel| text(&model.seen.lock().unwrap().last().unwrap().1);
    let all = last(&model);
    assert!(all.contains(&rules[2]) && !all.contains(&rules[3]) && !all.contains("part 10"));
    ui.quit().await;

    // And the same after a restart, without another summary.
    let before = model.seen.lock().unwrap().len();
    let mut ui = Ui::start(&files, &model, o).await;
    ui.prompt(at, "One more thing.").await;
    ui.until(|e| matches!(e, Event::Context { .. })).await;
    let seen = model.seen.lock().unwrap().clone();
    assert!(!seen[before].0.contains("handover notes"));
    let all = text(&seen[before].1);
    assert!(rules.iter().all(|r| all.contains(r.as_str())) && all.contains("SUMMARY"));
}

#[tokio::test]
async fn turned_off_nothing_goes_and_the_run_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = writer();
    let mut o = opts(dir.path());
    o.context_tokens = 6_000;
    o.compaction.auto = false;
    let mut ui = Ui::start(&files, &model, o).await;
    let (state, end) = ui.turn(ROOT, "go").await;
    assert_eq!(state, RunState::Failed);
    let said = ui.errors();
    assert!(
        said.contains("no longer fits") && said.contains("of 6000") && said.contains("/compact"),
        "{said}"
    );
    {
        let seen = model.seen.lock().unwrap();
        assert!(seen.iter().all(|s| !s.0.contains("handover notes")));
        assert_eq!(seen.last().unwrap().1.len(), 2 * seen.len() - 1);
    }
    // By hand it still works, and then there is room again.
    ui.send(Command::Compact { at: end.id }).await;
    assert_eq!(ui.ended().await, DONE);
    ui.prompt(end.id, "go on").await;
    ui.until(|e| matches!(e, Event::Context { .. })).await;
}

struct Others(Mutex<Vec<String>>, Arc<FakeModel>);

impl Models for Others {
    fn connect(&self, model: Option<&str>, _: Option<&str>) -> anyhow::Result<Arc<dyn Provider>> {
        let name = model.unwrap_or("");
        anyhow::ensure!(name != "gone", "no such model");
        self.0.lock().unwrap().push(name.into());
        Ok(self.1.clone())
    }
}

#[tokio::test]
async fn another_model_can_write_the_summaries_and_is_told_what_to_keep() {
    for (name, small_works) in [("small", true), ("small", false), ("gone", false)] {
        let dir = tempfile::tempdir().unwrap();
        let files = FakeFiles::new(&[]);
        let model = writer();
        let small = FakeModel::new(move |_| match small_works {
            true => Act::Say("SMALL SUMMARY"),
            false => Act::Fail("too busy"),
        });
        let mut o = opts(dir.path());
        o.context_tokens = 8_000;
        o.compaction.model = Some(name.into());
        o.compaction.keep = "every port number".into();
        o.models = Some(Arc::new(Others(Mutex::default(), small.clone())));
        let mut ui = Ui::start(&files, &model, o).await;
        assert_eq!(ui.turn(ROOT, "go").await.0, DONE);
        let own = |m: &FakeModel| {
            let seen = m.seen.lock().unwrap();
            seen.iter()
                .filter(|s| s.0.contains("handover notes"))
                .count()
        };
        let notices = ui
            .log
            .iter()
            .filter(|e| matches!(e, Event::Notice { .. }))
            .count();
        assert_eq!(
            (own(&model) == 0, notices == 0),
            (small_works, small_works),
            "{name}"
        );
        assert_eq!(ui.errors(), "");
        let writer = if small_works { &small } else { &model };
        let seen = writer.seen.lock().unwrap();
        let note = seen
            .iter()
            .find(|s| s.0.contains("handover notes"))
            .unwrap();
        assert!(
            note.0
                .ends_with("above all, in as many words as it takes:\nevery port number"),
            "{}",
            note.0
        );
    }
}

#[tokio::test]
async fn compact_by_hand_takes_a_wish_even_when_there_is_a_summary() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = writer();
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    let (_, end) = ui.turn(ROOT, "go").await;
    let act = |args: &str| Command::Action {
        at: end.id,
        name: "compact".into(),
        args: args.into(),
    };
    for (args, asked) in [("", 1), ("", 1), ("the names of the tests", 2)] {
        ui.send(act(args)).await;
        assert_eq!(ui.ended().await, DONE);
        let seen = model.seen.lock().unwrap();
        let notes: Vec<_> = seen
            .iter()
            .filter(|s| s.0.contains("handover notes"))
            .collect();
        assert_eq!(notes.len(), asked);
        assert!(notes.last().unwrap().0.ends_with(args));
    }
}

#[tokio::test]
async fn room_is_made_when_the_user_wants_it_and_by_real_numbers() {
    // The guess is that this conversation has about 7,000 tokens.
    for (at, real, compacts) in [(100, 10, false), (40, 10, true), (100, 9_500, true)] {
        let dir = tempfile::tempdir().unwrap();
        let files = FakeFiles::new(&[]);
        let model = FakeModel::new(move |r| match last_user(r) {
            _ if is_summary(r) => Act::Say("SUMMARY"),
            "work" if results(r).len() < 8 => Act::Call(vec![write(
                &format!("f{}", results(r).len()),
                &"w".repeat(2000),
            )]),
            _ => Act::Used("Done.", real),
        });
        let mut o = opts(dir.path());
        o.context_tokens = 9_000;
        o.compaction.at_percent = at;
        let mut ui = Ui::start(&files, &model, o).await;
        let (_, end) = ui.turn(ROOT, "work").await;
        ui.turn(end.id, "more").await;
        let done = ui.log.iter().any(|e| matches!(e, Event::Compacted { .. }));
        assert_eq!(done, compacts, "at {at} percent, {real} tokens");
    }
    let mut o = opts(std::path::Path::new("/nowhere"));
    o.compaction.at_percent = 5;
    let e = rw_engine::start(FakeFiles::new(&[]), writer(), o).unwrap_err();
    assert!(e.to_string().contains("at_percent"));
}
