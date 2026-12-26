//! What keys, pastes and clicks do, from the outside.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{Terminal, backend::TestBackend};
use rw_core::*;
use rw_tui::{App, At, Clip, Colors, Effect, HomeLook, Mode, UiOptions, draw};
use serde_json::json;
use std::time::Duration;

const NONE: KeyModifiers = KeyModifiers::NONE;
const CTRL: KeyModifiers = KeyModifiers::CONTROL;

struct Ui {
    app: App,
    term: Terminal<TestBackend>,
}

fn step(
    id: StepId,
    parent: Option<StepId>,
    kind: StepKind,
    messages: Vec<Message>,
    files: &[&str],
) -> Step {
    let change = |p: &&str| Change {
        path: p.into(),
        kind: ChangeKind::Modified,
        added: 1,
        removed: 0,
        by_shell: false,
    };
    Step {
        id,
        parent,
        run: 1,
        kind,
        title: format!("title {id}"),
        messages,
        layer: (!files.is_empty()).then_some(id),
        changes: files.iter().map(change).collect(),
        usage: Usage::default(),
        at: 0,
        took_ms: 0,
        typed: None,
    }
}

fn root() -> Tree {
    Tree {
        steps: vec![step(0, None, StepKind::Root, vec![], &[])],
    }
}

/// A prompt, and a reply that changed two files.
fn worked() -> Tree {
    let mut t = root();
    t.steps.push(step(
        1,
        Some(0),
        StepKind::User,
        vec![Message::User { text: "go".into() }],
        &[],
    ));
    let said = Message::Assistant {
        text: "A word about src/parser.rs here.".into(),
        calls: vec![],
        opaque: None,
    };
    t.steps.push(step(
        2,
        Some(1),
        StepKind::Model,
        vec![said],
        &["a.rs", "b c.rs"],
    ));
    t
}

fn ran(id: StepId, line: &str, ok: bool) -> Step {
    let call = ToolCall {
        id: format!("c{id}"),
        name: "bash".into(),
        args: json!({ "command": line }),
    };
    let out = Message::Tool {
        call_id: call.id.clone(),
        output: String::new(),
        ok,
    };
    let said = Message::Assistant {
        text: String::new(),
        calls: vec![call],
        opaque: None,
    };
    step(
        id,
        Some(id - 1),
        StepKind::Model,
        vec![said, out],
        &["a.rs"],
    )
}

impl Ui {
    fn new(tree: Tree) -> Ui {
        Ui::with(tree, UiOptions::default())
    }
    fn with(tree: Tree, opts: UiOptions) -> Ui {
        let look = HomeLook {
            theme: "off".into(),
            ..Default::default()
        };
        let opts = UiOptions {
            theme: Mode::Dark,
            colors: Colors::True,
            look,
            ..opts
        };
        let mut app = opts.app();
        app.update(Event::Ready {
            project: "/work/demo".into(),
            model: "model-x".into(),
            tree,
        });
        let mut ui = Ui {
            app,
            term: Terminal::new(TestBackend::new(110, 34)).unwrap(),
        };
        ui.rest();
        ui
    }
    fn press(&mut self, code: KeyCode, mods: KeyModifiers) -> Vec<Command> {
        let c = self.app.on_key(KeyEvent::new(code, mods));
        self.frame();
        // What the conversation asks for to draw itself is not meant here.
        c.into_iter()
            .filter(|c| !matches!(c, Command::Diff { .. }))
            .collect()
    }
    fn key(&mut self, code: KeyCode) -> Vec<Command> {
        self.press(code, NONE)
    }
    fn write(&mut self, text: &str) {
        for c in text.chars() {
            self.key(KeyCode::Char(c));
        }
    }
    fn say(&mut self, text: &str) -> Vec<Command> {
        self.write(text);
        self.key(KeyCode::Enter)
    }
    fn answer(&mut self, n: char) -> Vec<Command> {
        self.key(KeyCode::Char(n));
        self.key(KeyCode::Enter)
    }
    fn send(&mut self, e: Event) {
        self.app.update(e);
        self.frame();
    }
    fn start(&mut self, run: RunId, from: StepId, race: Option<u32>, lane: u32) {
        self.send(Event::RunStarted {
            run,
            from,
            race,
            lane,
        });
    }
    fn state(&mut self, run: RunId, state: RunState) {
        self.send(Event::RunChanged {
            run,
            state,
            note: String::new(),
        });
    }
    fn frame(&mut self) {
        self.app.tick(Duration::from_millis(16));
        self.term.draw(|f| draw(&mut self.app, f)).unwrap();
    }
    fn rest(&mut self) {
        (0..62).for_each(|_| self.frame());
    }
    fn screen(&self) -> String {
        let b = self.term.backend().buffer();
        let row = |r: &[ratatui::buffer::Cell]| {
            r.iter()
                .map(|c| c.symbol())
                .collect::<String>()
                .trim_end()
                .to_string()
        };
        b.content()
            .chunks(b.area.width as usize)
            .map(|r| row(r) + "\n")
            .collect()
    }
    #[track_caller]
    fn sees(&self, text: &str) {
        assert!(
            self.screen().contains(text),
            "{text:?} is not in\n{}",
            self.screen()
        );
    }
    #[track_caller]
    fn lacks(&self, text: &str) {
        assert!(
            !self.screen().contains(text),
            "{text:?} is in\n{}",
            self.screen()
        );
    }
}

fn question(id: u32, choices: &[&str], several: bool, typed: bool) -> Event {
    let choices = choices
        .iter()
        .map(|c| Choice {
            label: c.to_string(),
            about: String::new(),
        })
        .collect();
    Event::Question {
        id,
        run: 7,
        question: "Which colour?".into(),
        detail: String::new(),
        choices,
        several,
        typed,
    }
}

#[test]
fn a_question_with_choices_is_answered_by_mark_and_enter() {
    let mut ui = Ui::new(worked());
    ui.start(7, 2, None, 0);
    ui.send(question(1, &["Red", "Blue"], false, true));
    ui.rest();
    ui.sees("3  Something else");
    assert!(ui.key(KeyCode::Char('2')).is_empty(), "a number only marks");
    ui.sees("▸ 2  Blue");
    assert!(
        matches!(&ui.key(KeyCode::Enter)[..], [Command::Reply { id: 1, said }] if said == &["Blue"])
    );

    ui.send(question(2, &["Red", "Blue"], false, true));
    ui.rest();
    assert!(ui.answer('3').is_empty());
    assert!(
        matches!(&ui.say("no, green")[..], [Command::Reply { id: 2, said }] if said == &["no, green"])
    );

    ui.send(question(3, &["Red", "Blue", "Grey"], true, false));
    ui.rest();
    ui.write("31");
    ui.sees("● Grey");
    assert!(
        matches!(&ui.key(KeyCode::Enter)[..], [Command::Reply { id: 3, said }] if said == &["Red", "Grey"])
    );

    // Without choices, what is written is the answer, but not what was begun before it came.
    ui.send(question(4, &[], false, true));
    ui.rest();
    assert!(matches!(&ui.say("teal")[..], [Command::Reply { id: 4, said }] if said == &["teal"]));
    ui.write("and also");
    ui.send(question(5, &[], false, true));
    ui.rest();
    ui.write(" this");
    ui.rest();
    assert_eq!(ui.app.editor.text(), "and also this");
    ui.key(KeyCode::Down);
    ui.key(KeyCode::Enter);
    assert!(matches!(&ui.say("pink")[..], [Command::Reply { id: 5, said }] if said == &["pink"]));
    assert_eq!(ui.app.editor.text(), "and also this");
}

#[test]
fn what_was_answered_stays_in_view() {
    let mut tree = worked();
    let call = ToolCall {
        id: "q".into(),
        name: "ask".into(),
        args: json!({"question": "Which database?", "choices": ["Postgres", "SQLite"]}),
    };
    let answer = Message::Tool {
        call_id: call.id.clone(),
        output: "The user chose: SQLite".into(),
        ok: true,
    };
    let said = Message::Assistant {
        text: String::new(),
        calls: vec![call],
        opaque: None,
    };
    tree.steps
        .push(step(3, Some(2), StepKind::Model, vec![said, answer], &[]));
    let ui = Ui::new(tree);
    ui.sees("Asked Which database?");
    ui.sees("You chose SQLite");
}

#[test]
fn a_command_of_ones_own_shows_what_was_typed() {
    let mut tree = root();
    let text = "Look over the prices of eggs.\n\nSay what you found.".to_string();
    let mut asked = step(
        1,
        Some(0),
        StepKind::User,
        vec![Message::User { text }],
        &[],
    );
    asked.typed = Some("/prices eggs".into());
    tree.steps.push(asked);
    let mut ui = Ui::new(tree);
    ui.sees("/prices eggs");
    ui.lacks("Say what you found.");
    ui.press(KeyCode::Char('o'), CTRL);
    ui.sees("/prices eggs");
    ui.sees("Say what you found.");
    ui.press(KeyCode::Char('o'), CTRL);
    ui.say("/undo");
    assert_eq!(ui.app.editor.text(), "/prices eggs");
}

#[test]
fn what_the_engine_tells_the_model_is_no_prompt() {
    let mut tree = worked();
    let text = "[Rewind: goal, round 2 of 10]\nYou stopped too early.".to_string();
    let round = vec![Message::User { text }];
    let mut round = step(3, Some(2), StepKind::User, round, &[]);
    round.title = "Goal, round 2 of 10".into();
    tree.steps.push(round);
    let mut ui = Ui::new(tree);
    ui.sees("  Goal, round 2 of 10");
    ui.lacks("▸ Goal, round 2");
    ui.lacks("You stopped too early.");
    ui.press(KeyCode::Char('o'), CTRL);
    ui.sees("You stopped too early.");
}

#[test]
fn what_the_user_stopped_did_not_fail() {
    let mut tree = worked();
    let call = ToolCall {
        id: "s".into(),
        name: "bash".into(),
        args: json!({"command": "sleep 9"}),
    };
    let stopped = Message::Tool {
        call_id: call.id.clone(),
        output: "halfway\n[cancelled by user]".into(),
        ok: false,
    };
    let said = Message::Assistant {
        text: String::new(),
        calls: vec![call],
        opaque: None,
    };
    tree.steps
        .push(step(3, Some(2), StepKind::Model, vec![said, stopped], &[]));
    let ui = Ui::new(tree);
    ui.sees("Ran sleep 9  stopped");
    ui.sees("halfway");
    ui.lacks("failed");
    ui.lacks("cancelled");
}

#[test]
fn a_question_can_be_answered_before_all_of_it_is_read() {
    let mut ui = Ui::new(worked());
    ui.start(7, 2, None, 0);
    let more: Vec<String> = (1..=30).map(|n| format!("Detail {n}")).collect();
    ui.send(Event::Ask {
        id: 1,
        run: 7,
        question: "Let Fake work in this project?".into(),
        detail: "It starts   fake --acp".into(),
        more: more.join("\n"),
    });
    (0..30).for_each(|_| ui.frame());
    ui.sees("It starts   fake --acp");
    ui.sees("space shows more");
    ui.lacks("Detail 1");
    ui.key(KeyCode::Char(' '));
    ui.sees("Detail 1");
    ui.sees("space reads on");
    // The answers stay in their place while it is read, and the end is the end.
    ui.sees("2  No");
    (0..20).for_each(|_| drop(ui.key(KeyCode::Char(' '))));
    ui.sees("Detail 30");
    ui.key(KeyCode::PageUp);
    ui.lacks("Detail 30");
    assert!(matches!(
        &ui.answer('1')[..],
        [Command::Answer { id: 1, yes: true }]
    ));
}

#[test]
fn a_model_that_is_not_there_leaves_everything_as_it_was() {
    let mut ui = Ui::new(worked());
    ui.say("/model x/y");
    ui.send(Event::Error {
        run: None,
        text: "Unknown provider \"x\" in \"x/y\".\nA long story".into(),
    });
    ui.sees("Unknown provider \"x\" in \"x/y\". /connect shows who has models");
    ui.lacks("A long story");
}

fn goal(round: u32) -> Event {
    Event::Goal {
        goal: Some(GoalInfo {
            run: 7,
            text: "make test".into(),
            check: true,
            round,
            rounds: 10,
        }),
    }
}

#[test]
fn a_goal_is_in_view_while_it_is_on() {
    let mut ui = Ui::new(worked());
    ui.send(Event::Actions {
        list: vec![Action {
            name: "goal".into(),
            about: "Work until this is reached".into(),
            args: "[text]".into(),
            source: "built in".into(),
        }],
    });
    let action = |c: &[Command], want: &str| matches!(c, [Command::Action { name, args, .. }] if name == "goal" && args == want);
    assert!(action(
        &ui.say("/goal check: make test"),
        "check: make test"
    ));
    ui.start(7, 2, None, 0);
    ui.state(7, RunState::Thinking);
    ui.send(goal(1));
    ui.sees("goal, round 1 of 10");
    ui.send(goal(2));
    ui.sees("goal, round 2 of 10");
    // Another one has to wait, but this one can be looked at and ended.
    assert!(ui.say("/goal something else").is_empty());
    assert!(action(&ui.say("/goal"), ""));
    assert!(action(&ui.say("/goal off"), "off"));
    ui.send(Event::Goal { goal: None });
    ui.lacks("goal, round");
}

#[test]
fn a_loop_says_when_it_goes_on_and_esc_ends_it() {
    let mut ui = Ui::new(worked());
    ui.send(Event::Actions {
        list: vec![Action {
            name: "loop".into(),
            about: "Send a prompt again and again".into(),
            args: "[<interval> <prompt>|off]".into(),
            source: "built in".into(),
        }],
    });
    let action = |c: &[Command], want: &str| matches!(c, [Command::Action { name, args, .. }] if name == "loop" && args == want);
    assert!(action(&ui.say("/loop 10m check it"), "10m check it"));
    let info = |round, next| Event::Loop {
        info: Some(LoopInfo {
            text: "check it".into(),
            every: 600,
            round,
            rounds: 24,
            next,
        }),
    };
    ui.send(info(1, None));
    ui.start(7, 2, None, 0);
    ui.state(7, RunState::Thinking);
    ui.sees("loop, round 1 of 24");
    // The first esc stops the round, for which the engine ends the loop as well.
    assert!(matches!(
        &ui.key(KeyCode::Esc)[..],
        [Command::Cancel { run: 7 }]
    ));
    ui.state(7, RunState::Done { passed: None });
    ui.send(info(1, Some(now_ms() + 600_000)));
    ui.sees("Round 2 of 24 at ");
    ui.sees("check it  esc ends the loop");
    assert!(action(&ui.say("/loop"), ""));
    assert!(action(&ui.key(KeyCode::Esc), "off"));
    ui.send(Event::Loop { info: None });
    ui.lacks("ends the loop");
    assert!(ui.key(KeyCode::Esc).is_empty());
}

#[test]
fn undo_goes_back_to_what_the_user_said_and_not_to_a_round() {
    let mut tree = worked();
    let text = "[Rewind: goal, round 2 of 10]\nIt fails.".to_string();
    let round = vec![Message::User { text }];
    tree.steps
        .push(step(3, Some(2), StepKind::User, round, &[]));
    let mut ui = Ui::new(tree);
    ui.say("/undo");
    assert_eq!(ui.app.at, At::Step(ROOT));
    assert_eq!(ui.app.editor.text(), "go");
}

#[test]
fn what_a_command_asks_can_be_answered_soon() {
    let mut ui = Ui::new(worked());
    ui.send(Event::Applied {
        step: 2,
        id: "x".into(),
        files: 2,
    });
    ui.say("/unapply");
    (0..30).for_each(|_| ui.frame());
    assert!(matches!(&ui.answer('1')[..], [Command::Unapply { id }] if id == "x"));
}

#[test]
fn always_is_an_answer_of_its_own() {
    let mut ui = Ui::new(worked());
    ui.start(7, 2, None, 0);
    ui.send(Event::Ask {
        id: 1,
        run: 7,
        question: "Allow it?".into(),
        detail: String::new(),
        more: String::new(),
    });
    ui.send(Event::MayAlways {
        id: 1,
        about: "this command".into(),
    });
    ui.rest();
    ui.sees("1  Yes\n  2  Yes, and do not ask again: this command\n  3  No\n");
    // Up and enter, which also bring back and send the last prompt, agree to nothing.
    assert!(ui.key(KeyCode::Up).is_empty());
    ui.sees("▸ 3  No");
    assert!(matches!(
        ui.answer('2')[..],
        [Command::AnswerAlways { id: 1 }]
    ));
    ui.send(Event::Ask {
        id: 2,
        run: 7,
        question: "Allow it?".into(),
        detail: String::new(),
        more: String::new(),
    });
    ui.send(Event::MayAlways {
        id: 2,
        about: "the network for all commands until you quit".into(),
    });
    ui.rest();
    ui.sees("2  Yes, until I quit: the network for all commands");
    assert!(matches!(
        ui.answer('3')[..],
        [Command::Answer { id: 2, yes: false }]
    ));
}

#[test]
fn a_message_passed_on_stays_until_it_is_read() {
    let mut ui = Ui::new(worked());
    ui.start(7, 2, None, 0);
    ui.say("then update the changelog");
    ui.say("please skip the docs");
    // Only the one written last.
    let sent = ui.key(KeyCode::Enter);
    assert!(
        matches!(&sent[..], [Command::Steer { run: 7, text }] if text == "please skip the docs"),
        "{sent:?}"
    );
    (0..8).for_each(|_| ui.rest());
    ui.sees("sent  please skip the docs   read at its next step");
    ui.sees("next  then update the changelog");
    ui.send(Event::Queued {
        run: 7,
        text: "please skip the docs".into(),
        steered: true,
    });
    ui.rest();
    ui.lacks("please skip the docs");
}

#[test]
fn lanes_of_a_race_are_chosen() {
    let mut ui = Ui::new(worked());
    let asked = ui.say("/race");
    assert!(asked.is_empty(), "{asked:?}");
    ui.rest();
    ui.sees("The smallest change that passes the check wins");
    ui.sees("Lanes    ‹ 3 ›");
    ui.sees("What should the lanes try?");
    ui.sees("none yet, so no lane can win");
    ui.sees("← → number   enter write the prompt   esc cancel");
    ui.lacks("▸ What should");
    ui.key(KeyCode::Right);
    ui.sees("Lanes    ‹ 4 ›");
    ui.key(KeyCode::Left);
    ui.key(KeyCode::Down);
    ui.key(KeyCode::Down);
    let asked = ui.key(KeyCode::Enter);
    assert!(matches!(asked[..], [Command::ListGuests]), "{asked:?}");
    ui.sees("Who runs lane 2?");
    let guest = GuestInfo {
        id: "claude".into(),
        name: "Claude Code".into(),
        path: "/usr/bin/claude".into(),
        agreed: false,
        cost: "your plan".into(),
        sign_in: String::new(),
        heads_up: vec![],
    };
    ui.send(Event::Guests { list: vec![guest] });
    ui.sees("asks you first; your plan");
    ui.write("claude");
    ui.key(KeyCode::Enter);
    // Back in the list, on the next lane, and there another model by its name.
    ui.key(KeyCode::Enter);
    ui.sees("Who runs lane 3?");
    ui.write("other/model");
    ui.key(KeyCode::Enter);
    ui.rest();
    ui.sees("Lane 2   Claude Code");
    ui.sees("Lane 3   other/model");
    // What is still missing is next, and nothing but the first line sends the user on.
    ui.sees("▸ Check");
    ui.sees("← → number   enter change   esc cancel");
    // Writing closes the list and is the prompt.
    ui.write("Fix");
    ui.rest();
    ui.sees("Race of 3 lanes: model-x, Claude Code, other/model");
    let sent = ui.say(" it");
    let want = [
        None,
        Some("guest:claude".to_string()),
        Some("other/model".into()),
    ];
    assert!(
        matches!(&sent[..], [Command::RaceWith { at: 2, text, lanes, .. }] if text == "Fix it" && lanes[..] == want),
        "{sent:?}"
    );
    ui.send(Event::StepAdded {
        step: step(3, Some(2), StepKind::User, vec![], &[]),
    });
    for lane in 0..3 {
        ui.start(10 + lane, 3, Some(1), lane);
    }
    ui.send(Event::RunBy {
        run: 11,
        who: "Claude Code".into(),
        name: None,
        guest: true,
    });
    ui.rest();
    ui.sees("Lane 2 Claude Code");
    // What is asked meanwhile is for the winner.
    assert!(ui.say("now the docs").is_empty());
    for lane in 0..3 {
        let mut s = step(4 + lane, Some(3), StepKind::Model, vec![], &[]);
        s.run = 10 + lane;
        ui.send(Event::StepAdded { step: s });
        ui.state(
            10 + lane,
            RunState::Done {
                passed: Some(lane == 1),
            },
        );
    }
    ui.app.take_commands();
    ui.send(Event::RaceEnded {
        race: 1,
        winner: Some(5),
    });
    let sent = ui.app.take_commands();
    assert!(
        sent.iter()
            .any(|c| matches!(c, Command::Prompt { at: 5, text } if text == "now the docs")),
        "{sent:?}"
    );
}

/// A race of three with the prompt as step 3, lane 1 in view.
fn race_seen_from_a_lane() -> Ui {
    let mut ui = Ui::new(worked());
    ui.say("/race 3 cargo test");
    ui.say("Fix it");
    ui.send(Event::StepAdded {
        step: step(3, Some(2), StepKind::User, vec![], &[]),
    });
    for lane in 0..3 {
        ui.start(10 + lane, 3, Some(1), lane);
    }
    ui.press(KeyCode::Char('1'), KeyModifiers::ALT);
    assert_eq!(ui.app.at, At::Live(10));
    for lane in 0..3 {
        let mut s = ran(4 + lane, "ls", true);
        s.parent = Some(3);
        s.run = 10 + lane;
        ui.send(Event::StepAdded { step: s });
        let passed = Some(lane == 1);
        ui.state(10 + lane, RunState::Done { passed });
    }
    assert_eq!(ui.app.at, At::Step(4));
    ui
}

const LANE_2: Event = Event::RaceEnded {
    race: 1,
    winner: Some(5),
};

#[test]
fn apply_takes_the_winner_also_when_a_losing_lane_was_watched() {
    let mut ui = race_seen_from_a_lane();
    ui.send(LANE_2);
    ui.rest();
    ui.sees("Lane 2 won, you are in it now. /apply reviews it");
    assert_eq!(ui.app.at, At::Step(5));
    let asked = ui.say("/apply");
    assert!(
        matches!(asked[..], [Command::PlanApply { step: 5 }]),
        "{asked:?}"
    );

    // What was asked for meanwhile goes to the winner, and the line says so.
    let mut ui = race_seen_from_a_lane();
    ui.app.queued.push("now the docs".into());
    ui.app.take_commands();
    ui.send(LANE_2);
    let sent = ui.app.take_commands();
    assert!(
        sent.iter()
            .any(|c| matches!(c, Command::Prompt { at: 5, .. })),
        "{sent:?}"
    );
    ui.rest();
    ui.sees("Lane 2 won. Your next message went to it");
}

#[test]
fn a_race_that_ends_moves_nobody_who_is_elsewhere() {
    // On the tape, where the step was chosen.
    let mut ui = race_seen_from_a_lane();
    ui.key(KeyCode::Left);
    let at = ui.app.at;
    ui.send(LANE_2);
    ui.rest();
    assert_eq!(ui.app.at, at);
    ui.sees("Lane 2 won the race with step 5");
    ui.lacks("you are in it");
}

#[test]
fn a_sentence_is_no_model() {
    let mut ui = Ui::new(worked());
    ui.say("/race");
    ui.key(KeyCode::Down);
    ui.key(KeyCode::Enter);
    ui.write("fix the tests please");
    ui.sees("Nothing found for fix the tests please");
    assert!(ui.key(KeyCode::Enter).is_empty());
    ui.key(KeyCode::Tab);
    assert_eq!(ui.app.editor.text(), "fix the tests please");
    ui.key(KeyCode::Esc);
    ui.sees("▸ Lane 1");
    ui.lacks("fix the tests");

    let mut ui = Ui::new(worked());
    let sent = ui.say("/model fix the tests");
    assert!(sent.is_empty(), "{sent:?}");
    ui.sees("No model has that name. /model lists them");
    let sent = ui.say("/model other/model");
    assert!(matches!(&sent[..], [Command::SetModel { model: Some(m), .. }] if m == "other/model"));
}

#[test]
fn a_race_offers_the_last_test_and_esc_cancels_it() {
    let mut t = worked();
    t.steps.push(ran(3, "python3 -m unittest", false));
    t.steps.push(ran(4, "cargo test | tail -3", true));
    t.steps.push(ran(5, "ls", true));
    let mut ui = Ui::new(t);
    ui.say("/race");
    ui.sees("Check    python3 -m unittest");
    ui.key(KeyCode::Esc);
    ui.rest();
    ui.lacks("Race");
    let sent = ui.say("go");
    assert!(matches!(&sent[..], [Command::Prompt { .. }]), "{sent:?}");
}

#[test]
fn a_race_still_takes_everything_in_one_line() {
    let mut ui = Ui::new(worked());
    ui.say("/race 2 cargo test");
    ui.rest();
    ui.sees("Race of 2 lanes, checked with cargo test");
    assert!(
        matches!(&ui.say("go")[..], [Command::Race { lanes: 2, check: Some(c), .. }] if c == "cargo test")
    );
    let mut ui = Ui::new(worked());
    ui.start(7, 2, None, 0);
    ui.say("/race 2");
    ui.sees("Wait for this to finish");
}

#[test]
fn a_failed_test_is_not_forgotten() {
    let mut t = worked();
    t.steps.push(ran(3, "cargo test", false));
    t.steps.push(ran(4, "echo hello > note.txt", true));
    let hint = "/apply review the changes";
    let mut ui = Ui::new(t.clone());
    ui.lacks(hint);
    ui.sees("← back in time");
    // A pipe that ends well does not say that the test passed.
    t.steps.push(ran(5, "cargo test | tail -3", true));
    Ui::new(t.clone()).lacks(hint);
    t.steps.push(ran(6, "cargo test", true));
    Ui::new(t).sees(hint);
    ui.send(Event::Checked {
        step: 4,
        command: "make".into(),
        passed: true,
        note: String::new(),
    });
    ui.rest();
    ui.sees(hint);
}

#[test]
fn leaving_names_what_was_not_applied() {
    let mut ui = Ui::new(worked());
    assert!(ui.press(KeyCode::Char('c'), CTRL).is_empty());
    ui.rest();
    ui.sees("2 changed files are not in your folder yet. ctrl+c again leaves");
    let mut ui = Ui::new(worked());
    ui.send(Event::Applied {
        step: 2,
        id: "x".into(),
        files: 2,
    });
    ui.press(KeyCode::Char('c'), CTRL);
    ui.rest();
    ui.lacks("not in your folder");
}

#[test]
fn some_files_can_be_applied_without_the_others() {
    let mut ui = Ui::new(worked());
    let change = |p: &str| Change {
        path: p.into(),
        kind: ChangeKind::Modified,
        added: 1,
        removed: 0,
        by_shell: false,
    };
    let plan = ApplyPlan {
        changes: vec![change("a.rs"), change("b c.rs"), change("mine.rs")],
        ..Default::default()
    };
    ui.say("/apply");
    ui.send(Event::ApplyPlanned {
        step: 2,
        plan: plan.clone(),
    });
    ui.rest();
    ui.sees("Apply 3 files to demo?");
    ui.answer('2');
    ui.sees("Which files should be applied?");
    ui.key(KeyCode::Char(' '));
    ui.sees("○  a.rs");
    ui.key(KeyCode::Enter);
    ui.rest();
    ui.sees("Apply 2 files to demo?");
    let sent = ui.answer('1');
    assert!(
        matches!(&sent[..], [Command::Action { at: 2, name, args }] if name == "apply-only" && args == "b\\ c.rs mine.rs"),
        "{sent:?}"
    );

    // One file that both changed does not hold back the others.
    let mut ui = Ui::new(worked());
    ui.say("/apply");
    ui.send(Event::ApplyPlanned {
        step: 2,
        plan: ApplyPlan {
            conflicts: vec!["mine.rs".into()],
            ..plan
        },
    });
    ui.rest();
    ui.sees("Yes, apply the other 2 files");
    assert!(
        matches!(&ui.answer('1')[..], [Command::Action { args, .. }] if args == "a.rs b\\ c.rs")
    );
}

#[test]
fn pictures_come_in_by_paste_and_clipboard() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("bug.png");
    std::fs::write(&file, "x").unwrap();
    let mut ui = Ui::new(worked());
    ui.app.on_paste(&format!("look at {}", file.display()));
    assert_eq!(
        ui.app.editor.text(),
        format!("look at @{} ", file.display())
    );
    ui.frame();
    ui.sees("goes along with your prompt");
    ui.press(KeyCode::Char('u'), CTRL);
    ui.press(KeyCode::Char('v'), CTRL);
    assert!(ui.app.effects.contains(&Effect::Clipboard));
    ui.app.on_clip(Clip::Picture(file.clone()));
    assert_eq!(ui.app.editor.text(), format!("@{} ", file.display()));
    ui.app.on_clip(Clip::Not("There is nothing".into()));
    ui.frame();
    ui.sees("There is nothing");
}

#[test]
fn editor_shell_and_search_are_a_key_away() {
    let mut ui = Ui::new(worked());
    ui.write("draft");
    ui.press(KeyCode::Char('g'), CTRL);
    ui.press(KeyCode::Char('x'), CTRL);
    ui.press(KeyCode::Char('e'), CTRL);
    ui.press(KeyCode::Char('z'), CTRL);
    let edit = Effect::Edit("draft".into());
    assert_eq!(ui.app.effects, [edit.clone(), edit, Effect::Suspend]);
    ui.app.edited(Ok("longer\ndraft\n".into()));
    assert_eq!(ui.app.editor.text(), "longer\ndraft");
    ui.press(KeyCode::Char('f'), CTRL);
    ui.write("PARSER");
    ui.rest();
    ui.sees("▸ A word about src/parser.rs here.");
    ui.key(KeyCode::Enter);
    assert_eq!(ui.app.editor.text(), "longer\ndraft");
}

#[test]
fn a_double_click_takes_a_word() {
    let mut ui = Ui::new(worked());
    let s = ui.screen();
    let (y, line) = s
        .lines()
        .enumerate()
        .find(|l| l.1.contains("src/parser.rs"))
        .unwrap();
    let x = line[..line.find("parser").unwrap()].chars().count() as u16;
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ]
    .repeat(2)
    {
        ui.app.on_mouse(MouseEvent {
            kind,
            column: x,
            row: y as u16,
            modifiers: NONE,
        });
        ui.frame();
    }
    assert!(
        ui.app
            .effects
            .contains(&Effect::Copy("src/parser.rs".into())),
        "{:?}",
        ui.app.effects
    );
}

#[test]
fn a_silent_server_and_a_missing_file_are_named() {
    let mut ui = Ui::new(worked());
    ui.app.set_files(vec!["cart.py".into()]);
    ui.say("look at @card.py");
    ui.frame();
    ui.sees("There is no file card.py here");
    ui.start(7, 2, None, 0);
    ui.send(Event::Text {
        run: 7,
        text: "Six words and then".into(),
    });
    (0..25).for_each(|_| ui.rest());
    ui.sees("No word from the server for 2");
    ui.send(Event::Text {
        run: 7,
        text: " more".into(),
    });
    ui.lacks("No word from the server");
}

#[test]
fn programs_that_keep_running_are_listed_opened_and_stopped() {
    let mut ui = Ui::new(worked());
    let asked = ui.say("/jobs");
    assert!(matches!(asked[..], [Command::ListJobs]), "{asked:?}");
    let job = |id: u32, name: &str, port: u16| JobInfo {
        id,
        run: 1,
        name: name.into(),
        command: "npm run dev".into(),
        ports: vec![port],
        open: vec![],
        since: now_ms() - 125_000,
        last: format!("{name} is ready"),
        ended: None,
        terminal: false,
    };
    let list = vec![job(4, "web", 3000), job(5, "db", 5432)];
    ui.send(Event::Jobs { list });
    ui.rest();
    ui.sees(":3000");
    ui.sees("2 min   web is ready");
    ui.sees("enter opens it in your browser, ctrl+x stops it");
    ui.key(KeyCode::Down);
    let sent = ui.press(KeyCode::Char('x'), CTRL);
    assert!(matches!(sent[..], [Command::StopJob { id: 5 }]), "{sent:?}");
    ui.send(Event::Jobs {
        list: vec![job(4, "web", 3000)],
    });
    ui.rest();
    ui.lacks("5432");
    let sent = ui.key(KeyCode::Enter);
    assert!(matches!(sent[..], [Command::OpenJob { id: 4 }]), "{sent:?}");
}

#[test]
fn the_user_works_a_terminal_of_the_agent_and_hands_it_back() {
    let mut ui = Ui::new(worked());
    let setup = |ended: Option<&str>| JobInfo {
        id: 6,
        run: 1,
        name: "setup".into(),
        command: "npm create vite".into(),
        ports: vec![],
        open: vec![],
        since: now_ms(),
        last: "Project name:".into(),
        ended: ended.map(String::from),
        terminal: true,
    };
    let list = |ended| Event::Jobs {
        list: vec![setup(ended)],
    };
    ui.say("/jobs");
    ui.send(list(None));
    ui.rest();
    ui.sees("enter opens its terminal, ctrl+x stops it");
    let sent = ui.key(KeyCode::Enter);
    let whole = Command::TakeJob {
        id: 6,
        rows: 31,
        columns: 106,
    };
    assert_eq!(format!("{sent:?}"), format!("{:?}", [whole]));
    let piece = |text: &str, inverse| Piece {
        text: text.into(),
        inverse,
        ..Default::default()
    };
    ui.send(Event::Screen {
        id: 6,
        screen: Screen {
            rows: vec![vec![piece("Pick one ", false), piece("\u{202e}vue", true)]],
            cursor: Some((0, 9)),
        },
    });
    ui.rest();
    // What is hidden has a name here, as everywhere.
    ui.sees("setup  you type here, and the agent waits\n  Pick one ");
    ui.lacks("\u{202e}");
    ui.sees("ctrl+] hand it back to the agent");
    // Everything goes to the program, also what means something else here.
    for (code, mods, keys) in [
        (KeyCode::Char('y'), NONE, "y"),
        (KeyCode::Char('/'), NONE, "/"),
        (KeyCode::Char('c'), CTRL, "\u{3}"),
        (KeyCode::Esc, NONE, "\u{1b}"),
        (KeyCode::Up, NONE, "\u{1b}[A"),
        (KeyCode::Right, CTRL, "\u{1b}[1;5C"),
        (KeyCode::Enter, NONE, "\r"),
    ] {
        let sent = ui.press(code, mods);
        assert!(
            matches!(&sent[..], [Command::TypeJob { id: 6, keys: k }] if k == keys),
            "{sent:?}"
        );
    }
    let sent = ui.app.on_paste("a\u{1b}[31m\nb");
    assert!(
        matches!(&sent[..], [Command::TypeJob { keys, .. }] if keys == "a[31m\rb"),
        "{sent:?}"
    );
    // A question comes first, and its answer is not typed into the program.
    ui.send(Event::Ask {
        id: 9,
        run: 1,
        question: "Allow it?".into(),
        detail: String::new(),
        more: String::new(),
    });
    ui.rest();
    ui.sees("Allow it?");
    let sent = ui.answer('1');
    assert!(
        matches!(sent[..], [Command::Answer { id: 9, yes: true }]),
        "{sent:?}"
    );
    ui.rest();
    ui.sees("you type here");
    let sent = ui.press(KeyCode::Char(']'), CTRL);
    assert!(
        matches!(sent[..], [Command::HandBackJob { id: 6 }]),
        "{sent:?}"
    );
    ui.rest();
    ui.lacks("you type here");
    // One that has ended is left with esc.
    ui.say("/jobs");
    ui.send(list(None));
    ui.key(KeyCode::Enter);
    ui.send(list(Some("it ended with exit code 0")));
    ui.rest();
    ui.sees("setup  has ended: it ended with exit code 0");
    let sent = ui.key(KeyCode::Esc);
    assert!(
        matches!(sent[..], [Command::HandBackJob { id: 6 }]),
        "{sent:?}"
    );
}

#[test]
fn keys_of_the_users_own() {
    let own = [
        ("ctrl+s", "/apply"),
        ("f2", "ctrl+u"),
        ("ctrl+t", "none"),
        ("f3", "/nosuch"),
    ];
    let own = own.map(|(a, b)| (a.to_string(), b.to_string()));
    let mut ui = Ui::with(
        worked(),
        UiOptions {
            keys: rw_tui::Bindings::new(&own.into()).unwrap(),
            ..Default::default()
        },
    );
    ui.write("a draft");
    let sent = ui.press(KeyCode::Char('s'), CTRL);
    assert!(
        matches!(sent[..], [Command::PlanApply { step: 2 }]),
        "{sent:?}"
    );
    // While something else is open a command stays away. The draft is still there afterwards.
    assert!(ui.press(KeyCode::Char('s'), CTRL).is_empty());
    ui.key(KeyCode::Esc);
    assert_eq!(ui.app.editor.text(), "a draft");
    ui.key(KeyCode::F(2));
    assert!(ui.app.editor.is_empty());
    // This key does nothing now, and without it the tape opens.
    ui.press(KeyCode::Char('t'), CTRL);
    ui.rest();
    ui.lacks("Start");
    let mut usual = Ui::new(worked());
    usual.press(KeyCode::Char('t'), CTRL);
    usual.rest();
    usual.sees("Start");
    ui.key(KeyCode::F(3));
    ui.sees("There is no /nosuch");
    ui.key(KeyCode::Char('?'));
    ui.rest();
    ui.sees("Your own keys");
}

#[test]
fn a_prompt_says_when_it_was_sent() {
    let mut t = worked();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    // The start of the epoch is another day everywhere.
    t.steps[1].at = 1_000;
    let long = "word ".repeat(40);
    let said = vec![Message::User { text: long.clone() }];
    let mut last = step(3, Some(2), StepKind::User, said, &[]);
    last.at = now.as_millis() as u64;
    t.steps.push(last);
    let mut ui = Ui::new(t);
    let screen = ui.screen();
    let line = |what: &str| screen.lines().find(|l| l.contains(what)).unwrap();
    assert!(line("▸ go").contains(" 1970"), "{screen}");
    let clock = line("▸ word").trim_end().rsplit(' ').next().unwrap();
    let digits = clock.bytes().filter(u8::is_ascii_digit).count();
    assert_eq!((clock.len(), digits), (5, 4), "{clock}");
    // Marked from edge to edge, the time is not copied with it.
    let y = screen.lines().position(|l| l.contains("▸ word")).unwrap() as u16;
    let rows = screen.lines().filter(|l| l.contains("word word")).count() as u16;
    for (kind, column, row) in [
        (MouseEventKind::Down(MouseButton::Left), 0, y),
        (MouseEventKind::Drag(MouseButton::Left), 109, y + rows - 1),
        (MouseEventKind::Up(MouseButton::Left), 109, y + rows - 1),
    ] {
        ui.app.on_mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: NONE,
        });
        ui.frame();
    }
    let copied = Effect::Copy(long.trim_end().into());
    assert!(ui.app.effects.contains(&copied), "{:?}", ui.app.effects);
}

#[test]
fn ignored_files_are_offered_after_the_others() {
    let mut ui = Ui::new(worked());
    ui.app
        .set_files(vec!["src/log.rs".into(), "lots_of_gold.txt".into()]);
    ui.app
        .set_ignored(vec!["old.log".into(), "build/log.js".into()]);
    ui.write("@log");
    let list = &ui.app.popup.as_ref().unwrap().list;
    let names: Vec<_> = list.iter().map(|p| p.label.as_str()).collect();
    assert_eq!(
        names,
        ["src/log.rs", "old.log", "build/log.js", "lots_of_gold.txt"]
    );
    ui.rest();
    ui.sees("ignored by git");
}

#[test]
fn the_user_is_called_when_they_look_elsewhere_or_always() {
    use rw_tui::Notify::*;
    for (notify, focused, called) in [
        (Away, true, false),
        (Away, false, true),
        (Always, true, true),
        (Never, false, false),
    ] {
        let opts = UiOptions {
            notify,
            ..Default::default()
        };
        let mut ui = Ui::with(worked(), opts);
        ui.app.focus(focused);
        ui.start(2, 2, None, 0);
        ui.send(question(1, &["a", "b"], false, false));
        ui.answer('1');
        ui.app.tick(Duration::from_secs(5));
        ui.state(2, RunState::Done { passed: None });
        let calls = ui.app.effects.iter();
        let calls = calls.filter(|e| matches!(e, Effect::Attention(_))).count();
        assert_eq!(calls, if called { 2 } else { 0 }, "{notify:?} {focused}");
    }
}

/// Where a line of the conversation stands.
fn row_of(ui: &Ui, text: &str) -> usize {
    let screen = ui.screen();
    let at = screen.lines().position(|l| l.contains(text));
    at.unwrap_or_else(|| panic!("{text:?} is not in\n{screen}"))
}

#[test]
fn what_folds_at_the_end_does_not_pull_the_text_back_down() {
    let mut tree = worked();
    let lines: Vec<String> = (1..=40).map(|n| format!("Line {n}.\n\n")).collect();
    let said = Message::Assistant {
        text: lines.concat(),
        calls: vec![],
        opaque: None,
    };
    tree.steps
        .push(step(3, Some(2), StepKind::Model, vec![said], &[]));
    let mut ui = Ui::new(tree);
    ui.start(7, 3, None, 0);
    ui.state(7, RunState::Working);
    let call = ToolCall {
        id: "a".into(),
        name: "bash".into(),
        args: json!({"command": "make"}),
    };
    ui.send(Event::ToolStarted { run: 7, call });
    let text = "one\ntwo\nthree\n".to_string();
    ui.send(Event::ToolOutput {
        run: 7,
        call_id: "a".into(),
        text,
    });
    ui.rest();
    ui.sees("three");
    let before = row_of(&ui, "Line 40.");
    ui.send(Event::ToolEnded {
        run: 7,
        call_id: "a".into(),
        ok: true,
        output: "one\ntwo\nthree\n".into(),
    });
    ui.rest();
    ui.sees("Ran make  3 lines");
    assert_eq!(row_of(&ui, "Line 40."), before);
}
