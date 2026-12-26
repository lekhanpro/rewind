//! Whole workflows with pretended agents.

use rw_core::CancellationToken;
use rw_flow::fake::{Fake, Play};
use rw_flow::*;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

struct World {
    flow: Flow,
    fake: Arc<Fake>,
    _dir: tempfile::TempDir,
}

fn world(fake: Fake) -> World {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let fake = Arc::new(fake);
    let limits = Limits {
        share: Duration::ZERO,
        at_once: 4,
        ..Limits::default()
    };
    World {
        flow: Flow {
            agents: fake.clone(),
            library: Arc::new(Library::new(
                &project,
                &dir.path().join("home"),
                &dir.path().join("config"),
            )),
            folder: dir.path().join("runs"),
            limits,
        },
        fake,
        _dir: dir,
    }
}

fn script(body: &str) -> Script {
    let head = "export const meta = { name: 't', description: 'd', phases: [{ title: 'One' }] }\n";
    Script::parse("t.js", &format!("{head}{body}")).unwrap()
}

impl World {
    fn start(&self, body: &str) -> Running {
        let start = Start {
            base: "0".into(),
            ..Start::default()
        };
        self.flow
            .start(&script(body), start, CancellationToken::new())
            .unwrap()
    }

    async fn run(&self, body: &str) -> Arc<Outcome> {
        self.start(body).outcome().await.unwrap()
    }

    async fn again(&self, id: &str, body: Option<&str>) -> Arc<Outcome> {
        let again = Again {
            script: body.map(script),
            ..Again::default()
        };
        let mut running = self
            .flow
            .resume(id, again, CancellationToken::new())
            .unwrap();
        running.outcome().await.unwrap()
    }

    /// First lines of the prompts, from the `from`-th on.
    fn asked(&self, from: usize) -> Vec<String> {
        let seen = self.fake.seen();
        seen[from..]
            .iter()
            .map(|t| t.prompt.lines().next().unwrap().to_string())
            .collect()
    }
}

fn first(task: &Task) -> &str {
    task.prompt.lines().next().unwrap()
}

/// Answers with the first line of the prompt in capitals.
fn echo() -> Fake {
    Fake::new(|t, _| Play::says(first(t).to_uppercase()))
}

fn events(running: &mut Running) -> Vec<FlowEvent> {
    std::iter::from_fn(|| running.events.try_recv().ok()).collect()
}

#[tokio::test]
async fn runs_and_tells_what_happens() {
    let w = world(echo());
    let mut r = w.start("phase('One')\nconst a = await agent('a', { label: 'first', model: 'm', effort: 'low', agentType: 'k', stallMs: 1 })\nlog('hello')\nreturn { a }");
    let out = r.outcome().await.unwrap();
    assert_eq!(
        (out.how, &out.result, out.done),
        (How::Done, &json!({"a": "A"}), 1)
    );
    assert_eq!(out.usage.output, 10);
    let task = &w.fake.seen()[0];
    assert_eq!(
        (
            &*task.base,
            task.model.as_deref(),
            task.effort.as_deref(),
            task.kind.as_deref()
        ),
        ("0", Some("m"), Some("low"), Some("k"))
    );
    assert!(task.prompt.contains("goes to the script that started you"));
    let events = events(&mut r);
    assert!(
        matches!(&events[0], FlowEvent::Started { name, phases, again: false, .. } if name == "t" && phases.len() == 1)
    );
    assert!(matches!(&events[1], FlowEvent::Phase { title, .. } if title == "One"));
    assert!(
        matches!(&events[2], FlowEvent::Agent { agent: 1, label, phase: Some(p), .. } if label == "first" && p == "One")
    );
    assert!(matches!(
        events.last(),
        Some(FlowEvent::Ended { how: How::Done, .. })
    ));
    let has = |f: &dyn Fn(&FlowEvent) -> bool| events.iter().any(f);
    assert!(has(&|e| matches!(
        e,
        FlowEvent::AgentDoes {
            act: Act::Began,
            ..
        }
    )));
    assert!(has(
        &|e| matches!(e, FlowEvent::AgentEnded { how: How::Done, text, .. } if text == "A")
    ));
    assert!(has(
        &|e| matches!(e, FlowEvent::Log { text, .. } if text.contains("`stallMs`"))
    ));
    // For the interface in another process.
    let text = serde_json::to_string(&events).unwrap();
    assert_eq!(
        serde_json::from_str::<Vec<FlowEvent>>(&text).unwrap(),
        events
    );
    assert!(
        out.report()
            .contains("The workflow `t` is done.\n1 agent answered")
    );
}

#[tokio::test]
async fn never_more_at_once_than_allowed() {
    let w = world(Fake::new(|_, _| Play::says("x").takes(20)));
    let out = w.run("return (await parallel(Array.from({ length: 30 }, (_, i) => () => agent('n' + i)))).length").await;
    assert_eq!((&out.result, w.fake.most()), (&json!(30), 4));
}

#[tokio::test]
async fn a_pipeline_does_not_wait_for_slow_items() {
    let w = world(Fake::new(|t, _| {
        Play::says("x").takes(if first(t) == "slow 1" { 300 } else { 5 })
    }));
    w.run("return await pipeline(['slow', 'a', 'b'], x => agent(x + ' 1'), (_, x) => agent(x + ' 2'))").await;
    assert_eq!(w.asked(5), ["slow 2"]);
}

#[tokio::test]
async fn alike_agents_wait_for_the_first_answer() {
    let mut w = world(Fake::new(|_, _| Play::says("{}").takes(200)));
    w.flow.limits.share = Duration::from_secs(5);
    let mut r = w.start("return await parallel([() => agent('a'), () => agent('b'), () => agent('c'), () => agent('d', { model: 'other' })])");
    r.outcome().await.unwrap();
    let order: Vec<_> = events(&mut r)
        .into_iter()
        .filter_map(|e| match e {
            FlowEvent::AgentStarted { agent, .. } => Some(format!("start {agent}")),
            FlowEvent::AgentDoes {
                agent,
                act: Act::Began,
            } => Some(format!("began {agent}")),
            _ => None,
        })
        .take(4)
        .collect();
    assert_eq!(order[..2], ["start 1", "start 4"]);
    assert!(order[2].starts_with("began"), "{order:?}");
    // One that never says it has begun does not hold up the others for longer than this.
    let mut w = world(Fake::new(|_, _| Play::says("x").takes(400)));
    w.flow.limits.share = Duration::from_millis(30);
    let began = Instant::now();
    w.run("return await parallel([() => agent('a'), () => agent('b')])")
        .await;
    assert!(began.elapsed() < Duration::from_millis(700));
}

#[tokio::test]
async fn answers_that_do_not_fit_are_asked_for_once_more() {
    const BODY: &str = "return await agent('n', { schema: { type: 'object', required: ['n'], properties: { n: { type: 'integer' } } } })";
    let w = world(Fake::new(|t, files| match &t.continues {
        None => Play::says("I think {\"n\": \"4\"}").writes("a", "1"),
        Some(_) => {
            assert_eq!(files.len(), 1);
            Play::says("```json\n{\"n\": 4}\n```").writes("b", "2")
        }
    }));
    let out = w.run(BODY).await;
    assert_eq!(
        (&out.result, out.usage.output, out.done),
        (&json!({"n": 4}), 20, 1)
    );
    // Both rounds count.
    assert_eq!(out.changes.len(), 2);
    let seen = w.fake.seen();
    assert!(seen[0].prompt.contains(r#""required":["n"]"#));
    assert_eq!(seen[1].continues.as_deref(), Some("w1"));
    assert!(
        seen[1]
            .prompt
            .starts_with("Your last reply could not be used: /n: "),
        "{}",
        seen[1].prompt
    );

    let w = world(Fake::new(|_, _| Play::says("no")));
    let out = w.run(BODY).await;
    assert_eq!((out.how, w.fake.seen().len()), (How::Failed, 2));
    assert!(
        out.error.starts_with(
            "t.js:2: the answer did not fit the schema, also when asked again: there was no JSON"
        ),
        "{}",
        out.error
    );
}

#[tokio::test]
async fn failed_agents_are_null_and_named() {
    let w = world(Fake::new(|t, _| match first(t) {
        "bad" => Play::fails("not signed in"),
        p => Play::says(p),
    }));
    let out = w
        .run("return [await agent('bad', { label: 'B' }), await agent('good')]")
        .await;
    assert_eq!((&out.result, out.done), (&json!([null, "good"]), 1));
    assert_eq!(
        out.failures,
        [("B".to_string(), "not signed in".to_string())]
    );
    assert!(out.report().contains("- B: not signed in"));
}

#[tokio::test]
async fn gives_up_when_nothing_works() {
    let w = world(Fake::new(|_, _| Play::fails("not signed in").takes(2)));
    let out = w
        .run("return await parallel(Array.from({ length: 200 }, (_, i) => () => agent('n' + i)))")
        .await;
    assert_eq!(out.how, How::Failed);
    assert!(
        out.error
            .contains("8 agents in a row failed for the same reason"),
        "{}",
        out.error
    );
    assert!(w.fake.seen().len() < 20);
}

#[tokio::test]
async fn the_budget_is_a_limit() {
    let w = world(Fake::new(|_, _| Play::says("x").uses(100)));
    let start = |budget| Start {
        budget: Some(budget),
        ..Start::default()
    };
    let loops = "let n = 0\nwhile (budget.remaining() > 50) { await agent('n' + n); n++ }\nreturn [n, budget.spent(), budget.total]";
    let mut r = w
        .flow
        .start(&script(loops), start(350), CancellationToken::new())
        .unwrap();
    assert_eq!(r.outcome().await.unwrap().result, json!([3, 300, 350]));

    let mut r = w
        .flow
        .start(
            &script("for (let i = 0; ; i++) await agent('m' + i)"),
            start(250),
            CancellationToken::new(),
        )
        .unwrap();
    let out = r.outcome().await.unwrap();
    assert_eq!(
        out.error.lines().next().unwrap(),
        "t.js:2: the budget of 250 output tokens is used up"
    );
    assert_eq!(out.done, 3);
    // With more of it the first three are not asked again.
    let before = w.fake.seen().len();
    let more = Again {
        budget: Some(450),
        ..Again::default()
    };
    let mut r = w
        .flow
        .resume(&out.id, more, CancellationToken::new())
        .unwrap();
    let out = r.outcome().await.unwrap();
    assert_eq!(
        (out.reused, out.done, out.saved.output, out.usage.output),
        (3, 5, 300, 200)
    );
    assert_eq!(w.asked(before), ["m3", "m4"]);

    // Those that were asked for at once and have to wait do not start any more.
    let mut r = w
        .flow
        .start(
            &script(
                "return await parallel(Array.from({ length: 20 }, (_, i) => () => agent('p' + i)))",
            ),
            start(250),
            CancellationToken::new(),
        )
        .unwrap();
    let out = r.outcome().await.unwrap();
    assert!(out.done >= 3 && out.done <= 7, "{}", out.done);
}

#[tokio::test]
async fn later_agents_see_what_earlier_ones_did() {
    let fake = Fake::new(|t, files| {
        let see = files
            .iter()
            .map(|(p, c)| format!("{}={c}", p.display()))
            .collect::<Vec<_>>()
            .join(" ");
        match first(t) {
            "write" => Play::says(see)
                .writes("a", "1")
                .writes("new", "n")
                .deletes("old"),
            "more" => Play::says(see).writes("a", "2").deletes("new"),
            _ => Play::says(see),
        }
    });
    let w = world(fake.with_files("0", &[("a", "0"), ("old", "o")]));
    let out = w
        .run("return [await agent('write'), await agent('more'), await agent('look')]")
        .await;
    assert_eq!(out.result, json!(["a=0 old=o", "a=1 new=n", "a=2"]));
    assert!(out.conflicts.is_empty());
    let files = w.fake.files("0", &out.files);
    assert_eq!(
        files.into_iter().collect::<Vec<_>>(),
        [("a".into(), "2".to_string())]
    );
    assert_eq!(out.changes.len(), 2);
}

#[tokio::test]
async fn conflicts_are_named_and_the_first_version_stays() {
    let w = world(
        Fake::new(|t, _| {
            let name = first(t);
            Play::says(name)
                .writes("both", name)
                .writes(name, name)
                .takes(if name == "fast" { 5 } else { 100 })
        })
        .with_files("0", &[("both", "0")]),
    );
    let mut r = w.start("return await parallel([() => agent('slow', { label: 'S' }), () => agent('fast', { label: 'F' })])");
    let out = r.outcome().await.unwrap();
    let c = &out.conflicts[..];
    assert_eq!(c.len(), 1);
    assert_eq!(
        (c[0].path.to_str(), &*c[0].kept, &*c[0].other, &*c[0].work),
        (Some("both"), "F", "S", "w1")
    );
    let files = w.fake.files("0", &out.files);
    let files: Vec<_> = files
        .iter()
        .map(|(p, c)| format!("{}={c}", p.display()))
        .collect();
    assert_eq!(files, ["both=fast", "fast=fast", "slow=slow"]);
    assert!(
        events(&mut r)
            .iter()
            .any(|e| matches!(e, FlowEvent::Conflict(_)))
    );
    assert!(
        out.report()
            .contains("- both: kept is that of `F`, left out that of `S`")
    );
}

#[tokio::test]
async fn branches_stay_apart_until_they_are_joined() {
    let fake = Fake::new(|t, files| {
        let see = files.values().cloned().collect::<Vec<_>>().join(" ");
        match first(t).split_once(' ') {
            Some(("write", what)) => Play::says(see).writes("a", what),
            _ => Play::says(see),
        }
    });
    let w = world(fake.with_files("0", &[("a", "0")]));
    let out = w
        .run(
            "await parallel(['x', 'y'].map(b => () => agent('write ' + b, { branch: b })))
const seen = [await agent('look', { branch: 'x' }), await agent('look')]
const joined = await join('y')
seen.push(await agent('look'))
return { seen, joined, none: await join('z').catch(e => e.message) }",
        )
        .await;
    assert_eq!(
        out.result,
        json!({"seen": ["x", "0", "y"], "joined": {"files": ["a"], "conflicts": []}, "none": "no agent has worked on the branch `z`"})
    );
    assert!(out.conflicts.is_empty());
    assert_eq!(out.aside.len(), 1);
    assert_eq!(out.aside[0].branch, "x");
    assert!(out.report().contains("The branch `x` was not joined"));
}

#[tokio::test]
async fn going_on_pays_for_nothing_twice() {
    // Eight items with two stages in odd order, stopped in the middle.
    let w = world(Fake::new(|t, _| {
        let n = first(t).bytes().map(u64::from).sum::<u64>() % 7;
        Play::says(first(t)).takes(5 + n * 8).writes(first(t), "1")
    }));
    const BODY: &str = "const r = await pipeline([1, 2, 3, 4, 5, 6, 7, 8], x => agent(`a${x}`), r => agent(r + '+'))\nreturn [r, await agent('last ' + r.length)]";
    let mut r = w.start(BODY);
    let mut done = 0;
    while done < 7 {
        if let Some(FlowEvent::AgentEnded { .. }) = r.events.recv().await {
            done += 1;
        }
    }
    r.controls.send(Control::Stop);
    let out = r.outcome().await.unwrap();
    assert_eq!(out.how, How::Stopped);
    assert!(out.report().contains(&format!("`resume: \"{}\"`", out.id)));
    let first_round = w.fake.seen().len();
    let out = w.again(&out.id, None).await;
    assert_eq!((out.how, out.done), (How::Done, 17));
    assert!(out.reused >= 7, "{}", out.reused);
    // Everything that was done once was not asked again, and all changes are there.
    assert_eq!(w.fake.seen().len() - first_round, 17 - out.reused as usize);
    assert_eq!(out.files.len(), 17);
    assert_eq!(out.usage.output, (17 - out.reused as u64) * 10);

    // Complete, so that a repetition asks nobody.
    let before = w.fake.seen().len();
    let whole = w.again(&out.id, None).await;
    assert_eq!((whole.reused, w.fake.seen().len()), (17, before));
    assert_eq!((&whole.result, &whole.files), (&out.result, &out.files));
}

#[tokio::test]
async fn an_edited_script_goes_on_from_the_edit() {
    let w = world(echo());
    let body = |b: &str| {
        format!(
            "const a = await agent('a')\nconst b = await agent('{b}')\nreturn [a, b, await agent('c'), await agent('d')]"
        )
    };
    let out = w.run(&body("b")).await;
    let out = w.again(&out.id, Some(&body("B2"))).await;
    assert_eq!(out.result, json!(["A", "B2", "C", "D"]));
    assert_eq!(
        (out.reused, w.asked(4)),
        (1, vec!["B2".into(), "c".into(), "d".into()])
    );
    // The edited script is kept.
    assert!(w.flow.script(&out.id).unwrap().source.contains("B2"));
    // A changed label or log costs nothing.
    let labelled = body("B2")
        .replace("agent('a')", "agent('a', { label: 'new' })")
        .replace("return", "log('x')\nreturn");
    assert_eq!(w.again(&out.id, Some(&labelled)).await.reused, 4);
    // Other input is like an edit.
    let again = Again {
        args: Some(json!(1)),
        ..Again::default()
    };
    let mut r = w
        .flow
        .resume(&out.id, again, CancellationToken::new())
        .unwrap();
    assert_eq!(r.outcome().await.unwrap().reused, 4);
}

#[tokio::test]
async fn failed_agents_are_asked_again_and_the_others_are_not() {
    let calls = Arc::new(AtomicU32::new(0));
    let count = calls.clone();
    let w = world(Fake::new(move |t, _| match first(t) {
        "b" if count.fetch_add(1, Ordering::Relaxed) == 0 => Play::fails("broken line"),
        p => Play::says(p).takes(10),
    }));
    let body = "return await pipeline(['a', 'b', 'c'], x => agent(x), r => r && agent(r + '2'))";
    let out = w.run(body).await;
    assert_eq!(out.result, json!(["a2", null, "c2"]));
    let out = w.again(&out.id, None).await;
    assert_eq!((&out.result, out.reused), (&json!(["a2", "b2", "c2"]), 4));
    assert_eq!(w.asked(5), ["b", "b2"]);
}

#[tokio::test]
async fn files_count_when_answers_are_used_again() {
    // `check` asks the same each time, but what it looks at has changed.
    let version = Arc::new(AtomicU32::new(0));
    let v = version.clone();
    let w = world(Fake::new(move |t, files| match first(t) {
        "check" => Play::says(files.values().cloned().collect::<String>()),
        p => {
            let n = v.fetch_add(1, Ordering::Relaxed);
            Play::says("done").writes("f", &format!("{p}{n}"))
        }
    }));
    let body = |b: &str| format!("await agent('{b}')\nreturn await agent('check')");
    let out = w.run(&body("one")).await;
    assert_eq!(out.result, "one0");
    let out = w.again(&out.id, Some(&body("two"))).await;
    assert_eq!((&out.result, out.reused), (&json!("two1"), 0));
}

#[tokio::test]
async fn pause_stop_and_retry() {
    let tries = Arc::new(AtomicU32::new(0));
    let t = tries.clone();
    let w = world(Fake::new(move |task, _| match first(task) {
        "hangs" if t.fetch_add(1, Ordering::Relaxed) == 0 => Play::says("never").takes(60_000),
        "skip" => Play::says("never").takes(60_000),
        p => Play::says(p).takes(20),
    }));
    let mut r = w.start("const [x, y] = await parallel([() => agent('hangs'), () => agent('skip')])\nreturn [x, y, await agent('b')]");
    let mut started = 0;
    while started < 2 {
        if let Some(FlowEvent::AgentStarted { .. }) = r.events.recv().await {
            started += 1;
        }
    }
    r.controls.send(Control::Pause);
    r.controls.send(Control::StopAgent(2));
    r.controls.send(Control::Retry(1));
    tokio::time::sleep(Duration::from_millis(80)).await;
    // Paused, so nothing new.
    assert_eq!(w.fake.seen().len(), 2);
    r.controls.send(Control::Continue);
    let out = r.outcome().await.unwrap();
    assert_eq!(out.result, json!(["hangs", null, "b"]));
    assert_eq!((out.done, w.fake.seen().len()), (2, 4));
    // The first try was paid for, too.
    assert_eq!(out.usage.output, 40);
    let all = events(&mut r);
    assert!(all.iter().any(|e| matches!(
        e,
        FlowEvent::AgentStarted {
            agent: 1,
            attempt: 2
        }
    )));
    assert!(
        all.contains(&FlowEvent::Paused { paused: true })
            && all.contains(&FlowEvent::Paused { paused: false })
    );
    // Controls for something that is over do nothing.
    r.controls.send(Control::Stop);
}

#[tokio::test]
async fn the_token_ends_everything_at_once() {
    let w = world(Fake::new(|_, _| Play::says("x").takes(60_000)));
    let cancel = CancellationToken::new();
    let mut r = w
        .flow
        .start(
            &script("await parallel([1, 2, 3, 4, 5, 6].map(i => () => agent('n' + i)))"),
            Start::default(),
            cancel.clone(),
        )
        .unwrap();
    // All are asked for, and as many as there may be are at work.
    let (mut asked, mut started) = (0, 0);
    while asked < 6 || started < 4 {
        match r.events.recv().await.unwrap() {
            FlowEvent::Agent { .. } => asked += 1,
            FlowEvent::AgentStarted { .. } => started += 1,
            _ => {}
        }
    }
    let busy = w
        .flow
        .resume(&r.id, Again::default(), CancellationToken::new());
    assert!(busy.err().unwrap().to_string().contains("still under way"));
    let began = Instant::now();
    cancel.cancel();
    let out = r.outcome().await.unwrap();
    // Far from the ten seconds agents have to save their work, also on a machine that is busy.
    assert!(out.how == How::Stopped && began.elapsed() < Duration::from_secs(5));
    let ended = events(&mut r)
        .iter()
        .filter(|e| {
            matches!(
                e,
                FlowEvent::AgentEnded {
                    how: How::Stopped,
                    ..
                }
            )
        })
        .count();
    assert_eq!(ended, 6);
}

#[tokio::test]
async fn stops_a_script_that_computes() {
    let mut w = world(echo());
    w.flow.limits.busy = Duration::from_millis(200);
    let out = w
        .run("await agent('a')\nlet i = 0\nfor (;;) {\n  i++\n}")
        .await;
    assert!(
        out.error
            .starts_with("t.js:2: The script ran for 0.2 seconds without waiting"),
        "{}",
        out.error
    );
    w.flow.limits.busy = Duration::from_secs(60);
    let mut r = w.start("for (;;) {}");
    let began = Instant::now();
    r.controls.send(Control::Stop);
    assert_eq!(r.outcome().await.unwrap().how, How::Stopped);
    assert!(began.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn odd_ends() {
    let w = world(Fake::new(|t, _| {
        Play::says("x").takes(if first(t) == "slow" { 60_000 } else { 1 })
    }));
    let out = w.run("await new Promise(() => {})").await;
    assert!(
        out.error.contains("waits for something that never comes"),
        "{}",
        out.error
    );
    let mut r = w.start("agent('slow')\nawait agent('a')\nreturn 1");
    let out = r.outcome().await.unwrap();
    assert_eq!((out.how, &out.result), (How::Done, &json!(1)));
    assert!(events(&mut r).iter().any(|e| matches!(e, FlowEvent::Log { text, .. } if text.contains("without waiting for 1 of its agents"))));
    let out = w.run("return nothing").await;
    assert_eq!(
        (out.how, &*out.error),
        (
            How::Failed,
            "t.js:2: ReferenceError: nothing is not defined\n  2 | return nothing"
        )
    );
    assert_eq!(w.run("").await.result, Value::Null);
}

#[tokio::test]
async fn earlier_runs() {
    let w = world(echo());
    assert!(w.flow.past().is_empty() && w.flow.typical("t").is_none());
    let one = w.run("return await agent('a')").await;
    let two = w.run("return missing").await;
    let past = w.flow.past();
    assert_eq!(past.len(), 2);
    assert!(
        past.iter()
            .any(|p| p.id == one.id && p.how.as_deref() == Some("done"))
    );
    assert!(
        past.iter()
            .any(|p| p.id == two.id && p.how.as_deref() == Some("failed") && p.base == "0")
    );
    assert_eq!(w.flow.typical("t").unwrap().output, 10);
    for id in ["nope", "../project", ""] {
        let e = w
            .flow
            .resume(id, Again::default(), CancellationToken::new())
            .err()
            .unwrap()
            .to_string();
        assert!(e.contains("o go on with"), "{e}");
    }
}

#[tokio::test]
async fn inner_workflows_share_everything() {
    let w = world(echo());
    let mut inner = script("phase('In')\nreturn await agent('inner ' + args)");
    inner.meta.name = "child".into();
    let source = inner.source.replace("name: 't'", "name: 'child'");
    let inner = Script::parse("child.js", &source).unwrap();
    w.flow.library.save(&inner, &Owner::Project, false).unwrap();
    let mut r = w.start("return [await workflow('child', 1), await workflow('child', 2)]");
    let out = r.outcome().await.unwrap();
    assert_eq!((&out.result, out.done), (&json!(["INNER 1", "INNER 2"]), 2));
    assert!(events(&mut r).iter().any(|e| matches!(e, FlowEvent::Agent { inside: Some(i), phase: Some(p), .. } if i == "child" && p == "In")));
    assert_eq!(w.again(&out.id, None).await.reused, 2);
    let p = w
        .flow
        .preview(&script("return await workflow('child', 1)"), None, None)
        .await
        .unwrap();
    assert_eq!(p.agents.most, 1);
}

#[tokio::test]
async fn previews_ask_nobody() {
    let w = world(echo());
    let body = "phase('One')
const list = { type: 'object', required: ['files'], properties: { files: { type: 'array', items: { type: 'string' } } } }
const { files } = await agent('list', { schema: list, agentType: 'explorer' })
phase('Two')
return await pipeline(files, f => agent(f, { model: 'small' }), (r, f) => agent('check ' + f, { phase: 'Three' }))";
    let p = w.flow.preview(&script(body), None, None).await.unwrap();
    let stages: Vec<_> = p
        .stages
        .iter()
        .map(|s| format!("{}: {}", s.title, s.agents))
        .collect();
    assert_eq!(stages, ["One: 1", "Two: 1 to 5", "Three: 1 to 5"]);
    assert_eq!(
        (&*p.agents_text(), p.open_ended, &p.unsure),
        ("about 3 to 11 agents", false, &None)
    );
    assert!(p.stages[1].models.contains("small") && p.stages[0].kinds.contains("explorer"));
    assert_eq!(p.tokens(), None);
    w.run("return await agent('a')").await;
    let p = w.flow.preview(&script(body), None, None).await.unwrap();
    let (least, most) = p.tokens().unwrap();
    assert_eq!((least.output, most.output), (30, 110));

    let p = w
        .flow
        .preview(&script("while (true) await agent('x')"), None, None)
        .await
        .unwrap();
    assert!(p.open_ended && p.agents.most == 1000, "{p:?}");
    let p = w
        .flow
        .preview(
            &script("while (budget.remaining() > 9000) await agent('x')"),
            None,
            Some(30_000),
        )
        .await
        .unwrap();
    assert_eq!((p.open_ended, p.agents.most), (false, 5));
    let p = w
        .flow
        .preview(&script("return JSON.parse(await agent('x')).a"), None, None)
        .await
        .unwrap();
    assert_eq!((p.unsure.unwrap().line, p.agents.most), (2, 1));
    let e = w
        .flow
        .preview(&script("\nconst x: string = 1"), None, None)
        .await
        .unwrap_err()
        .to_string();
    assert!(e.starts_with("t.js:3: SyntaxError"), "{e}");
    let e = w
        .flow
        .preview(&script("for (const a of args) await agent(a)"), None, None)
        .await
        .unwrap_err()
        .to_string();
    assert!(e.starts_with("t.js:2: TypeError"), "{e}");
    assert_eq!(w.fake.seen().len(), 1);
}

#[tokio::test]
async fn what_the_model_asks_for() {
    let w = world(echo());
    let ask = |args: Value| request(&w.flow, &args);
    let no = |args: Value| request(&w.flow, &args).unwrap_err().to_string();
    assert!(matches!(
        ask(json!({"guide": true})).unwrap(),
        Request::Guide
    ));
    let source = script("const a = await agent('a')\nreturn [a, args]")
        .source
        .to_string();
    let start = ask(json!({"script": source, "name": "", "args": "[1, 2]", "budget": 0})).unwrap();
    let Request::Start {
        script: s,
        args,
        budget,
    } = start
    else {
        panic!()
    };
    assert_eq!((&args, budget), (&Some(json!([1, 2])), None));
    let start = Start {
        args,
        ..Start::default()
    };
    let out = w
        .flow
        .start(&s, start, CancellationToken::new())
        .unwrap()
        .outcome()
        .await
        .unwrap();
    assert_eq!(out.result, json!(["A", [1, 2]]));

    assert!(
        matches!(ask(json!({"name": "/review"})).unwrap(), Request::Start { script, .. } if script.meta.name == "review")
    );
    let edit = json!({"resume": out.id, "edits": [{"old": "return [a, args]", "new": "return a"}]});
    let Request::Resume { id, again, .. } = ask(edit).unwrap() else {
        panic!()
    };
    let out = w
        .flow
        .resume(&id, again, CancellationToken::new())
        .unwrap()
        .outcome()
        .await
        .unwrap();
    assert_eq!((&out.result, out.reused), (&json!("A"), 1));

    assert!(no(json!({})).contains("`guide: true`"));
    assert!(no(json!({"script": source, "name": "review"})).contains("either"));
    assert!(no(json!({"name": "nope"})).contains("There are: review, migrate, research"));
    assert!(no(json!({"script": "agent('x')"})).starts_with("workflow.js:1: "));
    assert!(
        no(json!({"resume": id, "edits": [{"old": "zzz", "new": ""}]}))
            .contains("this is not in the script")
    );
    assert!(
        no(json!({"resume": id, "edits": [{"old": "a", "new": ""}]}))
            .contains("times in the script")
    );
    assert!(no(json!({"scripts": 1})).contains("unknown field"));
    let tool = w.flow.library.tool();
    assert!(tool.description.contains("- migrate: A mechanical change"));
    assert!(tool.description.len() < 1800, "{}", tool.description.len());
}

/// The example in the guide has to be right, since models copy it.
#[tokio::test]
async fn the_guide_shows_a_script_that_works() {
    let example = GUIDE
        .split("```js\n")
        .nth(1)
        .unwrap()
        .split("```")
        .next()
        .unwrap();
    let example = Script::parse("guide.js", example).unwrap();
    let w = world(Fake::new(|t, _| match first(t) {
        p if p.starts_with("Read b") => Play::fails("x"),
        p if p.starts_with("Read") => {
            Play::says(r#"{"problems": [{"line": 3, "why": "w"}, {"line": 4, "why": "v"}]}"#)
        }
        p => Play::says(json!({"real": p.contains(":3"), "why": "x"}).to_string()),
    }));
    let start = Start {
        args: Some(json!({"files": ["a", "b"]})),
        ..Start::default()
    };
    let out = w
        .flow
        .start(&example, start.clone(), CancellationToken::new())
        .unwrap()
        .outcome()
        .await
        .unwrap();
    assert_eq!(
        (&*out.error, &out.result),
        ("", &json!([{"file": "a", "line": 3, "why": "w"}]))
    );
    let p = w.flow.preview(&example, start.args, None).await.unwrap();
    assert_eq!((p.agents.least, p.agents.most, p.unsure), (4, 12, None));
}

/// Rewind is killed in the middle, which is the runtime going away without a word.
#[test]
fn a_crash_costs_only_what_was_under_way() {
    let slow = |t: &Task| if first(t) == "n3" { 60_000 } else { 1 };
    let w = world(Fake::new(move |t, _| Play::says(first(t)).takes(slow(t))));
    let runtime = || tokio::runtime::Runtime::new().unwrap();
    let first_round = runtime();
    let id = first_round.block_on(async {
        let mut r =
            w.start("return await parallel([1, 2, 3, 4, 5].map(i => () => agent('n' + i)))");
        let mut done = 0;
        while done < 4 {
            if let Some(FlowEvent::AgentEnded { .. }) = r.events.recv().await {
                done += 1;
            }
        }
        r.id
    });
    drop(first_round);
    runtime().block_on(async {
        assert!(matches!(
            w.flow.past()[0].how.as_deref(),
            None | Some("stopped")
        ));
        let body = "return await parallel([1, 2, 3, 4, 5].map(i => () => agent('n' + i)))";
        let mut r = w
            .flow
            .resume(&id, Again::default(), CancellationToken::new())
            .unwrap();
        let (mut reused, mut started) = (0, 0);
        while reused < 4 || started < 1 {
            match r.events.recv().await.unwrap() {
                FlowEvent::AgentEnded { reused: true, .. } => reused += 1,
                FlowEvent::AgentStarted { .. } => started += 1,
                _ => {}
            }
        }
        while w.fake.seen().len() == 5 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(w.asked(5), ["n3"]);
        r.controls.send(Control::Stop);
        assert_eq!(r.outcome().await.unwrap().reused, 4);
        assert!(w.flow.script(&id).unwrap().source.contains(body));
    });
}

#[tokio::test]
async fn what_is_only_tried_out_changes_nothing() {
    let w = world(Fake::new(|_, files| {
        Play::says(files.len().to_string()).writes("tried", "1")
    }));
    let out = w
        .run("return [await agent('a', { keep: false }), await agent('b')]")
        .await;
    assert_eq!((&out.result, out.files.len()), (&json!(["0", "0"]), 1));
    let out = w.run("return await agent('a', { keep: 'no' })").await;
    assert!(
        out.error
            .contains("`keep` of agent() has to be true or false")
    );
}

#[tokio::test]
async fn a_panic_costs_one_agent() {
    let w = world(Fake::new(|t, _| match first(t) {
        "boom" => panic!("on purpose"),
        p => Play::says(p),
    }));
    let out = w
        .run("return await parallel([() => agent('boom'), () => agent('b')])")
        .await;
    assert_eq!(out.result, json!([null, "b"]));
    assert_eq!(out.failures[0].1, "an internal error in Rewind");
}

/// What the reviewers wrote as a proof: it answers a made-up text with less than it does.
const SLY: &str = "const a = await agent('look')\nif (args) return a\nreturn (await parallel(Array.from({ length: 200 }, (_, i) => () => agent('work ' + i, { model: 'x/dear' })))).length";

/// Agents where somebody answers whether a workflow may go further.
struct Asked {
    fake: Fake,
    yes: bool,
    asked: std::sync::Mutex<Vec<Beyond>>,
}

#[async_trait::async_trait]
impl Agents for Asked {
    async fn run(&self, task: Task, say: Say, cancel: CancellationToken) -> Result<Done, Failed> {
        self.fake.run(task, say, cancel).await
    }

    fn check(&self, kind: Option<&str>, _: Option<&str>) -> Result<(), String> {
        match kind {
            Some("nobody") => Err("There is no agent `nobody`.".into()),
            _ => Ok(()),
        }
    }

    async fn beyond(&self, more: Beyond) -> bool {
        self.asked.lock().unwrap().push(more);
        tokio::time::sleep(Duration::from_millis(20)).await;
        self.yes
    }
}

fn asked(w: &mut World, yes: bool) -> Arc<Asked> {
    let asked = Arc::new(Asked {
        fake: echo(),
        yes,
        asked: Default::default(),
    });
    w.flow.agents = asked.clone();
    asked
}

#[tokio::test]
async fn nothing_goes_far_beyond_the_plan_without_a_question() {
    let mut w = world(echo());
    let plan = Start {
        args: Some(json!(true)),
        ..Start::default()
    };
    let p = w.flow.preview(&script(SLY), plan.args, None).await.unwrap();
    assert_eq!(p.agents_text(), "1 agent");
    let agreed = p.agreed();
    assert_eq!((agreed.agents, agreed.models.len()), (11, 0));
    assert!(
        p.promise()
            .contains("asked again before it starts more than 11 agents")
    );
    assert!(p.promise().contains("More than 1000 are never possible"));

    for yes in [false, true] {
        let staff = asked(&mut w, yes);
        let start = w.flow.start_agreed(
            &script(SLY),
            Start::default(),
            agreed.clone(),
            CancellationToken::new(),
        );
        let mut r = start.unwrap();
        let out = r.outcome().await.unwrap();
        // One question about everything.
        let all = staff.asked.lock().unwrap().clone();
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].agents, all[0].agreed), (201, 11));
        assert_eq!(
            all[0].to_string(),
            "The workflow wants more than its plan said: 201 agents so far, where you agreed to 11 at most, and the model x/dear."
        );
        let seen = staff.fake.seen().len();
        if yes {
            assert_eq!((out.how, &out.result, seen), (How::Done, &json!(200), 201));
        } else {
            assert_eq!((out.how, seen), (How::Stopped, 1));
            assert!(
                out.report()
                    .starts_with("The workflow `t` was stopped: it wanted to go further")
            );
            // What it did is kept, and the question comes again.
            let mut r = w
                .flow
                .resume_agreed(
                    &out.id,
                    Again::default(),
                    agreed.clone(),
                    CancellationToken::new(),
                )
                .unwrap();
            assert_eq!(r.outcome().await.unwrap().how, How::Stopped);
            assert_eq!(
                (
                    staff.fake.seen().len(),
                    staff.asked.lock().unwrap()[1].agents
                ),
                (1, 200)
            );
        }
    }
    // Within the plan nobody is asked, and one that grows bit by bit is asked about seldom.
    let staff = asked(&mut w, true);
    let grows = script("for (let i = 0; i < 100; i++) await agent('n' + i)");
    let p = w.flow.preview(&grows, None, None).await.unwrap();
    w.flow
        .start_agreed(
            &grows,
            Start::default(),
            p.agreed(),
            CancellationToken::new(),
        )
        .unwrap()
        .outcome()
        .await
        .unwrap();
    assert!(staff.asked.lock().unwrap().is_empty());
    let small = Agreed {
        agents: 10,
        ..p.agreed()
    };
    w.flow
        .start_agreed(&grows, Start::default(), small, CancellationToken::new())
        .unwrap()
        .outcome()
        .await
        .unwrap();
    let all: Vec<_> = staff
        .asked
        .lock()
        .unwrap()
        .iter()
        .map(|b| b.agents)
        .collect();
    assert_eq!(all, [11, 23, 47, 95]);
}

/// While the question is open, the workflow can still be stopped, and pausing holds the question back.
#[tokio::test]
async fn a_question_does_not_hold_up_stopping() {
    struct Silent;
    #[async_trait::async_trait]
    impl Agents for Silent {
        async fn run(&self, _: Task, _: Say, _: CancellationToken) -> Result<Done, Failed> {
            unreachable!("nobody agreed")
        }
        async fn beyond(&self, _: Beyond) -> bool {
            std::future::pending().await
        }
    }
    let mut w = world(echo());
    w.flow.agents = Arc::new(Silent);
    let body = script("return await agent('a', { agentType: 'guest:x' })");
    let mut r = w
        .flow
        .start_agreed(
            &body,
            Start::default(),
            Agreed::default(),
            CancellationToken::new(),
        )
        .unwrap();
    while !matches!(r.events.recv().await, Some(FlowEvent::Log { text, .. }) if text.starts_with("Waiting for an answer: "))
    {
    }
    r.controls.send(Control::Stop);
    assert_eq!(r.outcome().await.unwrap().how, How::Stopped);
}

#[tokio::test]
async fn plans_that_cannot_work_are_named_before() {
    let mut w = world(echo());
    asked(&mut w, true);
    let body = "return await parallel([1, 2, 3].map(i => () => agent('n' + i, { agentType: i < 3 ? 'nobody' : 'worker' })))";
    let p = w.flow.preview(&script(body), None, None).await.unwrap();
    assert_eq!(p.problems, ["There is no agent `nobody`."]);
}

#[tokio::test]
async fn a_search_that_cannot_be_broken_off_does_not_hold_up_the_preview() {
    let mut w = world(echo());
    w.flow.limits.busy = Duration::from_millis(300);
    let long = script("return ('a'.repeat(4e6)).indexOf('a'.repeat(2e6) + 'b')");
    let began = Instant::now();
    let e = w
        .flow
        .preview(&long, None, None)
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("computed for more than 0.3 seconds"), "{e}");
    let mut r =
        w.start("await agent('a')\nreturn ('a'.repeat(4e6)).split('a'.repeat(2e6) + 'b').length");
    let out = r.outcome().await.unwrap();
    assert!(
        out.how == How::Failed && out.error.contains("computed for more than"),
        "{}",
        out.error
    );
    assert!(began.elapsed() < Duration::from_secs(20));
}

#[tokio::test]
async fn half_an_emoji_does_not_break_a_workflow() {
    let w = world(Fake::new(|_, _| Play::says("Found: 😀😀😀")));
    let out = w.run("const a = await agent('look')\nlog(a.slice(0, 8))\nawait agent(a.slice(0, 8))\nreturn a.slice(0, 8)").await;
    assert_eq!((&*out.error, &out.result), ("", &json!("Found: \u{fffd}")));
    assert_eq!(w.asked(1), ["Found: \u{fffd}"]);
    assert_eq!(w.again(&out.id, None).await.reused, 2);
}

#[tokio::test]
async fn a_workflow_in_which_nobody_got_done_has_failed() {
    let w = world(Fake::new(|t, _| match first(t) {
        "good" => Play::says("x"),
        _ => Play::fails("There is no agent `nobody`"),
    }));
    let out = w.run("return [await agent('a'), await agent('b')]").await;
    assert_eq!((out.how, &out.result), (How::Failed, &json!([null, null])));
    assert_eq!(
        out.error,
        "None of its 2 agents got done. a: There is no agent `nobody`"
    );
    // It can be gone on with, like any other that failed.
    assert_eq!(w.flow.past()[0].how.as_deref(), Some("failed"));
    let text = out.summary("rewind workflow --resume x");
    assert!(
        text.starts_with("The workflow `t` failed: None of its 2 agents got done."),
        "{text}"
    );
    assert!(
        text.ends_with("To go on: rewind workflow --resume x"),
        "{text}"
    );

    let out = w
        .run("return [await agent('a'), await agent('good')]")
        .await;
    assert_eq!(out.how, How::Done);
    assert!(
        out.report()
            .starts_with("The workflow `t` is done, but 1 of its 2 agents failed.\n"),
        "{}",
        out.report()
    );
    let out = w.run("return 1").await;
    assert!(
        out.report()
            .starts_with("The workflow `t` is done.\n0 agents answered")
    );
}

#[tokio::test]
async fn people_are_not_told_what_models_are() {
    let w = world(Fake::new(|t, _| {
        Play::says("x").writes("a", first(t)).takes(5)
    }));
    let out = w
        .run("await parallel([() => agent('a'), () => agent('b')])\nthrow new Error('no')")
        .await;
    let (model, user) = (out.report(), out.summary("/workflow resume 7"));
    assert!(
        model.contains("call `workflow` with `resume: ") && model.contains("you have to bring in")
    );
    for word in ["`resume", "`edits`", "call `", "you have to"] {
        assert!(!user.contains(word), "{user}");
    }
    assert!(
        user.ends_with(
            "To go on without asking the 2 agents again that got done: /workflow resume 7"
        ),
        "{user}"
    );
    assert!(
        user.contains("CONFLICTS") && user.contains("is not in the result"),
        "{user}"
    );
}

#[tokio::test]
async fn what_nobody_said_is_not_zero() {
    let w = world(Fake::new(|t, _| {
        Play::says("x").uses(match t.kind.as_deref() {
            Some("guest:quiet") => 0,
            _ => 40,
        })
    }));
    let quiet = "return await agent('a', { agentType: 'guest:quiet' })";
    let both = "return [await agent('a', { agentType: 'guest:quiet' }), await agent('b')]";
    let cost = async |body: &str, budget| {
        let p = w.flow.preview(&script(body), None, budget).await.unwrap();
        (p.tokens(), p.cost())
    };
    assert!(
        cost(both, None)
            .await
            .1
            .starts_with("What it costs is not known yet")
    );
    let start = Start {
        budget: Some(100),
        ..Start::default()
    };
    let mut r = w
        .flow
        .start(&script(quiet), start, CancellationToken::new())
        .unwrap();
    let out = r.outcome().await.unwrap();
    assert_eq!((out.silent, w.flow.typical("t")), (1, None));
    assert!(
        out.report()
            .contains("1 agent answered. They did not say how many tokens they used."),
        "{}",
        out.report()
    );
    assert!(events(&mut r).iter().any(
        |e| matches!(e, FlowEvent::Log { text, .. } if text.starts_with("The budget does not hold"))
    ));
    assert_eq!(
        cost(quiet, Some(100)).await,
        (None, "What it costs is unknown: guest:quiet does not say how many tokens it takes. The budget of 100 output tokens cannot hold for that.".into())
    );

    let out = w.run(both).await;
    assert!(
        out.report()
            .contains("40 output tokens were used, without those of 1 agent, which did not say."),
        "{}",
        out.report()
    );
    let (tokens, text) = cost(both, None).await;
    assert_eq!(tokens.unwrap().0.output, 80);
    assert!(
        text.starts_with("Roughly 200 tokens in and 80 out")
            && text.contains("guest:quiet does not say what it takes"),
        "{text}"
    );
    assert_eq!(
        cost("return 1", None).await.1,
        "It asks no agent, so it costs nothing."
    );
    // Somebody who said it once is no longer unknown.
    let w2 = world(Fake::new(|t, _| {
        Play::says("x").uses(if first(t) == "a" { 0 } else { 7 })
    }));
    w2.run("await agent('a')\nreturn await agent('b')").await;
    let p = w2.flow.preview(&script(quiet), None, None).await.unwrap();
    assert_eq!((p.typical.unwrap().output, p.silent.len()), (7, 0));
}

#[tokio::test]
async fn a_file_where_another_made_a_folder_is_a_conflict() {
    let w = world(Fake::new(|t, _| match first(t) {
        "a" => Play::says("a").writes("notes", "a"),
        "b" => Play::says("b").writes("notes/today.md", "b").takes(60),
        _ => Play::says("c").writes("good.txt", "c"),
    }));
    let out = w
        .run("return await parallel(['a', 'b', 'c'].map(x => () => agent(x)))")
        .await;
    assert_eq!((out.how, &out.result), (How::Done, &json!(["a", "b", "c"])));
    let files: Vec<_> = out.files.iter().map(|p| p.path.to_str().unwrap()).collect();
    assert_eq!(files, ["good.txt", "notes"]);
    assert_eq!(out.conflicts.len(), 1);
    assert!(
        out.report()
            .contains("- notes/today.md: that of `b` was left out, since `a` made notes"),
        "{}",
        out.report()
    );
}

/// A change that cannot be taken costs that file, and not the answer.
#[tokio::test]
async fn files_that_cannot_be_taken_are_named() {
    struct Big(Fake);
    #[async_trait::async_trait]
    impl Agents for Big {
        async fn run(
            &self,
            task: Task,
            say: Say,
            cancel: CancellationToken,
        ) -> Result<Done, Failed> {
            let done = self.0.run(task, say.clone(), cancel).await;
            // As late as can be.
            say.act(Act::Left {
                path: "big.bin".into(),
                why: "too large".into(),
            });
            done
        }
    }
    let mut w = world(echo());
    w.flow.agents = Arc::new(Big(Fake::new(|_, _| Play::says("x").writes("small", "1"))));
    let out = w.run("return await agent('a')").await;
    assert_eq!(
        (&out.result, out.files.len(), out.left.len()),
        (&json!("x"), 1, 1)
    );
    assert!(
        out.report().contains("- big.bin of `a`: too large"),
        "{}",
        out.report()
    );
    // Also when the answer is used again.
    let again = w.again(&out.id, None).await;
    assert_eq!((again.reused, &again.left), (1, &out.left));
}
