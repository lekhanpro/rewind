//! Defects of the interface that were found before 0.2.0, each the way it was found.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use ratatui::{Terminal, backend::TestBackend};
use rw_core::*;
use rw_tui::{
    App, Clip, Colors, Effect, HomeLook, Host, Mode, ModelChoice, SessionInfo, UiOptions, draw,
};
use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

const NONE: KeyModifiers = KeyModifiers::NONE;
const CTRL: KeyModifiers = KeyModifiers::CONTROL;

struct Nobody;

impl Host for Nobody {
    fn models(&self) -> Pin<Box<dyn Future<Output = Result<Vec<ModelChoice>, String>> + Send>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn cost(&self, _: Option<&str>, _: &Usage) -> Option<f64> {
        None
    }
    fn efforts(&self, _: Option<&str>) -> Vec<String> {
        vec![]
    }
}

struct Ui {
    app: App,
    term: Terminal<TestBackend>,
}

fn change(path: &str) -> Change {
    Change {
        path: path.into(),
        kind: ChangeKind::Modified,
        added: 1,
        removed: 0,
        by_shell: false,
    }
}

fn step(id: StepId, kind: StepKind, message: Option<Message>, files: &[&str]) -> Step {
    Step {
        id,
        parent: id.checked_sub(1),
        run: 1,
        kind,
        title: format!("title {id}"),
        messages: message.into_iter().collect(),
        layer: (!files.is_empty()).then_some(id),
        changes: files.iter().map(|f| change(f)).collect(),
        usage: Usage::default(),
        at: 0,
        took_ms: 0,
        typed: None,
    }
}

/// A prompt, and a reply that changed two files.
fn worked() -> Tree {
    let go = Message::User { text: "go".into() };
    let said = Message::Assistant {
        text: "Both are done.".into(),
        calls: vec![],
        opaque: None,
    };
    Tree {
        steps: vec![
            step(0, StepKind::Root, None, &[]),
            step(1, StepKind::User, Some(go), &[]),
            step(2, StepKind::Model, Some(said), &["a.rs", "b.rs"]),
        ],
    }
}

fn blank() -> Tree {
    Tree {
        steps: vec![step(0, StepKind::Root, None, &[])],
    }
}

fn asks(question: &str, detail: &str) -> Event {
    Event::Ask {
        id: 1,
        run: 7,
        question: question.into(),
        detail: detail.into(),
        more: String::new(),
    }
}

fn wants(question: &str, choices: &[&str], typed: bool) -> Event {
    let choice = |c: &&str| Choice {
        label: c.to_string(),
        about: String::new(),
    };
    Event::Question {
        id: 1,
        run: 7,
        question: question.into(),
        detail: String::new(),
        choices: choices.iter().map(choice).collect(),
        several: false,
        typed,
    }
}

impl Ui {
    fn new(w: u16, h: u16, tree: Tree) -> Ui {
        Ui::with(w, h, tree, Colors::True)
    }
    fn with(w: u16, h: u16, tree: Tree, colors: Colors) -> Ui {
        let opts = UiOptions {
            theme: Mode::Dark,
            colors,
            look: HomeLook {
                theme: "off".into(),
                ..Default::default()
            },
            host: Some(Arc::new(Nobody)),
            can_switch: true,
            ..Default::default()
        };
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
    /// The agent is at work.
    fn busy(w: u16, h: u16) -> Ui {
        let mut ui = Ui::new(w, h, worked());
        ui.send(Event::RunStarted {
            run: 7,
            from: 2,
            race: None,
            lane: 0,
        });
        ui
    }
    fn size(&mut self, w: u16, h: u16) {
        self.term.backend_mut().resize(w, h);
        self.rest();
    }
    fn frame(&mut self) {
        self.app.tick(Duration::from_millis(16));
        self.term.draw(|f| draw(&mut self.app, f)).unwrap();
    }
    fn rest(&mut self) {
        (0..62).for_each(|_| self.frame());
    }
    fn send(&mut self, e: Event) {
        self.app.update(e);
        self.rest();
    }
    fn press(&mut self, code: KeyCode, mods: KeyModifiers) -> Vec<Command> {
        let c = self.app.on_key(KeyEvent::new(code, mods));
        self.frame();
        c.into_iter()
            .filter(|c| !matches!(c, Command::Diff { .. }))
            .collect()
    }
    fn key(&mut self, code: KeyCode) -> Vec<Command> {
        self.press(code, NONE)
    }
    fn write(&mut self, text: &str) {
        text.chars().for_each(|c| drop(self.key(KeyCode::Char(c))));
    }
    fn say(&mut self, text: &str) -> Vec<Command> {
        self.write(text);
        self.key(KeyCode::Enter)
    }
    fn screen(&self) -> String {
        let b = self.term.backend().buffer();
        let row = |r: &[ratatui::buffer::Cell]| {
            let line: String = r.iter().map(|c| c.symbol()).collect();
            line.trim_end().to_string() + "\n"
        };
        b.content().chunks(b.area.width as usize).map(row).collect()
    }
    #[track_caller]
    fn sees(&self, text: &str) {
        let screen = self.screen();
        assert!(screen.contains(text), "{text:?} is not in\n{screen}");
    }
    #[track_caller]
    fn lacks(&self, text: &str) {
        let screen = self.screen();
        assert!(!screen.contains(text), "{text:?} is in\n{screen}");
    }
}

#[test]
fn a_question_is_seen_over_every_page_before_a_key_can_answer_it() {
    let pages = [
        "/help",
        "/status",
        "/cost",
        "/diff",
        "/apply",
        "/btw what is this",
        "/pets",
    ];
    for page in pages {
        let mut ui = Ui::busy(100, 30);
        ui.say(page);
        ui.rest();
        assert!(ui.app.page.is_some(), "{page}");
        let before = ui.screen();
        ui.send(asks("Allow network access?", "curl -s example.com"));
        ui.sees("Allow network access?");
        ui.sees("curl -s example.com");
        ui.sees("Yes");
        ui.key(KeyCode::Down);
        let sent = ui.key(KeyCode::Enter);
        assert!(
            matches!(sent[..], [Command::Answer { id: 1, yes: true }]),
            "{page}: {sent:?}"
        );
        ui.rest();
        // The page comes back.
        assert!(ui.app.page.is_some(), "{page}");
        ui.lacks("Allow network access?");
        if page != "/pets" && page != "/status" {
            assert_eq!(ui.screen().lines().next(), before.lines().next(), "{page}");
        }
    }
}

#[test]
fn the_wheel_moves_what_is_seen_while_a_question_covers_a_page() {
    let mut ui = Ui::busy(80, 12);
    ui.say("/help");
    ui.rest();
    let page = ui.screen();
    ui.send(asks("Allow network access?", "curl"));
    ui.app.on_mouse(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 4,
        row: 2,
        modifiers: NONE,
    });
    ui.rest();
    ui.key(KeyCode::Esc);
    ui.rest();
    assert_eq!(ui.screen(), page);
}

#[test]
fn a_second_check_of_a_step_shows_its_own_result() {
    let mut ui = Ui::new(100, 34, worked());
    let check = |passed| Event::Checked {
        step: 2,
        command: "make test".into(),
        passed,
        note: String::new(),
    };
    ui.send(check(false));
    let failed = ui.screen();
    ui.send(check(true));
    let passed = ui.screen();
    assert_ne!(failed, passed);
    ui.sees("passed");
    ui.send(check(false));
    ui.lacks("passed");
    // The same for what a language server found.
    let found = |message: &str| Event::Diagnostics {
        step: 2,
        items: vec![Diagnostic {
            path: "a.rs".into(),
            line: 1,
            column: 1,
            severity: Severity::Error,
            message: message.into(),
            source: "rustc".into(),
        }],
    };
    ui.send(found("old trouble"));
    ui.sees("old trouble");
    ui.send(found("new trouble"));
    ui.sees("new trouble");
    ui.lacks("old trouble");
}

#[test]
fn a_low_window_without_colours_keeps_the_question_inside() {
    for (w, h) in [(80, 6), (80, 7), (80, 9), (60, 9), (20, 6)] {
        let mut ui = Ui::with(80, 24, blank(), Colors::None);
        ui.app.set_past(vec![SessionInfo {
            id: "one".into(),
            title: "The first".into(),
            when: "2 h ago".into(),
            steps: 3,
            prompts: vec![],
        }]);
        ui.say("/sessions");
        ui.press(KeyCode::Char('x'), CTRL);
        ui.rest();
        ui.sees("No, keep it");
        ui.size(w, h);
        if w == 80 {
            ui.sees("Yes, delete it");
            ui.sees("No, keep it");
        }

        let mut ui = Ui::with(w, h, worked(), Colors::None);
        ui.say("/apply");
        let plan = ApplyPlan {
            changes: vec![change("a.rs"), change("b.rs")],
            conflicts: vec![],
            skipped: vec![],
        };
        ui.send(Event::ApplyPlanned { step: 2, plan });
        ui.sees("1  Yes");
        ui.sees("3  No");
    }
}

#[test]
fn a_paste_goes_into_the_written_answer() {
    let replies = |sent: &[Command], want: &str| {
        assert!(
            matches!(sent, [Command::Reply { id: 1, said }] if *said == [want]),
            "{sent:?}"
        );
    };
    let mut ui = Ui::busy(100, 30);
    ui.send(wants("Which database?", &["Red", "Blue"], true));
    ui.key(KeyCode::Char('3'));
    ui.key(KeyCode::Enter);
    ui.app.on_paste("postgres://db.example/shop\n");
    ui.frame();
    ui.sees("postgres://db.example/shop");
    ui.app.effects.clear();
    ui.press(KeyCode::Char('v'), CTRL);
    assert!(matches!(ui.app.effects[..], [Effect::Clipboard]));
    ui.app.on_clip(Clip::Text("?a\nb".into()));
    ui.frame();
    replies(
        &ui.key(KeyCode::Enter),
        "postgres://db.example/shop?a b".trim(),
    );
    assert!(ui.app.editor.is_empty());

    // Without choices the paste begins the answer.
    let mut ui = Ui::busy(100, 30);
    ui.send(wants("Which address?", &[], true));
    ui.app.on_paste("example.com");
    ui.frame();
    replies(&ui.key(KeyCode::Enter), "example.com");

    // With only answers to choose from it belongs to what is being written.
    let mut ui = Ui::busy(100, 30);
    ui.send(wants("Which colour?", &["Red", "Blue"], true));
    ui.app.on_paste("for later");
    assert_eq!(ui.app.editor.text(), "for later");
}

#[test]
fn a_question_over_a_list_gives_the_draft_back() {
    let mut ui = Ui::busy(80, 24);
    let draft = "a long prompt that I have begun to write";
    ui.write(draft);
    ui.press(KeyCode::Char('r'), CTRL);
    ui.write("LONG");
    ui.send(asks("Allow network access?", "curl"));
    ui.sees("begun to write");
    ui.key(KeyCode::Esc);
    assert_eq!(ui.app.editor.text(), draft);
}

#[test]
fn a_long_question_leaves_room_for_its_answers() {
    for (w, h) in [(80, 24), (40, 12), (110, 40)] {
        let mut ui = Ui::busy(w, h);
        let long = format!("{}the end?", "why ".repeat(495));
        ui.send(wants(&long, &["Red", "Blue"], true));
        ui.sees("1  Red");
        ui.sees("3  Something else");
        ui.sees("more line");
        ui.lacks("the end?");
        for _ in 0..80 {
            ui.key(KeyCode::PageDown);
        }
        ui.sees("the end?");
        ui.sees("3  Something else");
        // The same for a yes, which waits until all is read.
        let mut ui = Ui::busy(w, h);
        ui.send(asks(&long, "curl"));
        ui.sees("more lines to read");
        for _ in 0..80 {
            ui.key(KeyCode::PageDown);
        }
        ui.sees("the end?");
        ui.sees("1  Yes");
        ui.sees("2  No");
    }
}

#[test]
fn a_question_in_pieces_shows_every_line_of_itself() {
    let mut ui = Ui::busy(40, 8);
    let lines: Vec<_> = (0..30).map(|i| format!("line{i:02}")).collect();
    ui.send(asks("Run this?", &lines.join("\n")));
    let mut seen = ui.screen();
    for _ in 0..40 {
        ui.key(KeyCode::Char(' '));
        seen += &ui.screen();
    }
    for l in lines {
        assert!(seen.contains(&l), "{l} was never shown");
    }
}

#[test]
fn the_key_that_is_offered_reads_on_also_beside_a_draft() {
    let long = "echo one\n".repeat(41);
    let mut ui = Ui::busy(80, 24);
    ui.send(asks("Run this?", &long));
    ui.sees("space read on");
    let mut ui = Ui::busy(80, 24);
    ui.write("my draft");
    ui.send(asks("Run this?", &long));
    ui.lacks("space read on");
    ui.sees("↓ read on");
    let before = ui.screen();
    ui.key(KeyCode::Down);
    assert_ne!(ui.screen(), before);
    assert_eq!(ui.app.editor.text(), "my draft");
}

#[test]
fn ctrl_c_on_a_page_says_what_it_did() {
    for page in ["/help", "/pets"] {
        let mut ui = Ui::busy(100, 30);
        ui.say(page);
        ui.rest();
        let sent = ui.press(KeyCode::Char('c'), CTRL);
        assert!(matches!(sent[..], [Command::Cancel { run: 7 }]), "{sent:?}");
        ui.sees("ctrl+c again leaves");
    }
}

#[test]
fn what_was_cut_comes_back_whole_after_sending() {
    let mut ui = Ui::new(100, 30, worked());
    let lines = "one line of many\n".repeat(12);
    ui.app.on_paste(&lines);
    ui.press(KeyCode::Char('u'), CTRL);
    ui.say("one more thing");
    ui.press(KeyCode::Char('y'), CTRL);
    assert_eq!(ui.app.editor.text(), lines);
    ui.sees("pasted 12 lines");
}

#[test]
fn what_was_said_before_does_not_hide_the_keys_of_a_page() {
    let mut ui = Ui::new(120, 40, worked());
    ui.say("/plan");
    ui.rest();
    ui.sees("writes a plan for you");
    ui.say("/status");
    ui.rest();
    ui.sees("esc back");
}
