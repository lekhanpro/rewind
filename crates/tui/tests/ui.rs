//! Drives the interface the way the terminal loop does, without a terminal.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{Terminal, backend::TestBackend};
use rw_core::*;
use rw_tui::{App, At, Colors, Mode, Theme, View, draw};
use serde_json::json;
use std::time::{Duration, Instant};

struct Ui {
    app: App,
    term: Terminal<TestBackend>,
}

fn step(id: StepId, parent: Option<StepId>, run: RunId, kind: StepKind, text: &str) -> Step {
    let changes = if kind == StepKind::Model {
        vec![
            Change {
                path: "src/a.rs".into(),
                kind: ChangeKind::Modified,
                added: id,
                removed: 1,
                by_shell: false,
            },
            Change {
                path: "gen/日本.txt".into(),
                kind: ChangeKind::Added,
                added: 3,
                removed: 0,
                by_shell: true,
            },
        ]
    } else {
        vec![]
    };
    let call = ToolCall {
        id: format!("t{id}"),
        name: "shell".into(),
        args: json!({"command": "make 日本語 && ls -la"}),
    };
    let messages = match kind {
        StepKind::Root => vec![],
        StepKind::User => vec![Message::User { text: text.into() }],
        StepKind::Model => vec![
            Message::Assistant {
                text: text.into(),
                calls: vec![call],
                opaque: None,
            },
            Message::Tool {
                call_id: format!("t{id}"),
                output: "one\ntwo".into(),
                ok: true,
            },
        ],
    };
    Step {
        id,
        parent,
        run,
        kind,
        title: format!("title {id}"),
        messages,
        layer: (kind == StepKind::Model).then_some(id),
        changes,
        usage: Usage::default(),
        at: 1000 * id as u64,
        took_ms: 5,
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

impl Ui {
    fn new(w: u16, h: u16, tree: Tree) -> Ui {
        let mut app = App::new(Theme::new(Mode::Dark, Colors::True), false);
        app.update(Event::Ready {
            project: "/work/demo".into(),
            model: "test".into(),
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
        self.with(code, KeyModifiers::NONE)
    }
    fn with(&mut self, code: KeyCode, mods: KeyModifiers) -> Vec<Command> {
        let c = self.app.on_key(KeyEvent::new(code, mods));
        self.frame();
        c
    }
    fn write(&mut self, text: &str) {
        for c in text.chars() {
            self.key(KeyCode::Char(c));
        }
    }
    fn send(&mut self, e: Event) {
        self.app.update(e);
        self.frame();
    }
    fn frame(&mut self) {
        self.app.tick(Duration::from_millis(16));
        self.term.draw(|f| draw(&mut self.app, f)).unwrap();
    }
    /// Until nothing moves, for at most a second.
    fn rest(&mut self) -> Vec<Command> {
        let mut out = vec![];
        for _ in 0..60 {
            self.frame();
            out.extend(self.app.take_commands());
        }
        out
    }
    /// A few frames, in the middle of whatever is moving.
    fn some(&mut self) {
        (0..5).for_each(|_| self.frame());
    }
    fn screen(&self) -> String {
        let b = self.term.backend().buffer();
        b.content()
            .chunks(b.area.width as usize)
            .map(|r| r.iter().map(|c| c.symbol()).collect::<String>() + "\n")
            .collect()
    }
    fn has(&self, text: &str) -> bool {
        self.screen().contains(text)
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
}

#[test]
fn a_prompt_runs_and_the_playhead_follows() {
    let mut ui = Ui::new(140, 42, root());
    assert!(ui.has("Try") && ui.has(" start "));
    ui.write("fix it");
    let sent = ui.key(KeyCode::Enter);
    assert!(
        matches!(&sent[..], [Command::Prompt { at: 0, text }] if text == "fix it"),
        "{sent:?}"
    );
    ui.add(1, 0, 1, StepKind::User, "fix it");
    ui.start(1, 1, None, 0);
    assert_eq!(ui.app.at, At::Live(1));
    ui.send(Event::Text {
        run: 1,
        text: "Looking at the parser".into(),
    });
    ui.rest();
    assert!(ui.has("Looking at the parser") && ui.has("queue for when it finishes"));
    ui.add(2, 1, 1, StepKind::Model, "Looking at the parser");
    assert_eq!(ui.app.at, At::Live(1));
    ui.state(1, RunState::Done { passed: None });
    assert_eq!(ui.app.at, At::Step(2));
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
    assert!(ui.has("continue from step 2"));
}

#[test]
fn an_older_step_forks() {
    let mut ui = Ui::new(140, 42, tree(12));
    for _ in 0..4 {
        ui.key(KeyCode::Left);
    }
    assert_eq!(ui.app.at, At::Step(7));
    ui.rest();
    assert!(ui.has("fork from step 7"));
    ui.write("other way");
    // The prompt is not empty now, so plain arrows move its cursor and ctrl still scrubs.
    ui.key(KeyCode::Left);
    assert_eq!(ui.app.at, At::Step(7));
    ui.with(KeyCode::Left, KeyModifiers::CONTROL);
    assert_eq!(ui.app.at, At::Step(6));
    assert!(matches!(
        &ui.key(KeyCode::Enter)[..],
        [Command::Prompt { at: 6, .. }]
    ));
}

#[test]
fn going_back_and_forward_returns_to_the_same_branch() {
    let mut ui = Ui::new(140, 42, tree(60));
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

#[test]
fn letters_that_are_shortcuts_can_still_start_a_prompt() {
    let mut ui = Ui::new(140, 42, tree(8));
    assert!(
        ui.key(KeyCode::Char('a'))
            .iter()
            .any(|c| matches!(c, Command::PlanApply { step: 6 }))
            || ui.app.overlay.is_some()
    );
    ui.write("dd a test");
    assert_eq!(ui.app.editor.text(), "add a test");
    assert!(ui.app.overlay.is_none());
}

#[test]
fn apply_needs_a_plan_without_conflicts_and_a_yes() {
    let mut ui = Ui::new(140, 42, tree(6));
    ui.key(KeyCode::Char('a'));
    assert!(ui.key(KeyCode::Enter).is_empty(), "no plan yet");
    let changes = step(5, None, 0, StepKind::Model, "").changes;
    let bad = ApplyPlan {
        changes: changes.clone(),
        conflicts: vec!["src/a.rs".into()],
        skipped: vec![],
    };
    ui.send(Event::ApplyPlanned { step: 5, plan: bad });
    ui.rest();
    assert!(ui.has("You changed these meanwhile"));
    assert!(ui.key(KeyCode::Enter).is_empty(), "conflicts");
    ui.key(KeyCode::Esc);
    ui.key(KeyCode::Char('a'));
    let skipped = vec![("target".into(), "ignored".into())];
    ui.send(Event::ApplyPlanned {
        step: 5,
        plan: ApplyPlan {
            changes,
            conflicts: vec![],
            skipped,
        },
    });
    ui.rest();
    assert!(ui.has("2 files would change") && ui.has("Left out"));
    assert!(matches!(
        ui.key(KeyCode::Enter)[..],
        [Command::Apply { step: 5 }]
    ));
    assert!(ui.key(KeyCode::Enter).is_empty(), "only once");
    ui.send(Event::Applied {
        step: 5,
        id: "x".into(),
        files: 2,
    });
    assert!(ui.has("step 5 is in your folder"));
    ui.key(KeyCode::Char('u'));
    assert!(matches!(&ui.key(KeyCode::Enter)[..], [Command::Unapply { id }] if id == "x"));
}

#[test]
fn a_race_shows_its_lanes_and_moves_to_the_winner() {
    let mut ui = Ui::new(140, 42, tree(6));
    ui.write("/race 3 cargo test");
    ui.key(KeyCode::Enter);
    ui.write("go");
    assert!(ui.has("race 3 lanes from step 5, check cargo test"));
    let sent = ui.key(KeyCode::Enter);
    assert!(
        matches!(&sent[..], [Command::Race { at: 5, lanes: 3, check: Some(c), .. }] if c == "cargo test")
    );
    ui.add(6, 5, 1, StepKind::User, "go");
    for lane in 0..3 {
        ui.start(1 + lane, 6, Some(9), lane);
    }
    assert_eq!((ui.app.view, ui.app.at), (View::Race(9), At::Live(1)));
    ui.key(KeyCode::Right);
    assert_eq!(ui.app.at, At::Live(2));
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
    assert!(ui.has("wins") && ui.has("check failed") && ui.has("Lane 3"));
}

#[test]
fn questions_wait_for_a_deliberate_answer() {
    let mut ui = Ui::new(100, 30, tree(4));
    ui.start(7, 3, None, 0);
    ui.send(Event::Ask {
        id: 4,
        run: 7,
        question: "Use the network?".into(),
        detail: "curl x".into(),
    });
    assert!(
        ui.key(KeyCode::Char('y')).is_empty(),
        "too soon to be meant"
    );
    ui.rest();
    assert!(ui.has("Use the network?"));
    assert!(matches!(
        ui.key(KeyCode::Char('y'))[..],
        [Command::Answer { id: 4, yes: true }]
    ));
    ui.send(Event::Ask {
        id: 5,
        run: 7,
        question: "Again?".into(),
        detail: String::new(),
    });
    ui.rest();
    ui.state(7, RunState::Cancelled);
    assert!(!ui.has("Again?"), "the run is gone, so is its question");
}

#[test]
fn a_prompt_during_a_run_is_queued() {
    let mut ui = Ui::new(100, 30, tree(4));
    ui.start(7, 3, None, 0);
    ui.write("then this");
    assert!(ui.key(KeyCode::Enter).is_empty());
    ui.add(4, 3, 7, StepKind::Model, "done");
    ui.app.update(Event::RunChanged {
        run: 7,
        state: RunState::Done { passed: None },
        note: String::new(),
    });
    let sent = ui.app.take_commands();
    assert!(
        matches!(&sent[..], [Command::Prompt { at: 4, text }] if text == "then this"),
        "{sent:?}"
    );
}

#[test]
fn ctrl_c_stops_and_then_quits() {
    let mut ui = Ui::new(100, 30, tree(4));
    ui.start(7, 3, None, 0);
    assert!(matches!(
        ui.with(KeyCode::Char('c'), KeyModifiers::CONTROL)[..],
        [Command::Cancel { run: 7 }]
    ));
    assert!(!ui.app.quit);
    assert!(matches!(
        ui.with(KeyCode::Char('c'), KeyModifiers::CONTROL)[..],
        [Command::Quit]
    ));
    assert!(ui.app.quit);
}

#[test]
fn a_rejected_prompt_comes_back() {
    let mut ui = Ui::new(100, 30, tree(4));
    ui.write("do it");
    ui.key(KeyCode::Enter);
    ui.send(Event::Error {
        run: None,
        text: "disk full".into(),
    });
    assert_eq!(ui.app.editor.text(), "do it");
    ui.rest();
    assert!(ui.has("disk full"));
}

#[test]
fn draws_at_every_size() {
    let long = format!(
        "# Title\n{}\n```rust\nlet x = \"{}\";\n```\n- item\n",
        "日本語テキスト".repeat(30),
        "長".repeat(80)
    );
    for (w, h) in [
        (1, 1),
        (24, 9),
        (30, 10),
        (60, 18),
        (61, 19),
        (80, 24),
        (99, 25),
        (100, 26),
        (109, 33),
        (140, 42),
        (240, 70),
    ] {
        for n in [1, 8, 130] {
            let mut ui = Ui::new(w, h, tree(n));
            let next = n;
            ui.key(KeyCode::Char('?'));
            ui.key(KeyCode::Esc);
            ui.write(&"long prompt 日本語 ".repeat(12));
            ui.key(KeyCode::Esc);
            ui.add(next, n - 1, 900, StepKind::User, &long);
            for lane in 0..6 {
                ui.start(900 + lane, next, Some(1), lane);
                ui.send(Event::Text {
                    run: 900 + lane,
                    text: long.clone(),
                });
            }
            ui.send(Event::Ask {
                id: 1,
                run: 900,
                question: long.clone(),
                detail: long.clone(),
            });
            ui.some();
            for code in [
                KeyCode::Tab,
                KeyCode::Enter,
                KeyCode::Down,
                KeyCode::PageUp,
                KeyCode::Home,
                KeyCode::End,
            ] {
                ui.key(code);
                ui.some();
            }
            ui.with(KeyCode::Char('o'), KeyModifiers::CONTROL);
            ui.with(KeyCode::Char('d'), KeyModifiers::CONTROL);
            for _ in 0..7 {
                ui.key(KeyCode::Char('-'));
            }
            ui.some();
        }
    }
}

#[test]
fn the_main_parts_are_there_at_usual_sizes() {
    for (w, h) in [(60, 18), (80, 24), (120, 36), (240, 70)] {
        let ui = Ui::new(w, h, tree(8));
        let s = ui.screen();
        for part in ["rewind", "continue from step 7", "title 7", "scrub", "▼"] {
            assert!(s.contains(part), "{part} at {w}x{h}\n{s}");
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
    ui.send(Event::Text {
        run: 1,
        text: "x\x1b[3".into(),
    });
    ui.send(Event::Text {
        run: 1,
        text: "1mred".into(),
    });
    ui.send(Event::Thinking {
        run: 1,
        text: evil.into(),
    });
    let call = ToolCall {
        id: "c".into(),
        name: evil.into(),
        args: json!({"command": evil}),
    };
    ui.send(Event::ToolStarted { run: 1, call });
    ui.send(Event::ToolOutput {
        run: 1,
        call_id: "c".into(),
        text: evil.into(),
    });
    ui.send(Event::Ask {
        id: 1,
        run: 1,
        question: evil.into(),
        detail: evil.into(),
    });
    ui.rest();
    assert!(ui.has("xred"), "{}", ui.screen());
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
    ui.rest();
    let s = ui.screen();
    assert!(
        !s.chars()
            .any(|c| (c.is_control() && c != '\n') || c == '\u{202e}'),
        "{s:?}"
    );
    assert!(!s.contains("[2J") && !s.contains("title\u{7}"));
}

#[test]
fn nothing_is_drawn_when_nothing_moves() {
    let mut ui = Ui::new(140, 42, tree(30));
    ui.rest();
    ui.app.take_dirty();
    assert_eq!(ui.app.next_frame(), None);
    ui.app.tick(Duration::from_secs(5));
    assert!(!ui.app.take_dirty());

    ui.app
        .on_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
    assert!(
        ui.app.take_dirty()
            && ui
                .app
                .next_frame()
                .is_some_and(|d| d <= Duration::from_millis(16))
    );
    let mut frames = 0;
    while ui.app.next_frame().is_some() {
        ui.frame();
        ui.app.take_dirty();
        frames += 1;
        assert!(frames < 60, "still moving after a second");
    }
}

#[test]
fn reduced_motion_is_still_at_once() {
    let mut app = App::new(Theme::new(Mode::Dark, Colors::True), true);
    app.play_intro();
    app.update(Event::Ready {
        project: "/x".into(),
        model: "m".into(),
        tree: tree(30),
    });
    let mut term = Terminal::new(TestBackend::new(140, 42)).unwrap();
    let mut picture = |app: &mut App, ms| {
        app.tick(Duration::from_millis(ms));
        term.draw(|f| draw(app, f)).unwrap();
        term.backend().buffer().clone()
    };
    picture(&mut app, 1);
    app.on_key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
    let first = picture(&mut app, 1);
    assert_eq!(first, picture(&mut app, 400));
    assert_eq!(app.next_frame(), None);
}

#[test]
fn less_colour_is_really_less() {
    for (colors, max) in [(Colors::None, 0), (Colors::Indexed, 1)] {
        let mut app = App::new(Theme::new(Mode::Light, colors), false);
        app.update(Event::Ready {
            project: "/x".into(),
            model: "m".into(),
            tree: tree(9),
        });
        let mut term = Terminal::new(TestBackend::new(140, 42)).unwrap();
        term.draw(|f| draw(&mut app, f)).unwrap();
        for c in term.backend().buffer().content() {
            for color in [c.fg, c.bg] {
                let rank = match color {
                    ratatui::style::Color::Reset => 0,
                    ratatui::style::Color::Indexed(_) => 1,
                    _ => 2,
                };
                assert!(rank <= max, "{color:?}");
            }
        }
    }
}

#[test]
fn a_click_on_the_tape_goes_there() {
    let mut ui = Ui::new(140, 42, tree(12));
    let m = |column| MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row: 38,
        modifiers: KeyModifiers::NONE,
    };
    ui.app.on_mouse(m(20));
    assert_eq!(ui.app.at, At::Step(0));
    ui.rest();
    ui.app.on_mouse(m(130));
    assert_eq!(ui.app.at, At::Step(11));
}

#[test]
fn a_long_session_draws_quickly() {
    let mut ui = Ui::new(240, 70, tree(500));
    ui.key(KeyCode::Home);
    ui.key(KeyCode::End);
    let start = Instant::now();
    for _ in 0..50 {
        ui.key(KeyCode::Left);
    }
    let each = start.elapsed() / 50;
    println!("{each:?} per key and frame, 500 steps at 240x70");
    // A debug build on a busy machine. Release is far below a 16 ms frame.
    assert!(each < Duration::from_millis(120), "{each:?}");
}
