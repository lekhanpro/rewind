//! Other agents at work in a session, in the real sandbox on real layers. They are Python programs that act out their
//! prompt line by line; see `crates/guests/tests/fake/play.py`.

mod common;
#[path = "../../cli/src/rooms.rs"]
mod rooms;

use common::*;
use rooms::Rooms;
use rw_core::*;
use rw_engine::{Guests, Options, Workflows};
use rw_guests::{Around, Patience, Place, Program, Trust};
use rw_layers::Layers;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const DONE: RunState = RunState::Done { passed: None };
const FAKE: &str = "guest:own-fake";

struct Bench {
    dir: tempfile::TempDir,
    project: PathBuf,
    files: Layers,
    opts: Options,
}

fn bench() -> Bench {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let project = base.join("project");
    let (home, state) = (base.join("home"), base.join("state"));
    for d in [&project, &home, &state] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(project.join("a.txt"), "old\n").unwrap();
    let files = Layers::open(&project, &base.join("data"), Default::default()).unwrap();
    let fakes = Path::new(env!("CARGO_MANIFEST_DIR")).join("../guests/tests/fake");
    let fakes = fakes.canonicalize().unwrap();
    let script = fakes.join("acp.py").to_str().unwrap().to_string();
    let command = ["python3".to_string(), "-B".into(), script];
    let mut program = Program::custom("Fake", &command, &[state.to_str().unwrap().into()]).unwrap();
    program.vars = vec!["FAKE_STATE".into()];
    program.places.push(Place {
        usual: fakes.to_str().unwrap().into(),
        moved_by: None,
        locked: vec![".".into()],
        thrown_away: false,
    });
    let mut opts = Options::new(&project, base.join("s/steps.jsonl"));
    opts.guests = Some(Guests {
        den: Arc::new(Rooms {
            layers: files.clone(),
            limits: Default::default(),
        }),
        around: Around {
            home,
            vars: vec![
                ("PATH".into(), "/usr/bin".into()),
                ("FAKE_STATE".into(), state.to_str().unwrap().into()),
            ],
        },
        more: vec![program],
        consents: base.join("guests.json"),
        corner: base.join("corner"),
        patience: Patience {
            start: Duration::from_secs(20),
            quiet: Duration::from_secs(20),
            stop: Duration::from_secs(2),
        },
        trust: Trust::Files,
    });
    Bench {
        dir,
        project,
        files,
        opts,
    }
}

impl Bench {
    fn start(&self, model: &Arc<FakeModel>) -> Ui {
        let files = Arc::new(self.files.clone());
        let (tx, rx) = rw_engine::start(files, model.clone(), self.opts.clone()).unwrap();
        Ui {
            tx,
            rx,
            tree: Tree::default(),
            log: vec![],
        }
    }

    /// What a file holds at a step.
    async fn text(&self, ui: &Ui, step: StepId, path: &str) -> Option<String> {
        let layer = *ui.tree.layers(step).last()?;
        let data = self.files.read(layer, path).await.unwrap()?;
        Some(String::from_utf8(data).unwrap().trim_end().to_string())
    }

    /// One with a yes on file, so that no test but one is about that.
    fn agreed(self) -> Self {
        let set = self.opts.guests.as_ref().unwrap();
        let found = rw_guests::find(set.more[0].clone(), &set.around).unwrap();
        rw_guests::Consents::at(&set.consents).give(&found).unwrap();
        self
    }
}

async fn ready(ui: &mut Ui) {
    let Event::Ready { tree, .. } = ui.next().await else {
        panic!()
    };
    ui.tree = tree;
}

async fn choose(ui: &mut Ui, name: &str) {
    ui.send(Command::SetModel {
        model: Some(name.into()),
        effort: None,
    })
    .await;
    ui.until(|e| matches!(e, Event::ModelChanged { model, .. } if model == "Fake"))
        .await;
}

fn quiet() -> Arc<FakeModel> {
    FakeModel::new(|r| panic!("the model is not asked: {}", last_user(r)))
}

fn said(step: &Step) -> &str {
    match step.messages.first() {
        Some(Message::Assistant { text, .. } | Message::User { text }) => text,
        _ => "",
    }
}

async fn ended_of(ui: &mut Ui, run: RunId) -> RunState {
    let e = ui
        .until(|e| matches!(e, Event::RunChanged { run: r, state, .. } if *r == run && over(state)))
        .await;
    let Event::RunChanged { state, .. } = e else {
        unreachable!()
    };
    state
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_guest_is_the_main_agent_and_its_work_can_be_rewound() {
    let b = bench();
    let mut ui = b.start(&quiet());
    ready(&mut ui).await;
    choose(&mut ui, FAKE).await;
    // Not without a yes, and nothing was started.
    ui.prompt(ROOT, "write a.txt one").await;
    let Event::Ask {
        id,
        question,
        detail,
        more,
        ..
    } = ui.until(|e| matches!(e, Event::Ask { .. })).await
    else {
        unreachable!()
    };
    assert_eq!(question, "Let Fake work in this project?");
    // What starts, what it can reach and what it cannot, and the rest for whoever wants it.
    let lines: Vec<&str> = detail.lines().collect();
    assert!(lines[0].starts_with("It starts "), "{detail}");
    assert!(lines[1].starts_with("It reaches ") && lines[1].contains("network"));
    assert!(lines[2].starts_with("It cannot ") && lines[2].contains("/apply"));
    assert!(
        more.contains("network") && more.contains("rewind"),
        "{more}"
    );
    ui.send(Command::Answer { id, yes: false }).await;
    assert_eq!(ui.ended().await, RunState::Failed);
    assert!(ui.errors().contains("you did not agree"));

    ui.prompt(ROOT, "write a.txt one\nsay Done.").await;
    let Event::Ask { id, .. } = ui.until(|e| matches!(e, Event::Ask { .. })).await else {
        unreachable!()
    };
    ui.send(Command::Answer { id, yes: true }).await;
    assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
    let first = ui.tree.steps.last().unwrap().clone();
    assert!(said(&first).contains("Done."));
    assert_eq!(b.text(&ui, first.id, "a.txt").await.as_deref(), Some("one"));
    let edit = ui
        .tree
        .steps
        .iter()
        .find(|s| !s.changes.is_empty())
        .unwrap();
    assert!(
        edit.title.contains("a.txt") && edit.layer.is_some(),
        "{edit:?}"
    );

    // It goes on at once, remembers, and is not asked about again.
    let asked = ui.log.len();
    let (state, second) = ui
        .turn(first.id, "memory\nrun echo two > a.txt; ln -s a.txt l")
        .await;
    assert_eq!(state, DONE, "{}", ui.errors());
    assert!(
        !ui.log[asked..]
            .iter()
            .any(|e| matches!(e, Event::Ask { .. }))
    );
    let all: String = ui
        .tree
        .path(second.id)
        .iter()
        .map(|s| said(&ui.tree.steps[*s as usize]))
        .collect();
    assert!(all.contains("I remember [\"write a.txt one"), "{all}");
    assert_eq!(
        b.text(&ui, second.id, "a.txt").await.as_deref(),
        Some("two")
    );

    // Back to before that: it sees the old files again.
    let (_, third) = ui.turn(first.id, "run cat a.txt; ls").await;
    let path = ui.tree.path(third.id);
    let out = path
        .iter()
        .flat_map(|s| outputs(&ui.tree.steps[*s as usize]))
        .last()
        .unwrap();
    assert!(out.1.contains("one") && !out.1.contains('l'), "{out:?}");
    assert_eq!(
        std::fs::read_to_string(b.project.join("a.txt")).unwrap(),
        "old\n"
    );

    // Applying is possible while it rests, and it can go on after that.
    ui.send(Command::Apply { step: second.id }).await;
    ui.until(|e| matches!(e, Event::Applied { .. })).await;
    assert_eq!(
        std::fs::read_to_string(b.project.join("a.txt")).unwrap(),
        "two\n"
    );
    let (state, _) = ui.turn(second.id, "say still here").await;
    assert_eq!(state, DONE, "{}", ui.errors());

    // Taking it back means being asked again.
    ui.send(Command::ListGuests).await;
    let Event::Guests { list } = ui.until(|e| matches!(e, Event::Guests { .. })).await else {
        unreachable!()
    };
    assert!(list.iter().any(|g| g.id == "own-fake" && g.agreed));
    ui.send(Command::ForgetGuest {
        id: "own-fake".into(),
    })
    .await;
    let e = ui.until(|e| matches!(e, Event::Guests { .. })).await;
    assert!(matches!(e, Event::Guests { list } if list.iter().all(|g| !g.agreed)));
    ui.quit().await;
    drop(b.dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn its_questions_are_the_users() {
    let b = bench().agreed();
    let mut ui = b.start(&quiet());
    ready(&mut ui).await;
    choose(&mut ui, FAKE).await;
    ui.prompt(
        ROOT,
        "ask echo ran > ran.txt\nquestion Which one?|Red|Blue\nsay end",
    )
    .await;
    let Event::Ask { id, detail, .. } = ui.until(|e| matches!(e, Event::Ask { .. })).await else {
        unreachable!()
    };
    assert!(detail.contains("echo ran"), "{detail}");
    let e = ui.next().await;
    assert!(
        matches!(&e, Event::MayAlways { id: i, .. } if *i == id),
        "{e:?}"
    );
    ui.send(Command::AnswerAlways { id }).await;
    ui.until(|e| matches!(e, Event::Answered { id: i } if *i == id))
        .await;
    let Event::Question {
        id,
        question,
        choices,
        ..
    } = ui.until(|e| matches!(e, Event::Question { .. })).await
    else {
        unreachable!()
    };
    assert!(
        question.contains("Which one?") && choices.len() == 2,
        "{question} {choices:?}"
    );
    ui.send(Command::Reply {
        id,
        said: vec!["Blue".into()],
    })
    .await;
    assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
    let last = ui.tree.steps.last().unwrap();
    assert!(said(last).contains("blue"), "{}", said(last));
    assert_eq!(
        b.text(&ui, last.id, "ran.txt").await.as_deref(),
        Some("ran")
    );

    // A question that is open when the run is stopped goes away.
    ui.prompt(last.id, "ask echo never > a.txt").await;
    let Event::Ask { id, run, .. } = ui.until(|e| matches!(e, Event::Ask { .. })).await else {
        unreachable!()
    };
    ui.send(Command::Cancel { run }).await;
    ui.until(|e| matches!(e, Event::Answered { id: i } if *i == id))
        .await;
    assert_eq!(ui.ended().await, RunState::Cancelled);
    ui.quit().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_works_on_a_goal_that_a_command_decides() {
    let b = bench().agreed();
    let mut ui = b.start(&quiet());
    ready(&mut ui).await;
    choose(&mut ui, FAKE).await;
    // The fake does what the lines of its prompt say, and here the failing check says it.
    let check = "/goal check: test -e b.txt || { echo 'write b.txt b'; exit 1; }";
    ui.prompt(ROOT, check).await;
    assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
    let last = ui.tree.steps.last().unwrap().id;
    assert_eq!(b.text(&ui, last, "b.txt").await.as_deref(), Some("b"));
    let rounds = ui.log.iter().filter_map(|e| match e {
        Event::Goal { goal } => Some(goal.as_ref().map(|g| g.round)),
        _ => None,
    });
    assert_eq!(rounds.collect::<Vec<_>>(), [Some(1), Some(2), None]);
    // It has no tool to say so itself.
    ui.prompt(last, "/goal it is fast").await;
    ui.until(
        |e| matches!(e, Event::Error { run: None, text } if text.contains("A guest cannot say")),
    )
    .await;
    ui.quit().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_can_be_told_something_while_it_works() {
    let b = bench().agreed();
    let mut ui = b.start(&quiet());
    ready(&mut ui).await;
    choose(&mut ui, FAKE).await;
    ui.prompt(ROOT, "say Working\nsleep 2\nwrite b.txt b").await;
    ui.until(|e| matches!(e, Event::Text { .. })).await;
    ui.send(Command::Steer {
        run: 1,
        text: "write c.txt c".into(),
    })
    .await;
    ui.until(|e| matches!(e, Event::Queued { steered: true, .. }))
        .await;
    assert_eq!(ended_of(&mut ui, 1).await, DONE, "{}", ui.errors());
    let last = ui.tree.steps.last().unwrap().clone();
    // This one cannot be told anything while it works, so it hears it next.
    assert_eq!(b.text(&ui, last.id, "b.txt").await.as_deref(), Some("b"));
    assert_eq!(b.text(&ui, last.id, "c.txt").await.as_deref(), Some("c"));
    let told = ui
        .tree
        .steps
        .iter()
        .filter(|s| said(s) == "write c.txt c")
        .count();
    assert_eq!(told, 1, "{:#?}", ui.tree.steps);
    ui.quit().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_guest_races_against_the_model() {
    let b = bench().agreed();
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![write("a.txt", "wrong\n")]),
        _ => Act::Say("Done."),
    });
    let mut ui = b.start(&model);
    ready(&mut ui).await;
    ui.send(Command::RaceWith {
        at: ROOT,
        text: "run echo right > a.txt".into(),
        lanes: vec![None, Some(FAKE.into())],
        check: Some("grep -q right a.txt".into()),
    })
    .await;
    let e = ui.until(|e| matches!(e, Event::RaceEnded { .. })).await;
    let Event::RaceEnded { winner, .. } = e else {
        unreachable!()
    };
    let winner = winner.unwrap_or_else(|| panic!("{}", ui.errors()));
    assert_eq!(ui.tree.get(winner).unwrap().run, 2);
    assert_eq!(b.text(&ui, winner, "a.txt").await.as_deref(), Some("right"));
    assert!(
        ui.log
            .iter()
            .any(|e| matches!(e, Event::RunBy { run: 2, who, .. } if who == "Fake"))
    );
    // A name that leads nowhere starts nothing.
    ui.send(Command::RaceWith {
        at: ROOT,
        text: "x".into(),
        lanes: vec![Some("guest:nobody".into())],
        check: None,
    })
    .await;
    ui.until(|e| matches!(e, Event::Error { text, .. } if text.contains("no guest `nobody`")))
        .await;
    ui.quit().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_guest_helps_the_model_and_works_in_workflows() {
    let mut b = bench().agreed();
    let dir = b.dir.path().to_path_buf();
    let flows = b.project.join(".rewind/workflows");
    std::fs::create_dir_all(&flows).unwrap();
    let script = "export const meta = { name: 'team', description: 'Both' }\n\
                  await agent('run echo guest > g.txt; ln -s g.txt link; chmod +x a.txt', {agentType: 'guest:own-fake'})\n\
                  return await agent('look')";
    std::fs::write(flows.join("team.js"), script).unwrap();
    let project = b.project.clone();
    b.opts.workflows = Some(Workflows {
        library: Arc::new(move || {
            rw_flow::Library::new(&project, Path::new("/nowhere"), Path::new("/nowhere/c"))
        }),
        folder: dir.join("s/workflows"),
    });
    let model = FakeModel::new(|r| {
        match (last_user(r).lines().next().unwrap_or(""), results(r).len()) {
            ("go", 0) => {
                let task = r.tools.iter().find(|t| t.name == "task").unwrap();
                assert!(
                    task.description.contains("guest:own-fake"),
                    "{}",
                    task.description
                );
                let args = json!({"title": "t", "prompt": "write a.txt helped\nsay Report.", "agent": FAKE});
                Act::Call(vec![("task", args), bash("cat a.txt")])
            }
            ("go", _) => {
                let out = results(r);
                assert!(
                    out[0].contains("Report.") && out[0].contains("now in yours: a.txt"),
                    "{out:?}"
                );
                assert!(out[1].starts_with("helped"), "{out:?}");
                Act::Say("Done.")
            }
            ("look", 0) => Act::Call(vec![bash(
                "cat link; readlink link; [ -x a.txt ] && echo program",
            )]),
            ("look", _) => {
                assert!(
                    results(r)[0].starts_with("guest\ng.txt\nprogram"),
                    "{:?}",
                    results(r)
                );
                Act::Say("Seen.")
            }
            other => panic!("{other:?}"),
        }
    });
    let mut ui = b.start(&model);
    ready(&mut ui).await;
    ui.prompt(ROOT, "go").await;
    assert_eq!(ended_of(&mut ui, 1).await, DONE, "{}", ui.errors());
    let at = ui.tree.steps.last().unwrap().id;

    ui.send(Command::StartWorkflow {
        at,
        name: "team".into(),
        args: None,
        budget: None,
    })
    .await;
    let Event::Ask { id, .. } = ui.until(|e| matches!(e, Event::Ask { .. })).await else {
        unreachable!()
    };
    ui.send(Command::Answer { id, yes: true }).await;
    let e = ui.until(|e| matches!(e, Event::WorkflowEnded { .. })).await;
    let Event::WorkflowEnded { state, step, .. } = e else {
        unreachable!()
    };
    assert_eq!(state, DONE, "{}", ui.errors());
    let step = ui.tree.get(step.unwrap()).unwrap();
    assert!(said(step).contains("Seen."), "{}", said(step));
    assert_eq!(step.changes.len(), 3, "{:?}", step.changes);
    assert_eq!(b.text(&ui, step.id, "link").await.as_deref(), Some("guest"));
    let who = |e: &Event| matches!(e, Event::WorkflowAgent { who, .. } if who == "Fake");
    assert!(ui.log.iter().any(who));
    ui.quit().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_goes_wrong_is_said_and_what_was_done_is_kept() {
    let b = bench().agreed();
    let mut ui = b.start(&quiet());
    ready(&mut ui).await;
    ui.send(Command::SetModel {
        model: Some("guest:codex".into()),
        effort: None,
    })
    .await;
    ui.until(|e| matches!(e, Event::Error { text, .. } if text == "Codex is not installed."))
        .await;
    choose(&mut ui, FAKE).await;
    let (state, _) = ui.turn(ROOT, "write a.txt kept\ndie 3").await;
    assert_eq!(state, RunState::Failed);
    assert!(
        ui.errors().contains("segmentation fault"),
        "{}",
        ui.errors()
    );
    let last = ui.tree.steps.last().unwrap().id;
    assert_eq!(b.text(&ui, last, "a.txt").await.as_deref(), Some("kept"));
    let (state, _) = ui.turn(last, "fail auth").await;
    assert_eq!(state, RunState::Failed);
    assert!(ui.errors().contains("not signed in"), "{}", ui.errors());
    // It starts again without being told to.
    let (state, _) = ui.turn(last, "say back").await;
    assert_eq!(state, DONE, "{}", ui.errors());
    ui.send(Command::Action {
        at: last,
        name: "guests".into(),
        args: String::new(),
    })
    .await;
    let Event::Notice { text, .. } = ui
        .until(|e| matches!(e, Event::Notice { title, .. } if title == "Guests"))
        .await
    else {
        unreachable!()
    };
    assert!(text.contains("own-fake, you agreed"), "{text}");
    ui.quit().await;
}

/// The words and files of one agent never go to another one because the user said something about them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_comment_on_the_work_of_a_guest_goes_to_that_guest() {
    let b = bench().agreed();
    let model = FakeModel::new(|r| {
        assert_eq!(last_user(r).lines().next(), Some("write a.txt one"));
        Act::Say("Done.")
    });
    let mut ui = b.start(&model);
    ready(&mut ui).await;
    ui.send(Command::RaceWith {
        at: ROOT,
        text: "write a.txt one".into(),
        lanes: vec![None, Some(FAKE.into())],
        check: None,
    })
    .await;
    ui.until(|e| matches!(e, Event::RaceEnded { .. })).await;
    for round in 0..2 {
        let text = format!("run cat a.txt; echo {round} > b.txt");
        ui.send(Command::Steer { run: 2, text }).await;
        assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
        let last = ui.tree.steps.last().unwrap().clone();
        let round = round.to_string();
        assert_eq!(b.text(&ui, last.id, "a.txt").await.as_deref(), Some("one"));
        assert_eq!(b.text(&ui, last.id, "b.txt").await, Some(round));
        assert!(ui.log.iter().any(
            |e| matches!(e, Event::RunBy { run, who, .. } if *run == last.run && who == "Fake")
        ));
        // The same after the program was closed and opened.
        ui.quit().await;
        ui = b.start(&model);
        ready(&mut ui).await;
    }
    ui.quit().await;
}

/// A guest reads the files as they are, so a placeholder would only end up in one of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_guest_gets_no_placeholders() {
    let b = bench().agreed();
    let password = "8Kd2-vQz7";
    std::fs::write(b.project.join(".env"), format!("DB_PASSWORD={password}\n")).unwrap();
    let model = FakeModel::new(move |r| {
        assert!(!format!("{:?}", r.messages).contains(password));
        match results(r).len() {
            0 => Act::Call(vec![("read", json!({"path": ".env"}))]),
            1 => {
                let at = results(r)[0].find("HIDDEN_password_").unwrap();
                let place = &results(r)[0][at..at + 28];
                let prompt = format!("write a.txt {place}\nsay It is {place}.");
                let args = json!({"title": "t", "prompt": prompt, "agent": FAKE});
                Act::Call(vec![("task", args)])
            }
            _ => Act::Say("Done."),
        }
    });
    let mut ui = b.start(&model);
    ready(&mut ui).await;
    ui.prompt(ROOT, "go").await;
    assert_eq!(ended_of(&mut ui, 1).await, DONE, "{}", ui.errors());
    let last = ui.tree.steps.last().unwrap().id;
    assert_eq!(b.text(&ui, last, "a.txt").await.as_deref(), Some(password));
    ui.quit().await;
}
