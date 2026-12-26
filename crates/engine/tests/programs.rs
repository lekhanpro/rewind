//! Programs that keep running, with the real sandbox and a scripted model.

mod common;
#[path = "../../cli/src/programs.rs"]
mod programs;

use common::*;
use rw_core::*;
use rw_layers::Layers;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

struct Bench {
    dir: tempfile::TempDir,
    to: mpsc::Sender<Command>,
    from: mpsc::Receiver<Event>,
    tree: Tree,
    jobs: Vec<JobInfo>,
    notices: Vec<String>,
    /// Yes or no to questions, and how many there were.
    yes: bool,
    asked: usize,
}

static BROWSED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(vec![]);
const SERVE: &str = "python3 -u -m http.server 8000";
const CURL: &str = "curl -s --max-time 5 localhost:8000/page";

fn start(name: &str) -> (&'static str, Value) {
    (
        "job",
        json!({"action": "start", "name": name, "command": SERVE}),
    )
}

fn write(text: &str) -> (&'static str, Value) {
    ("write", json!({"path": "page", "content": text}))
}

/// What the user said last, and how many replies there were to it.
fn turn(r: &Request) -> (String, usize) {
    let at = r
        .messages
        .iter()
        .rposition(|m| matches!(m, Message::User { .. }));
    let Some(Message::User { text }) = at.map(|n| &r.messages[n]) else {
        panic!()
    };
    let after = r.messages[at.unwrap()..].iter();
    let replies = after
        .filter(|m| matches!(m, Message::Assistant { .. }))
        .count();
    // Notes come after it, and commands of the user before it.
    let words = ["serve", "look", "race", "crash"];
    let said = text.lines().rev().find(|l| words.contains(l));
    (said.unwrap_or_default().into(), replies)
}

fn bench(model: impl Fn(&Request) -> Act + Send + Sync + 'static) -> (Bench, Arc<FakeModel>) {
    bench_with(model, true)
}

/// `by_itself`: runs may begin without a prompt.
fn bench_with(
    model: impl Fn(&Request) -> Act + Send + Sync + 'static,
    by_itself: bool,
) -> (Bench, Arc<FakeModel>) {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("page"), "real").unwrap();
    let layers = Layers::open(&project, &dir.path().join("data"), Default::default()).unwrap();
    let mut opts = rw_engine::Options::new(&project, dir.path().join("s/session.jsonl"));
    (opts.interactive, opts.by_itself) = (true, by_itself);
    opts.programs = Some(Arc::new(programs::Kept {
        layers: layers.clone(),
        browser: |address| {
            BROWSED.lock().unwrap().push(address.into());
            Ok(())
        },
    }));
    let model = FakeModel::new(model);
    let (to, from) = rw_engine::start(Arc::new(layers), model.clone(), opts).unwrap();
    let bench = Bench {
        dir,
        to,
        from,
        tree: Tree::default(),
        jobs: vec![],
        notices: vec![],
        yes: true,
        asked: 0,
    };
    (bench, model)
}

impl Bench {
    async fn send(&self, command: Command) {
        self.to.send(command).await.unwrap();
    }

    async fn until(&mut self, mut done: impl FnMut(&Event, &[JobInfo]) -> bool) {
        loop {
            let next = tokio::time::timeout(Duration::from_secs(60), self.from.recv());
            let event = next
                .await
                .expect("nothing more happens")
                .expect("the engine is gone");
            match &event {
                Event::Ready { tree, .. } => self.tree = tree.clone(),
                Event::StepAdded { step } => self.tree.steps.push(step.clone()),
                Event::Jobs { list } => self.jobs = list.clone(),
                Event::Notice { text, .. } => self.notices.push(text.clone()),
                Event::Ask { id, .. } => {
                    self.asked += 1;
                    let (id, yes) = (*id, self.yes);
                    self.send(Command::Answer { id, yes }).await;
                }
                Event::Error { text, .. } => println!("error: {text}"),
                _ => {}
            }
            if done(&event, &self.jobs) {
                return;
            }
        }
    }

    /// Says it and gives the results of all tools that were called for it.
    async fn say(&mut self, at: StepId, text: &str) -> Vec<(bool, String)> {
        let first = self.tree.steps.len();
        self.send(Command::Prompt {
            at,
            text: text.into(),
        })
        .await;
        self.until(|e, _| matches!(e, Event::RunChanged { state, .. } if over(state)))
            .await;
        self.tree.steps[first..].iter().flat_map(outputs).collect()
    }

    fn tip(&self) -> StepId {
        self.tree.steps.len() as StepId - 1
    }
}

async fn page(address: &str) -> String {
    let get = tokio::process::Command::new("curl")
        .args([
            "-s",
            "--noproxy",
            "*",
            "--max-time",
            "5",
            &format!("{address}/page"),
        ])
        .output();
    String::from_utf8(get.await.unwrap().stdout).unwrap()
}

fn able() -> bool {
    let able = ["python3", "curl"]
        .iter()
        .all(|n| Path::new("/usr/bin").join(n).exists());
    if !able {
        eprintln!("skipped: needs python3 and curl");
    }
    able
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_lives_as_long_as_its_line_of_work() {
    if !able() {
        return;
    }
    let (mut b, model) = bench(|r| match (turn(r).0.as_str(), turn(r).1) {
        // The file is new in the reply that starts it.
        ("serve", 0) => Act::Call(vec![write("one"), start("web"), bash(CURL)]),
        ("serve", 1) => Act::Call(vec![write("two"), bash(CURL)]),
        ("serve", 2) => Act::Call(vec![
            bash("echo -n three > page; false"),
            bash(CURL),
            ("job", json!({"action": "output"})),
            ("job", json!({"action": "output", "name": "db"})),
        ]),
        ("look", 0) => Act::Call(vec![bash(CURL)]),
        _ => Act::Say("Done."),
    });
    let got = b.say(ROOT, "serve").await;
    assert!(
        got[1].0 && got[1].1.contains("listens on port 8000"),
        "{got:?}"
    );
    for (n, want) in [(2, "one"), (4, "two"), (6, "three")] {
        assert_eq!(got[n].1, format!("{want}\n[exit code 0]"), "{got:?}");
    }
    assert!(got[7].0 && got[7].1.contains("GET /page"), "{got:?}");
    assert!(!got[8].0 && got[8].1.contains("`web`"), "{got:?}");
    let tip = b.tip();

    // The next prompt has it, an apply starts it again, and both are told.
    b.send(Command::Apply { step: tip }).await;
    b.until(|e, _| matches!(e, Event::Notice { .. })).await;
    assert!(
        b.notices[0].contains("started again:\nweb"),
        "{:?}",
        b.notices
    );
    assert_eq!(
        std::fs::read_to_string(b.dir.path().join("project/page")).unwrap(),
        "three"
    );
    let tip = b.tip();
    let got = b.say(tip, "look").await;
    assert!(got[0].1.starts_with("three"), "{got:?}");
    let told = format!("{:?}", model.seen.lock().unwrap().last().unwrap().1);
    assert!(
        told.contains("was started again, as the user's folder changed"),
        "{told}"
    );

    // The user's own command reaches it, too.
    let at = b.tip();
    b.send(Command::Shell {
        at,
        line: format!("echo -n four > page; {CURL}"),
    })
    .await;
    b.until(|e, _| matches!(e, Event::RunChanged { state, .. } if over(state)))
        .await;
    let Message::User { text } = &b.tree.steps.last().unwrap().messages[0] else {
        panic!()
    };
    assert!(text.contains("three\n[exit code 0]"), "{text}");
    let at = b.tip();
    let got = b.say(at, "look").await;
    assert!(got[0].1.starts_with("four"), "{got:?}");

    // For the browser, when the user asks for it.
    b.send(Command::ListJobs).await;
    b.until(|e, _| matches!(e, Event::Jobs { .. })).await;
    assert!(
        b.jobs[0].ports == [8000] && b.jobs[0].open.is_empty(),
        "{:?}",
        b.jobs
    );
    let at = b.tip();
    let (name, args) = ("jobs".to_string(), "open web".to_string());
    b.send(Command::Action { at, name, args }).await;
    b.until(|e, _| matches!(e, Event::Notice { .. })).await;
    let address = b.jobs[0].open[0].clone();
    assert!(
        b.notices.last().unwrap().contains(&address),
        "{:?}",
        b.notices
    );
    assert_eq!(page(&address).await, "four");
    assert!(BROWSED.lock().unwrap().contains(&address));

    // From before it was started: it is gone.
    let got = b.say(ROOT, "look").await;
    assert!(!got[0].0, "{got:?}");
    if !b.jobs.is_empty() {
        b.until(|_, jobs| jobs.is_empty()).await;
    }
    b.send(Command::Quit).await;
    while b.from.recv().await.is_some() {}
}

#[tokio::test(flavor = "multi_thread")]
async fn lanes_have_their_own_and_the_user_is_asked_once() {
    if !able() {
        return;
    }
    let (mut b, _) = bench(|r| match (turn(r).0.as_str(), turn(r).1) {
        ("serve", 0) => Act::Call(vec![start("web")]),
        ("race", 0) => {
            let text = if r.lane == 0 { "left" } else { "right" };
            Act::Call(vec![write(text), bash("sleep 1"), bash(CURL)])
        }
        ("race", 1) => Act::Call(vec![(
            "job",
            json!({"action": "start", "name": "web", "command": SERVE, "show": true}),
        )]),
        ("crash", 0) => Act::Call(vec![(
            "job",
            json!({"action": "start", "command": "echo no such port; exit 7"}),
        )]),
        _ => Act::Say("Done."),
    });
    b.say(ROOT, "serve").await;
    let (at, first) = (b.tip(), b.tree.steps.len());
    b.send(Command::Race {
        at,
        text: "race".into(),
        lanes: 2,
        check: Some(format!("{CURL} | grep -q t")),
    })
    .await;
    let mut passed = 0;
    b.until(|e, _| {
        passed += matches!(
            e,
            Event::RunChanged {
                state: RunState::Done { passed: Some(true) },
                ..
            }
        ) as u32;
        matches!(e, Event::RaceEnded { .. })
    })
    .await;
    assert_eq!(passed, 2, "the check of each lane reaches its own server");
    let got: Vec<_> = b.tree.steps[first..].iter().flat_map(outputs).collect();
    for want in ["left\n[exit code 0]", "right\n[exit code 0]"] {
        assert!(got.iter().any(|g| g.1 == want), "{got:?}");
    }
    assert_eq!(b.asked, 1);
    b.send(Command::ListJobs).await;
    b.until(|e, _| matches!(e, Event::Jobs { list } if list.len() == 2))
        .await;
    let mut pages = vec![];
    for job in &b.jobs {
        assert_eq!((job.ports.as_slice(), job.open.len()), (&[8000][..], 1));
        pages.push(page(&job.open[0]).await);
    }
    pages.sort();
    assert_eq!(pages, ["left", "right"], "{:?}", b.jobs);

    // Going on in one lane ends the other.
    let at = b.tip();
    let got = b.say(at, "crash").await;
    assert!(
        !got[0].0 && got[0].1.contains("no such port") && got[0].1.contains("exit code 7"),
        "{got:?}"
    );
    if b.jobs.len() != 1 {
        b.until(|_, jobs| jobs.len() == 1).await;
    }
    let address = b.jobs[0].open[0].clone();
    let id = b.jobs[0].id;
    b.send(Command::StopJob { id }).await;
    b.until(|_, jobs| jobs.is_empty()).await;
    assert_eq!(page(&address).await, "");
    b.send(Command::Quit).await;
    while b.from.recv().await.is_some() {}
}

#[tokio::test(flavor = "multi_thread")]
async fn there_is_a_limit_and_the_end_of_the_session_ends_them() {
    if !able() {
        return;
    }
    let quiet = |n: u32| {
        let args = json!({"action": "start", "name": format!("w{n}"), "command": "echo watching; sleep 1000"});
        ("job", args)
    };
    let (mut b, _) = bench(move |r| match (turn(r).0.as_str(), turn(r).1) {
        ("serve", 0) => Act::Call(vec![start("web"), quiet(1), quiet(2), quiet(3), quiet(4)]),
        ("serve", 1) => Act::Call(vec![
            ("job", json!({"action": "stop", "name": "w3"})),
            quiet(5),
        ]),
        _ => Act::Say("Done."),
    });
    let got = b.say(ROOT, "serve").await;
    assert!(
        got[1].1.starts_with("watching") && got[1].1.contains("does not listen"),
        "{got:?}"
    );
    assert!(
        !got[4].0 && got[4].1.contains("which is the limit: `web`"),
        "{got:?}"
    );
    assert!(got[5].0 && got[6].0, "{got:?}");
    b.send(Command::ListJobs).await;
    b.until(|e, _| matches!(e, Event::Jobs { list } if list.len() == 4))
        .await;
    let id = b.jobs[0].id;
    b.send(Command::OpenJob { id }).await;
    b.until(|e, _| matches!(e, Event::Notice { .. })).await;
    let address = b.jobs[0].open[0].clone();
    assert_eq!(page(&address).await, "real");
    b.send(Command::Quit).await;
    while b.from.recv().await.is_some() {}
    assert_eq!(page(&address).await, "");
}

/// A program that says that it is up, and then these lines, one each time the file `go` grows by one.
fn teller(lines: &str, more: Value) -> (&'static str, Value) {
    let command = format!(
        "echo up; n=0; for l in {lines}; do n=$((n+1)); until [ $(wc -l < go) -ge $n ]; do sleep 0.1; done; echo \"$l\"; done"
    );
    let mut args = json!({"action": "start", "name": "build", "command": command});
    args.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    ("job", args)
}

/// All that the model got with its last request but the instructions.
fn heard(r: &Request) -> String {
    serde_json::to_string(&r.messages).unwrap()
}

/// Until a run that nobody asked for has begun and ended, or None when that does not happen in time.
async fn by_itself(b: &mut Bench, wait: u64) -> Option<Vec<Step>> {
    let first = b.tree.steps.len();
    let over_ =
        |e: &Event, _: &[JobInfo]| matches!(e, Event::RunChanged { state, .. } if over(state));
    let end = b.until(over_);
    tokio::time::timeout(Duration::from_millis(wait), end)
        .await
        .ok()?;
    Some(b.tree.steps[first..].to_vec())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_agent_hears_of_lines_and_ends_at_its_next_turn() {
    // It sees the file once the command is over.
    let grow = |text| Act::Call(vec![bash(text), bash("sleep 2")]);
    let (mut b, _) = bench(move |r| {
        let said = heard(r);
        match results(r).len() {
            0 => Act::Call(vec![
                bash("printf '' > go"),
                teller("noise ERROR-1 noise ERROR-2", json!({"tell": "^ERROR"})),
            ]),
            2 => grow("echo >> go"),
            4 => {
                assert!(!said.contains("printed what you asked about"), "{said}");
                grow("echo >> go")
            }
            // Told once, as part of the last result.
            6 => {
                assert!(
                    said.ends_with("printed what you asked about.\\nERROR-1]\",\"ok\":true}]"),
                    "{said}"
                );
                grow("echo >> go; echo >> go")
            }
            _ => {
                assert_eq!(said.matches("asked about.\\nERROR-1]").count(), 1, "{said}");
                assert!(said.contains("asked about.\\nERROR-2]"), "{said}");
                assert!(
                    said.contains("`build` has ended: it ended with exit code 0"),
                    "{said}"
                );
                Act::Say("Done.")
            }
        }
    });
    let got = b.say(ROOT, "go").await;
    assert_eq!(got.len(), 8, "{got:?}");
    assert!(
        got[1].1.contains("You are told at your next turn when it prints a line that matches `^ERROR` or when it ends by itself.]"),
        "{got:?}"
    );
    assert!(
        by_itself(&mut b, 2500).await.is_none(),
        "it did not ask to be woken"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_agent_is_woken_once() {
    let (mut b, model) = bench(|r| match (last_user(r), results(r).len()) {
        ("go", 0) => Act::Call(vec![
            bash("printf '' > go"),
            teller("READY READY", json!({"tell": "READY", "wake": true})),
        ]),
        (t, 0) if t.starts_with("again") => {
            Act::Call(vec![("job", json!({"action": "watch", "wake": true}))])
        }
        (t, 0) if t.contains("[Rewind: a program ") => Act::Call(vec![bash("echo >> go")]),
        _ => Act::Say("Done."),
    });
    let got = b.say(ROOT, "go").await;
    assert!(
        got[1]
            .1
            .contains("If you are done by then, you are woken for it, once.]"),
        "{got:?}"
    );
    let tip = b.tip();
    assert!(
        by_itself(&mut b, 2000).await.is_none(),
        "nothing has happened yet"
    );
    // The user's own command sets it off, and the agent goes on where that ended.
    b.send(Command::Shell {
        at: tip,
        line: "echo >> go".into(),
    })
    .await;
    b.until(|e, _| matches!(e, Event::RunChanged { state, .. } if over(state)))
        .await;
    let own = b.tip();
    let woken = by_itself(&mut b, 20_000).await.expect("it is woken");
    assert_eq!(
        (woken[0].parent, woken[0].title.as_str()),
        (Some(own), "News of build")
    );
    let Message::User { text } = &woken[0].messages[0] else {
        panic!()
    };
    assert!(
        text.starts_with("[Rewind: a program that you keep running has news. The user has said nothing.]\n[The program `build` printed \
                          what you asked about.\nREADY]\n"),
        "{text}"
    );
    // Its answer sets off the second line and the end of the program, and for those it has not asked again.
    assert!(by_itself(&mut b, 6000).await.is_none());
    // It hears of them all the same.
    let at = b.tip();
    let got = b.say(at, "again").await;
    assert!(
        !got[0].0 && got[0].1.contains("`build` has ended"),
        "{got:?}"
    );
    let seen = model.seen.lock().unwrap();
    let said = serde_json::to_string(&seen[seen.len() - 2].1).unwrap();
    assert!(
        said.contains("asked about.\\nREADY]\\n[The program `build` has ended"),
        "{said}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn it_sleeps_on_when_the_user_stops_it_and_where_nobody_watches() {
    let ends = |more: Value| {
        let mut args = json!({"action": "start", "name": "quick", "command": "echo up; sleep 7"});
        args.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        ("job", args)
    };
    let (mut b, _) = bench(move |r| match (last_user(r), results(r).len()) {
        ("go", 0) => Act::Call(vec![
            ends(json!({"wake": true})),
            ("job", json!({"action": "watch", "tell": "("})),
        ]),
        ("go", _) => Act::Wait("Done."),
        ("wake", 0) => Act::Call(vec![ends(json!({"wake": true}))]),
        _ => Act::Say("Done."),
    });
    // Woken for the end alone.
    b.say(ROOT, "wake").await;
    let woken = by_itself(&mut b, 30_000).await.expect("it is woken");
    let text = serde_json::to_string(&woken[0].messages).unwrap();
    assert!(
        text.contains("`quick` has ended: it ended with exit code 0. Its last output:"),
        "{text}"
    );
    let at = b.tip();
    b.send(Command::Prompt {
        at,
        text: "go".into(),
    })
    .await;
    let mut run = 0;
    b.until(|e, _| match e {
        Event::Waiting { run: id, .. } => {
            run = *id;
            true
        }
        _ => false,
    })
    .await;
    let bad = b.tree.steps.iter().flat_map(outputs).last().unwrap();
    assert!(
        !bad.0 && bad.1.contains("`tell` is no regular expression"),
        "{bad:?}"
    );
    b.send(Command::Cancel { run }).await;
    b.until(|e, _| {
        matches!(
            e,
            Event::RunChanged {
                state: RunState::Cancelled,
                ..
            }
        )
    })
    .await;
    assert!(by_itself(&mut b, 9_000).await.is_none());

    let (mut b, _) = bench_with(
        move |r| {
            let job = r.tools.iter().find(|t| t.name == "job").unwrap();
            assert!(
                job.schema["properties"]["wake"].is_null()
                    && job.schema["properties"]["tell"].is_object()
            );
            match results(r).len() {
                0 => Act::Call(vec![ends(json!({"wake": true}))]),
                _ => Act::Say("Done."),
            }
        },
        false,
    );
    let got = b.say(ROOT, "go").await;
    assert!(!got[0].1.contains("woken"), "{got:?}");
    assert!(by_itself(&mut b, 9_000).await.is_none());
}
