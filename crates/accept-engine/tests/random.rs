//! Random people talking to a random model on unreliable files. The checker judges every event.
//!
//! `RW_SEED=7 cargo test -p rw-accept-engine --test random` repeats one seed, `RW_SEEDS=5000` runs more of them.
//! Scripts depend only on the seed and the conversation, but tasks still race, so repeat a seed a few times.

use rw_accept_engine::*;
use rw_core::*;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

const PATHS: &[&str] = &["a.txt", "b.txt", "dir/c.txt", "dir/ü.txt"];

fn command(rng: &mut Rng) -> String {
    let mut out = vec![];
    for _ in 0..=rng.below(4) {
        let p = *rng.pick(PATHS);
        let tag = rng.below(1000);
        out.push(match rng.below(24) {
            0..6 => format!("echo {tag} > {p}"),
            6..11 => format!("echo {tag} >> {p}"),
            11..14 => format!("rm {p}"),
            14..16 => format!("cat {p}"),
            16 => format!("exit {}", rng.below(3)),
            17..20 => format!("sleep {}", rng.below(8)),
            20 => "flood 300".into(),
            21 => "hang".into(),
            22 => "broken".into(),
            _ => "timeout".into(),
        });
    }
    out.join("; ")
}

fn call(rng: &mut Rng) -> Act {
    let p = *rng.pick(PATHS);
    let tag = rng.below(1000);
    match rng.below(26) {
        0..5 => Act::Call(
            "write",
            json!({"path": p, "content": format!("one\n{tag}\n")}),
        ),
        5..8 => Act::Call(
            "edit",
            json!({"path": p, "old": "one", "new": format!("one {tag}"), "replace_all": rng.percent(30)}),
        ),
        8..15 => Act::Call("bash", json!({"command": command(rng)})),
        15 => Act::Call("bash", json!({"command": command(rng), "network": true})),
        16..18 => Act::Call("read", json!({"path": p})),
        18 => Act::Call("grep", json!({"pattern": "one"})),
        19 => Act::Call("glob", json!({"pattern": "*.txt"})),
        20 => Act::Call("ls", json!({})),
        21 => Act::Call("make_coffee", json!({"sugar": tag})),
        22 => Act::Call(
            "write",
            Value::String(format!("{{\"path\": \"{p}\", \"conte")),
        ),
        23 => Act::Call(
            rng.pick(&["read", "write", "edit", "bash"]),
            rng.pick(&[
                Value::Null,
                json!([]),
                json!({}),
                json!({"path": 5, "command": {}}),
            ])
            .clone(),
        ),
        24 => Act::Call(
            "write",
            json!({"path": *rng.pick(&["../evil", "/evil", "dir/../../evil", ""]), "content": "x"}),
        ),
        _ => Act::Call("edit", json!({"path": p, "old": "nowhere", "new": "x"})),
    }
}

fn reply(seed: u64, s: &Seen) -> Vec<Act> {
    let mut rng = Rng::new((seed, s.lane, serde_json::to_string(&s.messages).unwrap()));
    let mut acts = vec![];
    if rng.percent(30) {
        acts.push(Act::Sleep(rng.below(12)));
    }
    if rng.percent(3) {
        acts.push(Act::Think("hmm".into()));
    }
    for _ in 0..rng.below(4) {
        acts.push(Act::text(*rng.pick(&[
            "Sure. ",
            "é",
            "🦀",
            "\n",
            " ",
            "",
            "let me see ",
        ])));
    }
    match rng.below(100) {
        0..6 => return [acts, vec![Act::Fail("the stream broke")]].concat(),
        6..8 => return [acts, vec![Act::Hang]].concat(),
        8..10 => acts.insert(0, Act::Wait),
        10..13 => return vec![],
        13..18 => acts.push(Act::Truncated),
        18..20 => acts.push(Act::Opaque(json!({"sig": rng.below(99)}))),
        _ => {}
    }
    if rng.percent(75u64.saturating_sub(12 * s.turn() as u64)) {
        for _ in 0..=rng.below(4) {
            acts.push(call(&mut rng));
        }
    }
    acts
}

#[derive(Default)]
struct Sent {
    prompts: usize,
    lanes: usize,
    /// Runs without a prompt.
    solos: usize,
    /// Commands that must be answered with a reply or an error that names no run.
    questions: usize,
    /// Messages passed into a run, or to be sent when it ends.
    handed: Vec<String>,
}

fn random_command(rng: &mut Rng, r: &Rig, sent: &mut Sent) -> Command {
    let n = r.check.tree.steps.len() as u64;
    let valid = !rng.percent(12);
    let step = if valid {
        // Prefer recent steps, or the tree stays flat.
        (if rng.percent(60) {
            n - 1 - rng.below(n.min(4))
        } else {
            rng.below(n)
        }) as u32
    } else {
        *rng.pick(&[n as u32 + 1000, u32::MAX])
    };
    let run = if valid {
        rng.below(r.check.runs.len() as u64 + 1) as u32 + 1
    } else {
        9999
    };
    let ask = r.check.asks.last().map_or(rng.below(5) as u32, |a| a.id);
    let text = format!("do {}", rng.below(1 << 40));
    match rng.below(125) {
        100..108 => {
            sent.handed.push(text.clone());
            match rng.percent(50) {
                true => Command::Steer { run, text },
                false => Command::Queue { run, text },
            }
        }
        108..112 => {
            match valid {
                true => sent.solos += 1,
                false => sent.questions += 1,
            }
            Command::Shell {
                at: step,
                line: command(rng),
            }
        }
        112..114 => {
            match valid {
                true => sent.solos += 1,
                false => sent.questions += 1,
            }
            match rng.percent(50) {
                true => Command::Compact { at: step },
                false => Command::Bisect {
                    at: step,
                    line: "test -f b.txt".into(),
                },
            }
        }
        114..118 => Command::RetryNow { run },
        118..120 => {
            sent.questions += 1;
            Command::Check {
                step,
                line: "test -f b.txt".into(),
            }
        }
        120..122 => Command::AutoCheck {
            line: rng.percent(50).then(|| "grep -q one a.txt".into()),
        },
        122..124 => {
            sent.questions += 1;
            Command::Action {
                at: step,
                name: rng
                    .pick(&["cost", "permissions", "nothing-like-that"])
                    .to_string(),
                args: String::new(),
            }
        }
        124 => {
            sent.questions += 1;
            Command::SetModel {
                model: Some("other".into()),
                effort: None,
            }
        }
        0..34 => {
            // Without words it carries on from a step that waits for the model, and is an error elsewhere.
            let blank = rng.percent(10);
            let open = r.check.tree.get(step).is_some_and(|s| {
                matches!(
                    s.messages.last(),
                    Some(Message::User { .. } | Message::Tool { .. })
                )
            });
            if valid && (!blank || open) {
                sent.prompts += 1
            } else {
                sent.questions += 1
            }
            Command::Prompt {
                at: step,
                text: if blank { " ".into() } else { text },
            }
        }
        34..46 => {
            let lanes = 1 + rng.below(4) as u32;
            if valid {
                sent.lanes += lanes as usize
            } else {
                sent.questions += 1
            }
            let check = rng.percent(75).then(|| {
                rng.pick(&[
                    "true",
                    "exit 1",
                    "test -f b.txt",
                    "grep -q one a.txt",
                    "echo junk > b.txt",
                    "hang",
                    "broken",
                    "timeout",
                ])
                .to_string()
            });
            Command::Race {
                at: step,
                text,
                lanes,
                check,
            }
        }
        46..58 => Command::Cancel { run },
        58..74 => Command::Answer {
            id: ask,
            yes: rng.percent(50),
        },
        74..100 => {
            sent.questions += 1;
            match rng.below(4) {
                0 => Command::Diff {
                    step,
                    whole: rng.percent(50),
                },
                1 => Command::PlanApply { step },
                2 => Command::Apply { step },
                _ => Command::Unapply {
                    id: format!("backup-{}", rng.below(4)),
                },
            }
        }
        _ => unreachable!(),
    }
}

async fn act(rng: &mut Rng, r: &mut Rig, moves: u64) {
    let (replies, runs) = (r.check.replies, r.check.runs.len());
    let mut sent = Sent::default();
    for _ in 0..moves {
        let c = random_command(rng, r, &mut sent);
        r.send(c).await;
        match rng.below(10) {
            // A burst, or a reader that looks away.
            0..4 => {}
            4 => tokio::time::sleep(Duration::from_millis(rng.below(15))).await,
            _ => drop(r.for_ms(rng.below(12)).await),
        }
    }
    // Only the user can end a hanging model, and only an answer ends a question.
    let started = runs + sent.prompts + sent.lanes + sent.solos;
    let mut handed = vec![];
    for round in 0.. {
        r.for_ms(20).await;
        handed = sent.handed.iter().map(|t| arrived(&r.check, t)).collect();
        if r.check.idle()
            && handed.iter().all(Option::is_some)
            && r.check.runs.len() >= started
            && r.check.replies - replies >= sent.questions
        {
            break;
        }
        if round > 1500 {
            r.check.fail(&format!(
                "not idle: {} of {started} runs started, {} of {} answers, {handed:?} of {:?} arrived",
                r.check.runs.len(),
                r.check.replies - replies,
                sent.questions,
                sent.handed
            ));
        }
        for a in r.check.asks.clone() {
            r.send(Command::Answer {
                id: a.id,
                yes: round % 2 == 0,
            })
            .await;
        }
        if round > 3 {
            for run in r
                .check
                .runs
                .iter()
                .filter(|r| !checker::is_final(r.1.state))
                .map(|r| *r.0)
                .collect::<Vec<_>>()
            {
                r.send(Command::Cancel { run }).await;
            }
        }
    }
    let handed = handed.iter().flatten();
    let own_runs = handed.filter(|own| **own).count();
    let expected = started + own_runs;
    if r.check.runs.len() != expected {
        r.check.fail(&format!(
            "{} runs instead of {expected}",
            r.check.runs.len()
        ));
    }
}

/// Nothing the user typed is lost: it is in the conversation, or an error repeats it. None when it is nowhere yet, else
/// whether it started a run of its own.
fn arrived(check: &Checker, text: &str) -> Option<bool> {
    let mut steps = check.tree.steps.iter();
    let step =
        steps.find(|s| matches!(s.messages.first(), Some(Message::User { text: t }) if t == text));
    match step {
        Some(s) => Some(check.runs.get(&s.run).is_some_and(|run| run.from == s.id)),
        None => check
            .errors
            .iter()
            .any(|e| e.1.contains(text))
            .then_some(false),
    }
}

async fn session(seed: u64) -> (usize, usize) {
    let mut rng = Rng::new(("people", seed));
    let files = rig::base_files();
    let broken = rng.percent(35);
    if broken {
        files.set_faults(
            seed,
            Faults {
                begin: 4,
                read: 5,
                write: 8,
                exec: 8,
                commit: 4,
                abandon: 10,
            },
        );
    }
    let small = rng.percent(20);
    let max_turns = 2 + rng.below(8) as u32;
    let mut r = Rig::with(files, Model::new(move |s| reply(seed, s)), |o| {
        o.max_turns = max_turns;
        if small {
            o.context_tokens = 2500;
        }
    })
    .await;
    let mut events = 0;
    for _ in 0..1 + rng.below(3) {
        let moves = 4 + rng.below(22);
        act(&mut rng, &mut r, moves).await;

        let bytes = std::fs::read(r.session()).unwrap();
        let tree = r.check.tree.clone();
        let copy = r.dir.path().join("cut.jsonl");
        for n in 0..25 {
            let cut = if n == 0 {
                bytes.len()
            } else {
                rng.below(bytes.len() as u64 + 1) as usize
            };
            std::fs::write(&copy, &bytes[..cut]).unwrap();
            if let Ok(t) = rw_engine::load_tree(&copy) {
                rig::same_tree(
                    &t,
                    &Tree {
                        steps: tree.steps[..t.steps.len()].to_vec(),
                    },
                );
                assert!(n > 0 || t.steps.len() == tree.steps.len());
            }
        }

        // Quit, sometimes in the middle of things, lose the end of the file, and come back.
        let busy = rng.percent(50);
        if busy {
            let mut ignored = Sent::default();
            for _ in 0..5 {
                let c = random_command(&mut rng, &r, &mut ignored);
                r.send(c).await;
                r.for_ms(rng.below(6)).await;
            }
        }
        let (files, model, opts, dir) = (
            r.files.clone(),
            r.model.clone(),
            r.opts.clone(),
            r.dir.clone(),
        );
        let check = r.quit().await;
        events += check.events;
        if !broken {
            assert_eq!(
                files.open_layers(),
                Vec::<u32>::new(),
                "layers left open after Quit"
            );
        }
        if rng.percent(60) {
            let bytes = std::fs::read(&opts.session_file).unwrap();
            let cut = bytes.len() - rng.below(bytes.len() as u64 / 2) as usize;
            // Always keep the root, or the new one gets a new time.
            let cut = cut.max(bytes.iter().position(|b| *b == b'\n').unwrap() + 1);
            std::fs::write(&opts.session_file, &bytes[..cut]).unwrap();
        }
        r = Rig::open(files, model, opts, dir).await;
        rig::same_tree(
            &r.check.tree,
            &Tree {
                steps: check.tree.steps[..r.check.tree.steps.len()].to_vec(),
            },
        );
    }
    let steps = r.quit().await.tree.steps.len();
    (steps, events)
}

fn number(name: &str) -> Option<u64> {
    std::env::var(name)
        .ok()
        .map(|s| s.parse().expect("a number"))
}

#[test]
fn random_sessions_keep_every_promise() {
    let (first, count) = match number("RW_SEED") {
        Some(s) => (s, 1),
        None => (
            number("RW_FIRST").unwrap_or(0),
            number("RW_SEEDS").unwrap_or(120),
        ),
    };
    let next = Arc::new(std::sync::atomic::AtomicU64::new(first));
    let threads: Vec<_> = (0..6.min(count))
        .map(|_| {
            let next = next.clone();
            std::thread::spawn(move || {
                let mut out = (vec![], 0, 0);
                loop {
                    let seed = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if seed >= first + count {
                        return out;
                    }
                    let mut rt = if seed % 2 == 0 {
                        tokio::runtime::Builder::new_current_thread()
                    } else {
                        tokio::runtime::Builder::new_multi_thread()
                    };
                    let rt = rt.worker_threads(2).enable_all().build().unwrap();
                    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        rt.block_on(session(seed))
                    })) {
                        Ok((steps, events)) => {
                            out.1 += steps;
                            out.2 += events;
                        }
                        Err(e) => {
                            let why = e
                                .downcast_ref::<String>()
                                .cloned()
                                .unwrap_or_else(|| "?".into());
                            out.0
                                .push((seed, why.lines().next().unwrap_or_default().to_string()));
                        }
                    }
                }
            })
        })
        .collect();
    let (mut bad, mut steps, mut events) = (vec![], 0, 0);
    for t in threads {
        let (b, s, e) = t.join().unwrap();
        bad.extend(b);
        steps += s;
        events += e;
    }
    bad.sort();
    println!("{count} seeds, {steps} steps, {events} events");
    assert!(
        bad.is_empty(),
        "{} of {count} seeds fail:\n{}",
        bad.len(),
        bad.iter()
            .map(|(s, w)| format!("  seed {s}: {w}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}
