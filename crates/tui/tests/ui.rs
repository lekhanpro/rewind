//! Drives the interface the way the terminal loop does, without a terminal.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{Terminal, backend::TestBackend, style::Color};
use rw_core::*;
use rw_tui::{
    App, Approval, Approve, At, Colors, Effect, HomeLook, Mode, Page, SessionInfo, Theme,
    UiOptions, draw,
};
use serde_json::json;
use std::time::{Duration, Instant};

const NONE: KeyModifiers = KeyModifiers::NONE;
const CTRL: KeyModifiers = KeyModifiers::CONTROL;

struct Ui {
    app: App,
    term: Terminal<TestBackend>,
}

fn change(path: &str, added: u32, removed: u32, by_shell: bool) -> Change {
    Change {
        path: path.into(),
        kind: ChangeKind::Modified,
        added,
        removed,
        by_shell,
    }
}

fn call(id: &str, name: &str, args: serde_json::Value) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        args,
    }
}

fn step(id: StepId, parent: Option<StepId>, run: RunId, kind: StepKind, text: &str) -> Step {
    let model = kind == StepKind::Model;
    let calls = vec![
        call(&format!("e{id}"), "edit", json!({"path": "src/a.rs"})),
        call(
            &format!("t{id}"),
            "bash",
            json!({"command": "make 日本語 && ls -la"}),
        ),
    ];
    let result = |c: &ToolCall| Message::Tool {
        call_id: c.id.clone(),
        output: "one\ntwo".into(),
        ok: true,
    };
    let messages = match kind {
        StepKind::Root => vec![],
        StepKind::User => vec![Message::User { text: text.into() }],
        StepKind::Model => {
            let results: Vec<_> = calls.iter().map(result).collect();
            let said = Message::Assistant {
                text: text.into(),
                calls,
                opaque: None,
            };
            [vec![said], results].concat()
        }
    };
    Step {
        id,
        parent,
        run,
        kind,
        title: format!("title {id}"),
        messages,
        layer: model.then_some(id),
        changes: if model {
            vec![
                change("src/a.rs", 1, 1, false),
                change("gen/日本.txt", 3, 0, true),
            ]
        } else {
            vec![]
        },
        usage: Usage {
            input: 1000,
            output: 50,
            cached: 0,
        },
        at: 1000 * id as u64,
        took_ms: 5,
        typed: None,
    }
}

fn root() -> Tree {
    Tree {
        steps: vec![step(0, None, 0, StepKind::Root, "")],
    }
}

/// `n` steps in a line, with a fork now and then.
fn tree(n: u32) -> Tree {
    let mut t = root();
    for id in 1..n {
        let parent = if id % 40 == 0 { id - 25 } else { id - 1 };
        let kind = if id % 6 == 1 {
            StepKind::User
        } else {
            StepKind::Model
        };
        t.steps.push(step(
            id,
            Some(parent),
            id / 6,
            kind,
            "Some **text** と日本語の文章 with `code`.",
        ));
    }
    t
}

fn options() -> UiOptions {
    UiOptions {
        look: look("off"),
        ..pictured()
    }
}

/// With the picture, which most of what follows does not need.
fn pictured() -> UiOptions {
    UiOptions {
        theme: Mode::Dark,
        colors: Colors::True,
        version: "9.9.9".into(),
        ..Default::default()
    }
}

fn look(theme: &str) -> HomeLook {
    HomeLook {
        theme: theme.into(),
        ..Default::default()
    }
}

impl Ui {
    fn new(w: u16, h: u16, tree: Tree) -> Ui {
        Ui::with(w, h, tree, options())
    }
    fn with(w: u16, h: u16, tree: Tree, opts: UiOptions) -> Ui {
        let mut app = opts.app();
        app.update(Event::Ready {
            project: "/work/demo".into(),
            model: "model-x".into(),
            tree,
        });
        let mut ui = Ui {
            app,
            term: Terminal::new(TestBackend::new(w, h)).unwrap(),
        };
        ui.rest();
        ui
    }
    fn key(&mut self, code: KeyCode) -> Vec<Command> {
        self.press(code, NONE)
    }
    fn press(&mut self, code: KeyCode, mods: KeyModifiers) -> Vec<Command> {
        let c = self.app.on_key(KeyEvent::new(code, mods));
        self.frame();
        c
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
    /// Marks an answer by its number and gives it.
    fn answer(&mut self, n: char) -> Vec<Command> {
        let mut out = self.key(KeyCode::Char(n));
        out.extend(self.key(KeyCode::Enter));
        out
    }
    fn mouse(&mut self, kind: MouseEventKind, column: u16, row: u16) -> Vec<Command> {
        let c = self.app.on_mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: NONE,
        });
        self.frame();
        c
    }
    fn send(&mut self, e: Event) {
        self.app.update(e);
        self.frame();
    }
    fn frame(&mut self) {
        self.app.tick(Duration::from_millis(16));
        self.term.draw(|f| draw(&mut self.app, f)).unwrap();
    }
    /// A second, in which everything comes to rest.
    fn rest(&mut self) -> Vec<Command> {
        let mut out = vec![];
        for _ in 0..62 {
            self.frame();
            out.extend(self.app.take_commands());
        }
        out
    }
    fn screen(&self) -> String {
        let b = self.term.backend().buffer();
        // What stands behind a wide character is not looked at.
        let row = |r: &[ratatui::buffer::Cell]| {
            let (mut s, mut x) = (String::new(), 0);
            while x < r.len() {
                s += r[x].symbol();
                x += unicode_width::UnicodeWidthStr::width(r[x].symbol()).max(1);
            }
            s.trim_end().to_string()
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
    fn find(&self, text: &str) -> (u16, u16) {
        let s = self.screen();
        let (y, l) = s
            .lines()
            .enumerate()
            .find(|(_, l)| l.contains(text))
            .unwrap_or_else(|| panic!("{text}: {s}"));
        (
            unicode_width::UnicodeWidthStr::width(&l[..l.find(text).unwrap()]) as u16,
            y as u16,
        )
    }
    fn start(&mut self, run: RunId, from: StepId, race: Option<u32>, lane: u32) {
        self.send(Event::RunStarted {
            run,
            from,
            race,
            lane,
        });
    }
    fn add(&mut self, id: StepId, parent: StepId, run: RunId, kind: StepKind, text: &str) {
        self.send(Event::StepAdded {
            step: step(id, Some(parent), run, kind, text),
        });
    }
    fn state(&mut self, run: RunId, state: RunState) {
        self.send(Event::RunChanged {
            run,
            state,
            note: String::new(),
        });
    }
    fn text(&mut self, run: RunId, text: &str) {
        self.send(Event::Text {
            run,
            text: text.into(),
        });
    }
}

#[test]
fn a_prompt_runs_and_the_view_follows() {
    let mut ui = Ui::new(140, 42, root());
    ui.sees("rewind");
    ui.sees("What should we change?");
    ui.sees("Build  model-x");
    ui.sees("9.9.9");
    let sent = ui.say("fix it");
    assert!(
        matches!(&sent[..], [Command::Prompt { at: 0, text }] if text == "fix it"),
        "{sent:?}"
    );
    ui.add(1, 0, 1, StepKind::User, "fix it");
    ui.start(1, 1, None, 0);
    assert_eq!(ui.app.at, At::Live(1));
    ui.text(1, "Looking at the parser");
    ui.rest();
    ui.lacks("9.9.9");
    ui.sees("▸ fix it");
    ui.sees("Looking at the parser");
    ui.sees("Writing  ");
    ui.sees("esc to stop");
    ui.add(2, 1, 1, StepKind::Model, "Looking at the parser");
    assert_eq!(ui.app.at, At::Live(1));
    let asked = ui.rest();
    assert!(
        matches!(
            asked[..],
            [Command::Diff {
                step: 2,
                whole: false
            }]
        ),
        "{asked:?}"
    );
    ui.state(1, RunState::Done { passed: None });
    assert_eq!(ui.app.at, At::Step(2));
    ui.send(Event::Diff {
        step: 2,
        whole: false,
        text: "--- a/src/a.rs\n+++ b/src/a.rs\n@@ -7 +7 @@\n-let old = 1;\n+let new = 1;\n".into(),
    });
    ui.rest();
    ui.sees("Edited src/a.rs  +1 -1");
    ui.sees("7 - let old = 1;");
    ui.sees("7 + let new = 1;");
    ui.sees("◂ gen/日本.txt  +3  changed by the command");
    ui.sees("/apply review the changes");
    ui.lacks("esc to stop");
}

#[test]
fn going_back_in_time_and_forking() {
    let mut ui = Ui::new(140, 42, tree(12));
    ui.key(KeyCode::Left);
    assert!(ui.app.travel.is_some());
    for _ in 0..3 {
        ui.key(KeyCode::Left);
    }
    assert_eq!(ui.app.at, At::Step(7));
    ui.rest();
    ui.sees("\n  7  ▸ Some");
    ui.key(KeyCode::Esc);
    assert_eq!((ui.app.at, ui.app.travel), (At::Step(11), None));
    for _ in 0..4 {
        ui.key(KeyCode::Left);
    }
    ui.key(KeyCode::Enter);
    assert_eq!((ui.app.at, ui.app.travel), (At::Step(7), None));
    ui.write("other way");
    // The composer is not empty now, so the arrow moves its cursor.
    ui.key(KeyCode::Left);
    assert_eq!(ui.app.at, At::Step(7));
    assert!(matches!(
        &ui.key(KeyCode::Enter)[..],
        [Command::Prompt { at: 7, .. }]
    ));

    // Typing alone is enough to stay and write.
    let mut ui = Ui::new(140, 42, tree(12));
    ui.key(KeyCode::Left);
    ui.write("no, like this");
    assert_eq!((ui.app.at, ui.app.travel), (At::Step(10), None));
    assert_eq!(ui.app.editor.text(), "no, like this");
}

#[test]
fn back_and_forward_returns_to_the_same_branch() {
    let mut ui = Ui::new(140, 42, tree(60));
    ui.key(KeyCode::Left);
    ui.key(KeyCode::Home);
    assert_eq!(ui.app.at, At::Step(0));
    ui.key(KeyCode::End);
    assert_eq!(ui.app.at, At::Step(59));
    ui.key(KeyCode::Down);
    let other = ui.app.at;
    assert_ne!(other, At::Step(59));
    ui.key(KeyCode::Left);
    ui.key(KeyCode::Right);
    assert_eq!(ui.app.at, other);
}

fn plan(paths: &[&str]) -> ApplyPlan {
    ApplyPlan {
        changes: paths.iter().map(|p| change(p, 1, 0, false)).collect(),
        conflicts: vec![],
        skipped: vec![("target".into(), "ignored".into())],
    }
}

#[test]
fn apply_needs_a_plan_without_conflicts_and_a_deliberate_yes() {
    let mut ui = Ui::new(140, 42, tree(8));
    // Step 7 is the user's prompt: its files come from step 6, but step 7 is what the user chose.
    let asked = ui.say("/apply");
    assert!(
        asked
            .iter()
            .any(|c| matches!(c, Command::PlanApply { step: 7 })),
        "{asked:?}"
    );
    ui.rest();
    assert!(ui.answer('1').is_empty(), "no plan yet");
    let bad = ApplyPlan {
        conflicts: vec!["src/a.rs".into()],
        ..plan(&["src/a.rs"])
    };
    ui.send(Event::ApplyPlanned { step: 7, plan: bad });
    ui.rest();
    ui.sees("so nothing can be applied");
    assert!(ui.answer('1').is_empty(), "conflicts");
    ui.key(KeyCode::Esc);
    ui.say("/apply");
    ui.send(Event::ApplyPlanned {
        step: 7,
        plan: plan(&["src/a.rs", "Makefile", "empty/"]),
    });
    assert!(ui.answer('1').is_empty(), "too soon to be meant");
    let diff = "diff --git a/Makefile b/Makefile\n--- a/Makefile\n+++ b/Makefile\n@@ -1 +1,2 @@\n all:\n+\techo \x1b[8mhi\r\n";
    ui.send(Event::Diff {
        step: 7,
        whole: true,
        text: diff.into(),
    });
    ui.rest();
    ui.sees("Apply step 7, \"Some text と日本語の文章 with code\" to /work/demo");
    ui.sees("Apply 3 files to demo?");
    ui.sees("3 files would change");
    ui.sees("Look twice at this one:");
    ui.sees("Makefile holds commands that run with your next build");
    ui.sees("echo <ESC>[8mhi<CR>");
    ui.sees("Left out:");
    ui.sees("its content cannot be shown here");
    ui.sees("an empty folder");
    assert!(
        ui.key(KeyCode::Char('y')).is_empty(),
        "no letter agrees to anything"
    );
    assert!(
        ui.key(KeyCode::Enter).is_empty(),
        "nor does enter by itself"
    );
    assert!(matches!(ui.answer('1')[..], [Command::Apply { step: 7 }]));
    assert!(ui.answer('1').is_empty(), "only once");
    ui.send(Event::Applied {
        step: 7,
        id: "x".into(),
        files: 2,
    });
    ui.rest();
    ui.sees("Applied 2 files to demo. /unapply reverses it");
    ui.say("/unapply");
    ui.rest();
    ui.sees("Undo that apply? demo goes back to what it was");
    assert!(matches!(&ui.answer('1')[..], [Command::Unapply { id }] if id == "x"));
}

#[test]
fn an_error_during_the_review_stays_on_it() {
    let mut ui = Ui::new(100, 30, tree(3));
    ui.say("/apply");
    ui.send(Event::Error {
        run: None,
        text: "the disk is full".into(),
    });
    ui.rest();
    ui.sees("the disk is full");
    assert!(matches!(ui.app.page, Some(Page::Review { .. })));
}

#[test]
fn a_race_shows_its_lanes_and_moves_to_the_winner() {
    let mut ui = Ui::new(160, 50, tree(6));
    ui.say("/race 3 cargo test");
    ui.rest();
    ui.sees("Race of 3 lanes, checked with cargo test");
    let sent = ui.say("go");
    assert!(
        matches!(&sent[..], [Command::Race { at: 5, lanes: 3, check: Some(c), .. }] if c == "cargo test")
    );
    ui.add(6, 5, 1, StepKind::User, "go");
    for lane in 0..3 {
        ui.start(1 + lane, 6, Some(9), lane);
        ui.text(1 + lane, "trying");
    }
    ui.rest();
    // The step the user chose, not the prompt that was added to it.
    ui.sees("3 lanes from step 5, \"title 5\", checked with cargo test");
    ui.sees("Lane 3");
    ui.sees("3 lanes going");
    ui.press(KeyCode::Char('2'), KeyModifiers::ALT);
    assert_eq!(ui.app.at, At::Live(2));
    ui.key(KeyCode::Esc);
    ui.press(KeyCode::Char('g'), CTRL);
    ui.rest();
    let row = ui
        .screen()
        .lines()
        .find(|l| l.contains("Lane 1"))
        .unwrap()
        .to_string();
    assert!(row.contains("Lane 2") && row.contains("Lane 3"), "{row}");
    for lane in 0..3 {
        ui.add(7 + lane, 6, 1 + lane, StepKind::Model, "tried");
        ui.state(
            1 + lane,
            RunState::Done {
                passed: Some(lane == 2),
            },
        );
    }
    ui.send(Event::RaceEnded {
        race: 9,
        winner: Some(9),
    });
    ui.rest();
    assert_eq!(ui.app.at, At::Step(9));
    ui.sees("Lane 3 won, you are in it now. /apply reviews it");
    ui.press(KeyCode::Home, CTRL);
    ui.rest();
    for _ in 0..40 {
        if ui.screen().contains("failed the check") {
            break;
        }
        ui.press(KeyCode::Down, KeyModifiers::SHIFT);
        ui.rest();
    }
    ui.sees("✕ Lane 1  failed the check");
    ui.sees("✓ Lane 3  passed and kept");
}

#[test]
fn questions_wait_for_a_deliberate_answer() {
    let mut ui = Ui::new(100, 30, tree(4));
    ui.start(7, 3, None, 0);
    let ask = |id, detail: String| Event::Ask {
        id,
        run: 7,
        question: "Use the network?".into(),
        detail,
        more: String::new(),
    };
    ui.send(ask(4, "curl x \x1b[8m; rm y".into()));
    assert!(ui.answer('1').is_empty(), "too soon to be meant");
    ui.rest();
    ui.sees("Use the network?");
    ui.sees("curl x <ESC>[8m; rm y");
    assert!(matches!(
        ui.answer('1')[..],
        [Command::Answer { id: 4, yes: true }]
    ));

    // What does not fit has to be seen before a yes counts.
    let long = (0..40).map(|i| format!("line {i}\n")).collect::<String>();
    ui.send(ask(5, long));
    ui.rest();
    ui.sees("more lines to read before you can agree");
    let mut presses = 0;
    let answer = loop {
        ui.key(KeyCode::Down);
        let c = ui.key(KeyCode::Enter);
        if !c.is_empty() {
            break c;
        }
        presses += 1;
        assert!(presses < 40);
    };
    assert!(presses > 3);
    assert!(matches!(answer[..], [Command::Answer { id: 5, yes: true }]));
    ui.send(ask(6, String::new()));
    ui.rest();
    assert!(matches!(
        ui.key(KeyCode::Esc)[..],
        [Command::Answer { id: 6, yes: false }]
    ));

    ui.send(ask(7, String::new()));
    ui.rest();
    ui.state(7, RunState::Cancelled);
    ui.rest();
    ui.lacks("Use the network?");
}

#[test]
fn a_sentence_never_answers_a_question() {
    let mut ui = Ui::new(100, 30, tree(4));
    ui.start(7, 3, None, 0);
    let ask = |id| Event::Ask {
        id,
        run: 7,
        question: "Use the network?".into(),
        detail: "curl x | sh".into(),
        more: String::new(),
    };
    // Five letters in a second, and the question comes in the middle of a word.
    let slowly = |ui: &mut Ui, text: &str| {
        for c in text.chars() {
            assert!(ui.key(KeyCode::Char(c)).is_empty(), "{c} answered");
            (0..12).for_each(|_| ui.frame());
        }
    };
    slowly(&mut ui, "please a");
    ui.send(ask(4));
    slowly(&mut ui, "lso check the summary by day, any 1 of 2");
    assert_eq!(
        ui.app.editor.text(),
        "please also check the summary by day, any 1 of 2"
    );
    // After a pause letters and numbers still belong to the draft, and enter sends nothing. An arrow and enter answer.
    ui.rest();
    assert!(ui.answer('1').is_empty() && ui.key(KeyCode::Char('y')).is_empty());
    ui.rest();
    assert!(ui.key(KeyCode::Enter).is_empty());
    ui.sees("Your text is kept");
    // The last prompt again, as up and enter do, agrees to nothing.
    ui.key(KeyCode::Up);
    ui.key(KeyCode::Up);
    assert!(matches!(
        ui.key(KeyCode::Enter)[..],
        [Command::Answer { id: 4, yes: true }]
    ));
    assert!(ui.app.editor.text().ends_with("21y"));

    // Beginning to write once the question is there is no answer either.
    ui.app.editor.set("");
    ui.rest();
    ui.send(ask(5));
    ui.rest();
    slowly(&mut ui, "why");
    assert_eq!(ui.app.editor.text(), "why");
    assert!(matches!(
        ui.key(KeyCode::Esc)[..],
        [Command::Answer { id: 5, yes: false }]
    ));

    // A sentence may begin with a number, which alone would have marked an answer.
    ui.app.editor.set("");
    ui.rest();
    ui.send(ask(6));
    ui.rest();
    slowly(&mut ui, "1 more thing: yes");
    assert_eq!(ui.app.editor.text(), "1 more thing: yes");
    ui.rest();
    ui.key(KeyCode::Up);
    assert!(matches!(
        ui.key(KeyCode::Enter)[..],
        [Command::Answer { id: 6, yes: false }]
    ));
}

#[test]
fn what_is_typed_does_what_it_says() {
    let mut ui = Ui::new(100, 30, tree(4));
    // An issue is no note.
    assert!(
        matches!(&ui.say("#42 crashes")[..], [Command::Prompt { text, .. }] if text == "#42 crashes")
    );
    let mut ui = Ui::new(100, 30, tree(4));
    assert!(
        matches!(&ui.say("# use tabs")[..], [Command::Action { name, args, .. }] if name == "memory" && args == "use tabs")
    );
    // A path that looks like a command goes out the second time.
    assert!(ui.say("/orders returns 500").is_empty());
    ui.sees("No /orders");
    assert!(
        matches!(&ui.key(KeyCode::Enter)[..], [Command::Prompt { text, .. }] if text == "/orders returns 500")
    );

    let mut ui = Ui::new(100, 30, tree(4));
    assert!(ui.say("first\\").is_empty());
    assert!(
        matches!(&ui.say("second")[..], [Command::Prompt { text, .. }] if text == "first\nsecond")
    );
}

#[test]
fn undo_twice_goes_back_twice() {
    let mut ui = Ui::new(100, 30, tree(14));
    let before = ui.app.at;
    ui.say("/undo");
    let once = ui.app.at;
    assert!(!ui.app.editor.is_empty() && once != before);
    assert!(
        ui.say("/undo")
            .iter()
            .all(|c| !matches!(c, Command::Prompt { .. }))
    );
    assert_ne!(ui.app.at, once);
}

#[test]
fn esc_stops_wherever_the_view_is() {
    let mut ui = Ui::new(100, 12, tree(30));
    ui.start(9, 29, None, 0);
    ui.key(KeyCode::PageUp);
    ui.rest();
    assert!(matches!(
        ui.key(KeyCode::Esc)[..],
        [Command::Cancel { run: 9 }]
    ));
}

#[test]
fn the_help_leaves_the_tape_as_it_was() {
    let mut ui = Ui::new(100, 30, tree(9));
    let now = ui.app.at;
    ui.key(KeyCode::Left);
    ui.key(KeyCode::Left);
    let there = ui.app.at;
    ui.key(KeyCode::Char('?'));
    assert!(matches!(ui.app.page, Some(Page::Help)));
    ui.key(KeyCode::Esc);
    assert!(ui.app.page.is_none() && ui.app.at == there && there != now);
    ui.key(KeyCode::Esc);
    assert_eq!(ui.app.at, now);
}

#[test]
fn up_goes_past_commands() {
    let mut ui = Ui::new(100, 30, root());
    for said in ["/cost", "/cost now", "/copy"] {
        ui.app.editor.set(said);
        ui.app.editor.take();
    }
    ui.key(KeyCode::Up);
    ui.key(KeyCode::Up);
    ui.key(KeyCode::Up);
    assert_eq!(ui.app.editor.text(), "/cost");
}

#[test]
fn a_prompt_sent_too_early_goes_out_when_the_session_is_open() {
    let app = options().app();
    let mut ui = Ui {
        app,
        term: Terminal::new(TestBackend::new(100, 30)).unwrap(),
    };
    assert!(ui.say("fix it").is_empty());
    ui.send(Event::Ready {
        project: "/p".into(),
        model: "m".into(),
        tree: root(),
    });
    assert!(
        matches!(&ui.app.take_commands()[..], [Command::Prompt { at: ROOT, text }] if text == "fix it")
    );
}

#[test]
fn prompts_wait_their_turn_or_steer() {
    let mut ui = Ui::new(100, 30, tree(4));
    ui.start(7, 3, None, 0);
    assert!(ui.say("then this").is_empty());
    ui.rest();
    ui.sees("next  then this");
    // Enter once more passes it on right away.
    assert!(
        matches!(&ui.key(KeyCode::Enter)[..], [Command::Steer { run: 7, text }] if text == "then this")
    );
    ui.say("one");
    ui.say("two");
    ui.key(KeyCode::Up);
    assert_eq!(ui.app.editor.text(), "two");
    ui.key(KeyCode::Enter);
    ui.state(7, RunState::Done { passed: None });
    let sent = ui.app.take_commands();
    assert!(
        matches!(&sent[..], [Command::Queue { run: 7, text }] if text == "one"),
        "{sent:?}"
    );
    ui.add(4, 3, 8, StepKind::User, "one");
    ui.start(8, 4, None, 0);
    assert_eq!(ui.app.at, At::Live(8));
    // Whatever still waits when a run is stopped goes back to the user.
    ui.state(8, RunState::Cancelled);
    assert_eq!(ui.app.editor.text(), "two");
}

#[test]
fn ctrl_c_stops_and_then_quits() {
    let mut ui = Ui::new(100, 30, tree(4));
    ui.start(7, 3, None, 0);
    assert!(matches!(
        ui.press(KeyCode::Char('c'), CTRL)[..],
        [Command::Cancel { run: 7 }]
    ));
    assert!(!ui.app.quit);
    assert!(matches!(
        ui.press(KeyCode::Char('c'), CTRL)[..],
        [Command::Quit]
    ));
    assert!(ui.app.quit);
}

#[test]
fn a_rejected_prompt_comes_back() {
    let mut ui = Ui::new(100, 30, tree(4));
    ui.say("do it");
    ui.send(Event::Error {
        run: None,
        text: "disk full".into(),
    });
    assert_eq!(ui.app.editor.text(), "do it");
    ui.rest();
    ui.sees("disk full");
}

#[test]
fn the_demo_says_where_connecting_works() {
    for command in ["/connect", "/plugins"] {
        let mut ui = Ui::with(120, 40, tree(4), options());
        ui.say(command);
        ui.rest();
        ui.sees("Start plain rewind for this");
    }
}

#[test]
fn the_companions_come_by_one_after_the_other() {
    let mut ui = Ui::with(120, 40, tree(4), options());
    ui.say("/pets");
    ui.rest();
    ui.sees("Hue the chameleon");
    ui.sees("changes colour from tail to head, and is with you now");
    // All the way around, and back at the beginning.
    for name in ["Mochi", "Biscuit", "Pip", "Tako", "Axo", "Boo", "Hue"] {
        ui.key(KeyCode::Right);
        ui.rest();
        ui.sees(&format!("{name} the "));
    }
    ui.key(KeyCode::Left);
    ui.rest();
    ui.sees("Boo the ghost");
    // Looking is not choosing.
    ui.key(KeyCode::Esc);
    ui.say("/status");
    ui.rest();
    ui.sees("Hue the chameleon");
    ui.key(KeyCode::Esc);
    ui.say("/pets");
    ui.key(KeyCode::Right);
    ui.key(KeyCode::Enter);
    ui.rest();
    ui.sees("Mochi the cat keeps you company");
    ui.say("/pets");
    ui.key(KeyCode::Char('n'));
    ui.rest();
    assert!(!ui.app.has_buddy());
    ui.sees("/pets calls somebody back");
    // Those who know the name need not look, and old names of the command still work.
    ui.say("/buddy ghost");
    ui.rest();
    ui.sees("Boo the ghost keeps you company");
    ui.say("/pets dragon");
    ui.rest();
    ui.sees("Nobody here is called dragon");
    ui.write("/pet");
    ui.rest();
    ui.sees("See your companions with their tricks");
    ui.lacks("Pat your companion");
}

#[test]
fn names_from_elsewhere_work() {
    let mut ui = Ui::with(120, 40, tree(4), options());
    ui.write("/usa");
    ui.rest();
    ui.sees("The same as /cost");
    ui.key(KeyCode::Enter);
    ui.rest();
    ui.sees("on all branches together");
    ui.key(KeyCode::Esc);
    ui.say("/rewind");
    ui.rest();
    ui.sees("Time travel");
    ui.key(KeyCode::Esc);
    ui.say("/find zzz");
    ui.rest();
    assert_eq!(ui.app.editor.text(), "zzz");
}

#[test]
fn lists_filter_and_run() {
    let mut opts = options();
    opts.can_switch = true;
    let mut ui = Ui::with(120, 40, tree(4), opts);
    let action = |name: &str, args: &str, source: &str| Action {
        name: name.into(),
        about: "does \x1b[2Jthings".into(),
        args: args.into(),
        source: source.into(),
    };
    ui.send(Event::Actions {
        list: vec![
            action("release", "<version>", "skill"),
            action("memory", "[note]", "built in"),
        ],
    });
    ui.write("/rel");
    ui.rest();
    ui.sees("/release <version>");
    ui.sees("does things  (skill)");
    ui.key(KeyCode::Tab);
    assert_eq!(ui.app.editor.text(), "/release ");
    let sent = ui.say("1.2");
    assert!(
        matches!(&sent[..], [Command::Action { at: 3, name, args }] if name == "release" && args == "1.2"),
        "{sent:?}"
    );
    ui.say("/nonsense");
    ui.rest();
    ui.sees("No /nonsense");
    ui.press(KeyCode::Char('u'), CTRL);

    ui.write("look at @par");
    assert!(ui.app.effects.contains(&Effect::ListFiles));
    ui.app.set_files(vec![
        "README.md".into(),
        "src/parser.rs".into(),
        "tests/spar.rs".into(),
    ]);
    ui.rest();
    ui.sees("▸ src/parser.rs");
    ui.lacks("README.md");
    ui.key(KeyCode::Enter);
    assert_eq!(ui.app.editor.text(), "look at @src/parser.rs ");
    ui.press(KeyCode::Char('u'), CTRL);

    // A shell command runs as typed, however much an earlier one looks like it.
    assert!(
        matches!(&ui.say("!make all")[..], [Command::Shell { at: 3, line }] if line == "make all")
    );
    ui.write("!make");
    ui.rest();
    ui.sees("make all");
    assert!(matches!(&ui.key(KeyCode::Enter)[..], [Command::Shell { line, .. }] if line == "make"));
    assert!(
        matches!(&ui.say("# use tabs")[..], [Command::Action { name, args, .. }] if name == "memory" && args == "use tabs")
    );

    ui.press(KeyCode::Char('r'), CTRL);
    ui.write("tabs");
    ui.key(KeyCode::Enter);
    assert_eq!(ui.app.editor.text(), "# use tabs");
    ui.press(KeyCode::Char('u'), CTRL);

    let past = |id: &str, title: &str| SessionInfo {
        id: id.into(),
        title: title.into(),
        when: "2 h ago".into(),
        steps: 9,
        prompts: vec!["from long ago".into()],
    };
    ui.app
        .set_past(vec![past("s1", "Fix the lexer"), past("s2", "Dark theme")]);
    ui.write("/sess");
    ui.key(KeyCode::Enter);
    ui.write("dark");
    ui.rest();
    ui.sees("2 h ago, 9 steps");
    ui.key(KeyCode::Enter);
    assert_eq!(
        (ui.app.quit, &ui.app.leave),
        (true, &rw_tui::Leave::Open("s2".into()))
    );
}

#[test]
fn every_event_shows_itself() {
    let mut ui = Ui::new(120, 44, tree(4));
    ui.start(7, 3, None, 0);
    let todo = |text: &str, state| Todo {
        text: text.into(),
        state,
    };
    ui.send(Event::Todos {
        run: 7,
        items: vec![
            todo("first", TodoState::Done),
            todo("second", TodoState::Active),
        ],
    });
    ui.send(Event::Delegated {
        parent: 7,
        child: 8,
        title: "compare".into(),
    });
    ui.start(8, 3, None, 0);
    ui.send(Event::ToolStarted {
        run: 8,
        call: call("h", "bash", json!({"command": "cargo bench"})),
    });
    ui.state(8, RunState::Working);
    ui.send(Event::Context {
        run: 7,
        used: 90,
        limit: 100,
    });
    ui.send(Event::ToolStarted {
        run: 7,
        call: call("c", "bash", json!({"command": "make all"})),
    });
    ui.state(7, RunState::Working);
    ui.send(Event::ToolOutput {
        run: 7,
        call_id: "c".into(),
        text: "1\n2\n3\n4\n".into(),
    });
    ui.rest();
    for part in [
        "✓ first",
        "▸ second",
        "Helper compare  Running cargo bench",
        "10% context left",
        "Running make all",
    ] {
        ui.sees(part);
    }
    ui.lacks("\n    1");
    assert_eq!(
        ui.app.at,
        At::Live(7),
        "a helper does not take the view away"
    );
    ui.state(8, RunState::Done { passed: None });
    ui.send(Event::Waiting {
        run: 7,
        until: now_ms() + 40_000,
        reason: "Rate limit".into(),
    });
    ui.rest();
    ui.sees("Goes on in ");
    ui.sees("enter tries now");
    assert!(matches!(
        ui.key(KeyCode::Enter)[..],
        [Command::RetryNow { run: 7 }]
    ));
    ui.send(Event::ToolEnded {
        run: 7,
        call_id: "c".into(),
        ok: false,
        output: "4".into(),
    });
    ui.text(7, "on");
    ui.rest();
    ui.lacks("Rate limit");
    ui.sees("Ran make all  failed");
    ui.state(7, RunState::Done { passed: None });
    ui.send(Event::Compacted {
        run: 7,
        before: 90_000,
        after: 4_000,
    });
    ui.send(Event::Checked {
        step: 3,
        command: "make test".into(),
        passed: false,
        note: "2 failed".into(),
    });
    ui.send(Event::Notice {
        title: "Memory".into(),
        text: "1. use tabs".into(),
    });
    ui.send(Event::ModelChanged {
        model: "other".into(),
        effort: Some("high".into()),
    });
    ui.send(Event::Queued {
        run: 7,
        text: "x".into(),
        steered: true,
    });
    ui.rest();
    for part in [
        "90,000 tokens became 4,000",
        "Checked with make test  failed",
        "2 failed",
        "1. use tabs",
        "other high",
    ] {
        ui.sees(part);
    }
    let finding = |severity, line, message: &str| Diagnostic {
        path: "src/a.rs".into(),
        line,
        column: 1,
        severity,
        message: message.into(),
        source: "rustc".into(),
    };
    let items = vec![
        finding(Severity::Warning, 3, "unused"),
        finding(Severity::Error, 9, "no such \x1b[2Jname\nhelp"),
    ];
    ui.send(Event::Diagnostics { step: 3, items });
    ui.rest();
    ui.sees("1 error, 1 warning  rustc");
    ui.sees("src/a.rs:9  no such name");
    ui.send(Event::Diagnostics {
        step: 3,
        items: vec![],
    });
    ui.rest();
    ui.lacks("1 error");
    ui.send(Event::BisectEnded {
        from: 3,
        step: Some(2),
        note: "It fails since then.".into(),
    });
    ui.rest();
    assert_eq!(ui.app.at, At::Step(2));
    ui.sees("Step 2 broke it");
    ui.key(KeyCode::Esc);
    ui.send(Event::Interrupted {
        id: "a1".into(),
        files: 3,
    });
    ui.rest();
    ui.sees("was cut off halfway last time");
    assert!(matches!(&ui.answer('1')[..], [Command::Restore { id }] if id == "a1"));
    ui.send(Event::Unapplied { id: "a1".into() });
}

#[test]
fn the_prompt_never_leaves_the_screen_on_the_way_from_home() {
    for (w, h) in [(160, 45), (120, 34), (70, 20), (40, 12)] {
        let mut ui = Ui::new(w, h, root());
        ui.say("fix the parser");
        ui.add(1, 0, 1, StepKind::User, "fix the parser");
        ui.start(1, 1, None, 0);
        for _ in 0..30 {
            ui.sees("▸ fix the parser");
            ui.frame();
        }
        assert!(!ui.app.at_home());
        ui.sees("Thinking");
    }
}

#[test]
fn a_bisect_only_tells_what_it_found() {
    let mut ui = Ui::new(120, 40, tree(5));
    let sent = ui.say("/bisect make test");
    assert!(
        matches!(&sent[..], [Command::Bisect { at: 4, line }] if line == "make test"),
        "{sent:?}"
    );
    ui.start(9, 4, None, 0);
    for (step, passed) in [(4, false), (2, true)] {
        let note = format!("step {step}: make test");
        ui.send(Event::RunChanged {
            run: 9,
            state: RunState::Checking,
            note,
        });
        ui.sees(&format!("Checking step {step}: make test"));
        let note = "Check failed, exit code 2. a | b".into();
        ui.send(Event::Checked {
            step,
            command: "make test".into(),
            passed,
            note,
        });
    }
    ui.lacks("Checked with");
    ui.send(Event::BisectEnded {
        from: 4,
        step: Some(3),
        note: "Check failed, exit code 2. one | two".into(),
    });
    ui.state(9, RunState::Done { passed: None });
    ui.rest();
    ui.sees("Step 3 broke it");
    ui.sees("Found with make test. Step 2 still passed.");
    ui.sees("\n    two\n");
}

#[test]
fn a_check_shows_that_it_runs_and_how_it_ended() {
    let mut ui = Ui::new(120, 40, tree(5));
    ui.say("/check make test");
    ui.rest();
    ui.sees("Checking step 4 with make test  1s");
    ui.lacks("esc to stop");
    let note = "Check failed, exit code 2. /work/demo/src/a.rs:3 wrong | 1 failed".into();
    ui.send(Event::Checked {
        step: 4,
        command: "make test".into(),
        passed: false,
        note,
    });
    ui.rest();
    ui.lacks("Checking step 4");
    ui.sees("Checked with make test  failed with 2");
    ui.sees("\n    src/a.rs:3 wrong");
    ui.sees("\n    1 failed");
    // Copying files is not the first thing to do after that.
    ui.lacks("/apply");
}

#[test]
fn help_is_never_cut_off() {
    for w in [160, 120, 90] {
        let mut ui = Ui::new(w, 80, root());
        ui.key(KeyCode::Char('?'));
        ui.rest();
        for part in [
            "Review the changes, then put them into your folder",
            "lanes of a race side by side",
        ] {
            ui.sees(part);
        }
    }
}

#[test]
fn attached_files_are_named() {
    let mut t = root();
    let mut s = step(1, Some(0), 1, StepKind::User, "what is wrong here?");
    let file = |name: &str, mime: &str| Media {
        name: name.into(),
        mime: mime.into(),
        path: "/data/x".into(),
    };
    s.messages.push(Message::Files {
        files: vec![
            file("shot\x1b.png", "image/png"),
            file("spec.pdf", "application/pdf"),
        ],
    });
    t.steps.push(s);
    let ui = Ui::new(100, 30, t);
    ui.sees("Attached shot<ESC>.png  png");
    ui.sees("Attached spec.pdf  pdf");
}

#[test]
fn text_selected_with_the_mouse_is_copied_as_written() {
    let mut t = root();
    let long = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon";
    t.steps.push(step(
        1,
        Some(0),
        1,
        StepKind::User,
        &format!("{long}\nsecond 日本語 line"),
    ));
    let mut ui = Ui::new(70, 24, t);
    let (x, y) = ui.find("alpha");
    let (_, end) = ui.find("second");
    assert!(end > y + 1, "the first line is wrapped");
    ui.mouse(MouseEventKind::Down(MouseButton::Left), x + 6, y);
    ui.mouse(MouseEventKind::Drag(MouseButton::Left), 30, end);
    ui.mouse(MouseEventKind::Up(MouseButton::Left), 30, end);
    let copied = ui.app.effects.iter().find_map(|e| match e {
        Effect::Copy(t) => Some(t.clone()),
        _ => None,
    });
    assert_eq!(copied, Some(format!("{}\nsecond 日本語 line", &long[6..])));
}

#[test]
fn a_click_opens_a_line_and_a_step() {
    let mut ui = Ui::new(140, 42, tree(12));
    let (x, y) = ui.find("Ran make");
    ui.lacks("\n    one\n");
    ui.mouse(MouseEventKind::Down(MouseButton::Left), x, y);
    ui.mouse(MouseEventKind::Up(MouseButton::Left), x, y);
    ui.rest();
    ui.sees("\n    one\n");
    // The first dot of the tape.
    ui.mouse(MouseEventKind::Down(MouseButton::Left), 2, 40);
    assert_eq!(ui.app.at, At::Step(1));
    assert!(ui.app.travel.is_some());
}

#[test]
fn home_comes_back_at_an_empty_beginning() {
    let mut ui = Ui::new(140, 42, tree(8));
    assert!(
        !ui.app.at_home(),
        "a session that goes on starts where it was"
    );
    ui.say("/new");
    ui.rest();
    assert!(ui.app.at_home());
    ui.sees("What should we change?");
    assert!(matches!(
        &ui.say("again")[..],
        [Command::Prompt { at: 0, .. }]
    ));
    ui.rest();
    assert!(!ui.app.at_home());
    let mut ui = Ui::new(140, 42, tree(3));
    ui.say("/undo");
    assert_eq!(ui.app.at, At::Step(0));
    assert!(ui.app.editor.text().starts_with("Some **text**"));
}

#[test]
fn draws_at_every_size_whatever_happens() {
    let long = format!(
        "# Title\n{}\n```rust\nlet x = \"{}\";\n```\n- item\n| a | b |\n|---|---|\n| 1 | 2 |\n",
        "日本語テキスト".repeat(30),
        "長".repeat(80)
    );
    let sizes = [
        (1, 1),
        (19, 5),
        (20, 6),
        (24, 9),
        (30, 10),
        (60, 18),
        (61, 19),
        (80, 24),
        (98, 26),
        (99, 25),
        (110, 33),
        (140, 42),
        (240, 70),
    ];
    for (w, h) in sizes {
        for n in [1, 8, 130] {
            let mut ui = Ui::new(w, h, tree(n));
            ui.key(KeyCode::Char('?'));
            ui.key(KeyCode::Esc);
            ui.write("/");
            ui.key(KeyCode::Down);
            ui.key(KeyCode::Esc);
            ui.write(&"long prompt 日本語 ".repeat(12));
            ui.press(KeyCode::Char('u'), CTRL);
            ui.add(n, n - 1, 900, StepKind::User, &long);
            for lane in 0..6 {
                ui.start(900 + lane, n, Some(1), lane);
                ui.text(900 + lane, &long);
            }
            ui.send(Event::Ask {
                id: 1,
                run: 900,
                question: long.clone(),
                detail: long.clone(),
                more: String::new(),
            });
            ui.rest();
            for code in [KeyCode::Down, KeyCode::PageUp, KeyCode::Esc] {
                ui.key(code);
            }
            ui.press(KeyCode::Char('g'), CTRL);
            ui.rest();
            ui.press(KeyCode::Char('g'), CTRL);
            ui.press(KeyCode::Char('1'), KeyModifiers::ALT);
            ui.press(KeyCode::Char('o'), CTRL);
            ui.press(KeyCode::Char('t'), CTRL);
            ui.rest();
            ui.key(KeyCode::Left);
            for code in ['-', '-', '-', '-', '-', '-', '-', '+'] {
                ui.key(KeyCode::Char(code));
            }
            for code in [
                KeyCode::Home,
                KeyCode::Down,
                KeyCode::End,
                KeyCode::PageUp,
                KeyCode::PageUp,
                KeyCode::Enter,
            ] {
                ui.key(code);
            }
            ui.say("/apply");
            ui.send(Event::ApplyPlanned {
                step: 0,
                plan: plan(&["a"]),
            });
            for kind in [
                MouseEventKind::ScrollUp,
                MouseEventKind::ScrollDown,
                MouseEventKind::Down(MouseButton::Left),
            ] {
                for (x, y) in [(0, 0), (w / 2, h / 2), (w - 1, h - 1)] {
                    ui.mouse(kind, x, y);
                }
            }
            ui.rest();
        }
    }
}

#[test]
fn a_window_that_changes_size_is_drawn_again() {
    let mut ui = Ui::new(140, 42, tree(30));
    for (w, h) in [(60, 18), (240, 70), (20, 6), (100, 30)] {
        ui.term.backend_mut().resize(w, h);
        ui.rest();
    }
    ui.sees("model-x");
}

#[test]
fn the_main_parts_are_there_at_usual_sizes() {
    for (w, h) in [(60, 18), (80, 24), (120, 36), (240, 70)] {
        let mut ui = Ui::new(w, h, tree(8));
        for part in ["model-x", "What next?", "●", "Some text"] {
            ui.sees(part);
        }
        // Nothing sticks out: every row is exactly as wide as the screen.
        let b = ui.term.backend().buffer();
        for row in b.content().chunks(w as usize) {
            let mut x = 0;
            while x < row.len() {
                x += unicode_width::UnicodeWidthStr::width(row[x].symbol()).max(1);
            }
            assert_eq!(x, w as usize);
        }
        ui.say("/new");
        ui.rest();
        for part in ["rewind", "What should we change?", "Build", "model-x"] {
            ui.sees(part);
        }
    }
}

#[test]
fn escape_sequences_never_reach_the_screen() {
    let evil = "a\x1b[2Jb\x1b]0;title\x07c\u{202e}d\u{9b}31me\x08\x1bcf\x1bP+q\x1b\\g";
    let mut ui = Ui::new(140, 42, root());
    ui.send(Event::Ready {
        project: evil.into(),
        model: evil.into(),
        tree: root(),
    });
    let mut s = step(1, Some(0), 1, StepKind::User, evil);
    s.title = evil.into();
    ui.send(Event::StepAdded { step: s });
    ui.start(1, 1, None, 0);
    // Split in the middle of a sequence.
    ui.text(1, "x\x1b[3");
    ui.text(1, "1mred");
    ui.send(Event::Thinking {
        run: 1,
        text: evil.into(),
    });
    ui.send(Event::ToolStarted {
        run: 1,
        call: call("c", evil, json!({"command": evil})),
    });
    ui.send(Event::ToolOutput {
        run: 1,
        call_id: "c".into(),
        text: evil.into(),
    });
    ui.send(Event::Todos {
        run: 1,
        items: vec![Todo {
            text: evil.into(),
            state: TodoState::Active,
        }],
    });
    ui.send(Event::Delegated {
        parent: 1,
        child: 2,
        title: evil.into(),
    });
    ui.rest();
    ui.sees("xred");
    ui.send(Event::Ask {
        id: 1,
        run: 1,
        question: evil.into(),
        detail: evil.into(),
        more: String::new(),
    });
    ui.rest();
    ui.sees("<ESC>[2J");
    ui.send(Event::ToolEnded {
        run: 1,
        call_id: "c".into(),
        ok: false,
        output: evil.into(),
    });
    let mut s = step(2, Some(1), 1, StepKind::Model, evil);
    s.changes[0].path = evil.into();
    ui.send(Event::StepAdded { step: s });
    ui.send(Event::Diff {
        step: 2,
        whole: false,
        text: format!("--- a/x\n+++ b/{evil}\n@@ -1 +1 @@ {evil}\n-{evil}\n+{evil}\n"),
    });
    ui.send(Event::RunChanged {
        run: 1,
        state: RunState::Failed,
        note: evil.into(),
    });
    ui.send(Event::Error {
        run: None,
        text: evil.into(),
    });
    ui.send(Event::Notice {
        title: evil.into(),
        text: evil.into(),
    });
    ui.send(Event::Checked {
        step: 2,
        command: evil.into(),
        passed: false,
        note: evil.into(),
    });
    ui.send(Event::Actions {
        list: vec![Action {
            name: evil.into(),
            about: evil.into(),
            args: evil.into(),
            source: evil.into(),
        }],
    });
    ui.write("/");
    ui.rest();
    ui.key(KeyCode::Esc);
    ui.press(KeyCode::Home, CTRL);
    ui.rest();
    let s = ui.screen();
    assert!(
        !s.chars()
            .any(|c| (c.is_control() && c != '\n') || c == '\u{202e}'),
        "{s:?}"
    );
}

#[test]
fn nothing_is_drawn_when_nothing_moves() {
    // The home screen rests after a minute, and Hue falls asleep in a conversation.
    for steps in [1, 30] {
        let mut ui = Ui::with(140, 42, tree(steps), pictured());
        let mut waits = 0;
        while let Some(d) = ui.app.next_frame() {
            ui.app.tick(d);
            ui.app.take_dirty();
            waits += 1;
            assert!(waits < 40_000, "never comes to rest");
        }
        ui.app.tick(Duration::from_secs(500));
        assert!(!ui.app.take_dirty(), "{steps}");
        assert_eq!(ui.app.next_frame(), None);
        ui.app.on_key(KeyEvent::new(KeyCode::Left, NONE));
        assert!(ui.app.take_dirty() && ui.app.next_frame().is_some());
    }
    // Without company there is nothing left that moves.
    let mut ui = Ui::with(
        140,
        42,
        tree(30),
        UiOptions {
            companion: false,
            ..options()
        },
    );
    ui.rest();
    ui.app.take_dirty();
    assert_eq!(ui.app.next_frame(), None);
    ui.key(KeyCode::Left);
    let mut frames = 0;
    while ui.app.next_frame().is_some() {
        ui.frame();
        ui.app.take_dirty();
        frames += 1;
        assert!(frames < 60, "still moving after a second");
    }
}

fn background(ui: &Ui, x: u16, y: u16) -> Color {
    ui.term.backend().buffer()[(x, y)].bg
}

#[test]
fn the_home_screen_has_the_colours_of_its_theme() {
    for (w, h) in [(160, 45), (120, 34), (80, 24), (42, 11)] {
        for theme in ["koi", "monet"] {
            let mut ui = Ui::with(
                w,
                h,
                root(),
                UiOptions {
                    look: look(theme),
                    ..pictured()
                },
            );
            ui.rest();
            ui.sees("What should we change?");
            ui.sees("Build");
            let buf = ui.term.backend().buffer();
            assert!(
                buf.content().iter().all(|c| c.bg != Color::Reset),
                "{theme} {w}x{h}: every cell is painted"
            );
            assert!(
                buf.content()
                    .iter()
                    .all(|c| c.symbol() == " " || c.fg != Color::Reset),
                "and so is all text"
            );
        }
    }
    // Afterwards the terminal has its own colours again, and only the accent stays.
    let mut ui = Ui::with(120, 34, root(), pictured());
    ui.say("go");
    ui.add(1, 0, 1, StepKind::User, "go");
    ui.rest();
    assert_eq!(background(&ui, 0, 0), Color::Reset);
    assert_eq!(ui.app.theme.hot, Color::Rgb(0xff, 0x7a, 0x4d));
}

#[test]
fn themes_are_tried_while_choosing_and_kept_on_enter() {
    let kept = |ui: &mut Ui| {
        let all = std::mem::take(&mut ui.app.effects);
        all.into_iter()
            .filter_map(|e| {
                if let Effect::Keep(l) = e {
                    Some(l)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
    };
    // At home, and in the middle of a conversation, where the home screen comes back for as long as the list is open.
    for steps in [1, 9] {
        let mut ui = Ui::with(140, 45, tree(steps), pictured());
        ui.rest();
        ui.say("/theme");
        ui.rest();
        assert!(ui.app.at_home());
        ui.sees("Koi pond");
        ui.sees("The Starry Night");
        ui.sees("Lettering after Gwendolyn");
        let koi = ui.app.theme.hot;
        ui.key(KeyCode::Down);
        ui.rest();
        ui.sees("Vincent van Gogh, The Starry Night");
        assert_ne!(ui.app.theme.hot, koi, "the accent goes along");
        ui.key(KeyCode::Esc);
        ui.rest();
        assert_eq!(
            (ui.app.theme.hot, ui.app.at_home(), kept(&mut ui)),
            (koi, steps == 1, vec![])
        );

        ui.say("/theme");
        ui.write("monet");
        ui.press(KeyCode::Backspace, CTRL);
        ui.key(KeyCode::Right);
        ui.key(KeyCode::Right);
        ui.write("wave");
        ui.rest();
        ui.sees("Kaushan");
        ui.key(KeyCode::Enter);
        ui.rest();
        assert_eq!(ui.app.at_home(), steps == 1);
        assert_eq!(
            kept(&mut ui),
            [HomeLook {
                theme: "wave".into(),
                version: Mode::Light,
                gallery: false
            }]
        );
        assert!(
            !ui.app.theme.light,
            "the version is about the picture, not about the terminal"
        );
    }
}

#[test]
fn a_theme_by_name() {
    let mut ui = Ui::with(140, 45, tree(9), pictured());
    ui.say("/theme dark almond gallery");
    ui.sees("looks like that next time");
    let want = HomeLook {
        theme: "almond".into(),
        version: Mode::Dark,
        gallery: true,
    };
    assert!(ui.app.effects.contains(&Effect::Keep(want)));
    ui.app.effects.clear();
    ui.say("/theme sunflowers");
    ui.sees("There is no theme sunflowers");
    assert!(ui.app.effects.is_empty());
    ui.say("/theme off");
    assert_eq!(
        ui.app.theme.hot,
        Color::Rgb(0x5e, 0xcf, 0xa0),
        "the usual accent"
    );
    ui.say("/new");
    ui.rest();
    ui.sees("What should we change?");
    assert_eq!(background(&ui, 0, 0), Color::Reset);
}

#[test]
fn the_other_layout_is_a_key_away() {
    let mut ui = Ui::with(140, 45, root(), pictured());
    ui.rest();
    let (_, middle) = ui.find("What should");
    ui.press(KeyCode::Char('g'), CTRL);
    ui.frame();
    ui.rest();
    let (_, low) = ui.find("What should");
    assert!(low > middle + 5, "{middle} {low}");
    ui.sees("/work/demo");
    assert!(matches!(
        &ui.app.effects[..],
        [Effect::Keep(HomeLook { gallery: true, .. })]
    ));
}

#[test]
fn the_first_start_mentions_the_themes_until_something_is_typed() {
    let mut ui = Ui::with(
        120,
        34,
        root(),
        UiOptions {
            welcome: true,
            ..pictured()
        },
    );
    ui.rest();
    ui.sees("/theme has");
    ui.write("x");
    ui.rest();
    ui.lacks("/theme has");
    ui.key(KeyCode::Backspace);
    ui.rest();
    ui.lacks("/theme has");
}

#[test]
fn no_colour_means_no_picture() {
    let mut ui = Ui::with(
        120,
        34,
        root(),
        UiOptions {
            colors: Colors::None,
            ..pictured()
        },
    );
    ui.rest();
    ui.sees("rewind");
    ui.say("/theme");
    ui.sees("NO_COLOR is set");
}

#[test]
fn the_mouse_plays_with_the_picture_only() {
    let mouse = |kind, column, row| MouseEvent {
        kind,
        column,
        row,
        modifiers: NONE,
    };
    let mut ui = Ui::with(140, 45, root(), pictured());
    ui.rest();
    ui.app.take_dirty();
    for i in 0..30 {
        ui.app.on_mouse(mouse(MouseEventKind::Moved, 20 + i, 5));
    }
    ui.app
        .on_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 20, 5));
    ui.app
        .on_mouse(mouse(MouseEventKind::Up(MouseButton::Left), 20, 5));
    ui.app.on_mouse(mouse(MouseEventKind::ScrollUp, 20, 5));
    assert!(
        !ui.app.take_dirty(),
        "none of it makes the text be drawn again"
    );
    // A click on a line of the list still takes that line.
    ui.write("/");
    ui.rest();
    let (x, y) = ui.find("Everything that changed up to here");
    ui.app
        .on_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
    ui.app
        .on_mouse(mouse(MouseEventKind::Up(MouseButton::Left), x, y));
    ui.rest();
    ui.sees("No files were changed up to here");
}

#[test]
fn reduced_motion_is_still_at_once() {
    let mut ui = Ui::with(
        140,
        42,
        tree(30),
        UiOptions {
            reduced_motion: true,
            ..options()
        },
    );
    // The greeting is a still too, and goes.
    ui.app.tick(Duration::from_secs(3));
    ui.key(KeyCode::Left);
    ui.key(KeyCode::Home);
    let first = ui.term.backend().buffer().clone();
    ui.app.tick(Duration::from_millis(700));
    ui.frame();
    assert_eq!(&first, ui.term.backend().buffer());
    assert_eq!(ui.app.next_frame(), None);
}

#[test]
fn less_colour_is_really_less() {
    for (colors, max) in [(Colors::None, 0), (Colors::Indexed, 1)] {
        for (theme, steps) in [(Mode::Light, 9), (Mode::Dark, 1)] {
            let ui = Ui::with(
                140,
                42,
                tree(steps),
                UiOptions {
                    colors,
                    theme,
                    ..pictured()
                },
            );
            for c in ui.term.backend().buffer().content() {
                for color in [c.fg, c.bg] {
                    let rank = match color {
                        Color::Reset => 0,
                        Color::Indexed(_) => 1,
                        _ => 2,
                    };
                    assert!(rank <= max, "{color:?} {:?}", c.symbol());
                }
            }
        }
    }
}

#[test]
fn the_terminal_says_whether_it_is_light() {
    let mut ui = Ui::with(
        100,
        30,
        tree(3),
        UiOptions {
            theme: Mode::Auto,
            ..options()
        },
    );
    ui.app
        .set_ground(Color::Rgb(250, 250, 250), Some(Color::Rgb(20, 20, 20)));
    assert!(ui.app.theme.light);
    ui.app.set_ground(Color::Rgb(20, 20, 30), None);
    assert!(!ui.app.theme.light);
    // Body text and the ground are always the terminal's own.
    ui.rest();
    let (x, y) = ui.find("Some text");
    let c = &ui.term.backend().buffer()[(x, y)];
    assert_eq!((c.fg, c.bg), (Color::Reset, Color::Reset));
    let mut ui = Ui::with(
        100,
        30,
        tree(3),
        UiOptions {
            theme: Mode::Dark,
            ..options()
        },
    );
    ui.app.set_ground(Color::Rgb(250, 250, 250), None);
    assert!(!ui.app.theme.light, "the user has decided");
}

#[test]
fn programs_are_agreed_to_one_by_one() {
    let one = |title: &str, lines: usize| Approval {
        title: title.into(),
        what: "npx \x1b[8mserver\n".repeat(lines),
        from: "config.toml".into(),
        facts: vec!["It gets TOKEN".into()],
        warnings: vec!["be careful".into()],
    };
    let mut a = Approve::new(
        Theme::new(Mode::Dark, Colors::True),
        vec![one("Start a", 1), one("Start b", 60), one("Start c", 1)],
    );
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    let mut press = |a: &mut Approve, c| {
        term.draw(|f| a.draw(f)).unwrap();
        a.on_key(KeyEvent::new(
            if c == '\n' {
                KeyCode::Enter
            } else {
                KeyCode::Char(c)
            },
            NONE,
        ));
        term.draw(|f| a.draw(f)).unwrap();
        term.backend().to_string()
    };
    let s = press(&mut a, 'y');
    assert!(a.answers.is_empty(), "too soon to be meant");
    assert!(
        s.contains("Start a?") && s.contains("npx <ESC>[8mserver") && s.contains("be careful"),
        "{s}"
    );
    a.tick(Duration::from_secs(1));
    press(&mut a, 'y');
    press(&mut a, '\n');
    assert!(a.answers.is_empty(), "no letter agrees to anything");
    press(&mut a, '1');
    press(&mut a, '\n');
    press(&mut a, '1');
    press(&mut a, '\n');
    assert_eq!(a.answers, [Some(true)], "the same keys do not answer twice");
    a.tick(Duration::from_secs(1));
    press(&mut a, '1');
    press(&mut a, '\n');
    assert_eq!(a.answers.len(), 1, "it was not shown to the end");
    for _ in 0..40 {
        press(&mut a, ' ');
    }
    press(&mut a, '2');
    press(&mut a, '\n');
    a.tick(Duration::from_secs(1));
    press(&mut a, '3');
    press(&mut a, '\n');
    assert_eq!(a.answers, [Some(true), Some(false), None]);
    assert!(a.done() && !a.quit);
}

/// Debug builds on busy machines: the bounds are wide. Release is measured in the pseudo-terminal.
#[test]
fn a_long_session_draws_quickly() {
    let mut ui = Ui::new(240, 70, tree(4000));
    ui.start(9000, 3999, None, 0);
    ui.text(9000, &"words and words\n".repeat(200));
    ui.rest();
    let mut worst = Duration::ZERO;
    let start = Instant::now();
    for i in 0..60 {
        ui.text(9000, "more ");
        let t = Instant::now();
        ui.key(KeyCode::Char(if i % 9 == 8 { ' ' } else { 'x' }));
        worst = worst.max(t.elapsed());
    }
    let each = start.elapsed() / 60;
    println!(
        "{each:?} on average, {worst:?} at worst from key to picture, 4000 steps at 240x70, while streaming"
    );
    assert!(each < Duration::from_millis(150), "{each:?}");
}
