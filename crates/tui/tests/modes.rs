//! The modes, the sliding bars, teams, and what else came with 0.3.0.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Terminal, backend::TestBackend};
use rw_core::*;
use rw_tui::{App, Colors, HomeLook, Host, Mode, ModelChoice, UiOptions, Work, draw};
use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

const NONE: KeyModifiers = KeyModifiers::NONE;
const CTRL: KeyModifiers = KeyModifiers::CONTROL;

struct Shop;

impl Host for Shop {
    fn models(&self) -> Pin<Box<dyn Future<Output = Result<Vec<ModelChoice>, String>> + Send>> {
        let m = |id: &str, about: &str| ModelChoice {
            id: id.into(),
            about: about.into(),
        };
        let all = vec![
            m("a/model-x", "$4 in, $20 out  1m context"),
            m("b/small", "$0.1 in, $0.5 out  131k context"),
        ];
        Box::pin(async { Ok(all) })
    }
    fn cost(&self, _: Option<&str>, _: &Usage) -> Option<f64> {
        None
    }
    fn efforts(&self, _: Option<&str>) -> Vec<String> {
        ["low", "high", "max"].map(String::from).into()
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
            host: Some(Arc::new(Shop)),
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
    fn frame(&mut self) {
        self.app.tick(Duration::from_millis(16));
        self.term.draw(|f| draw(&mut self.app, f)).unwrap();
    }
    fn rest(&mut self) {
        (0..62).for_each(|_| self.frame());
    }
    fn send(&mut self, e: Event) -> Vec<Command> {
        self.app.update(e);
        let c = self.app.take_commands();
        self.rest();
        c.into_iter()
            .filter(|c| !matches!(c, Command::Diff { .. }))
            .collect()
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

const DIFF: &str = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-a\n+b\n";

/// A turn ends at step 2. What the interface asks of the engine then.
fn ends(ui: &mut Ui, passed: Option<bool>) -> Vec<Command> {
    ui.send(Event::RunChanged {
        run: 7,
        state: RunState::Done { passed },
        note: String::new(),
    })
}

fn planned(files: &[&str], conflicts: &[&str]) -> Event {
    Event::ApplyPlanned {
        step: 2,
        plan: ApplyPlan {
            changes: files.iter().map(|f| change(f)).collect(),
            conflicts: conflicts.iter().map(Into::into).collect(),
            skipped: vec![],
        },
    }
}

fn diff() -> Event {
    Event::Diff {
        step: 2,
        whole: true,
        text: DIFF.into(),
    }
}

fn applies(c: &[Command]) -> bool {
    c.iter().any(|c| matches!(c, Command::Apply { .. }))
}

#[test]
fn shift_tab_goes_through_the_modes() {
    let mut ui = Ui::new(120, 36, worked());
    let mut said = vec![];
    for mode in [Work::Edits, Work::Auto, Work::Plan, Work::Ask] {
        said.extend(ui.key(KeyCode::BackTab));
        assert_eq!(ui.app.work, mode);
    }
    // The engine only has to know about auto.
    let auto: Vec<bool> = (said.iter())
        .map(|c| match c {
            Command::Auto { on } => *on,
            c => panic!("{c:?}"),
        })
        .collect();
    assert_eq!(auto, [true, false]);
    ui.say("/mode auto");
    assert_eq!(ui.app.work, Work::Auto);
    ui.rest();
    ui.sees("▸▸ Auto");
}

#[test]
fn accepted_edits_arrive_by_themselves() {
    let mut ui = Ui::busy(120, 36);
    ui.app.work = Work::Edits;
    let c = ends(&mut ui, None);
    assert!(
        c.iter()
            .any(|c| matches!(c, Command::PlanApply { step: 2 })),
        "{c:?}"
    );
    assert!(
        !applies(&ui.send(planned(&["a.rs"], &[]))),
        "it is not known yet what they are"
    );
    assert!(applies(&ui.send(diff())));
    ui.lacks("Yes");
}

#[test]
fn what_deserves_a_look_waits_for_one() {
    let cases: [(&[&str], &[&str], &str); 3] = [
        (
            &["a.rs", ".git/hooks/pre-commit"],
            &[],
            "can start something by itself",
        ),
        (&["a.rs", ".envrc"], &[], ".envrc can start"),
        (&["a.rs"], &["a.rs"], "You changed a.rs as well"),
    ];
    for (files, conflicts, why) in cases {
        for mode in [Work::Edits, Work::Auto] {
            let mut ui = Ui::busy(120, 36);
            ui.app.work = mode;
            ends(&mut ui, None);
            let mut c = ui.send(diff());
            ui.app.update(planned(files, conflicts));
            c.extend(ui.app.take_commands());
            ui.frame();
            assert!(!applies(&c), "{files:?}");
            (0..12).for_each(|_| ui.frame());
            ui.sees(why);
        }
    }
    // A failed check, and a turn that broke off.
    let mut ui = Ui::busy(120, 36);
    ui.app.work = Work::Auto;
    assert!(ends(&mut ui, Some(false)).is_empty());
    // Whoever asks first gets nothing by itself.
    let mut ui = Ui::busy(120, 36);
    assert!(ends(&mut ui, None).is_empty());
}

#[test]
fn leaving_the_mode_in_time_keeps_the_files_out() {
    let mut ui = Ui::busy(120, 36);
    ui.app.work = Work::Edits;
    ends(&mut ui, None);
    ui.send(planned(&["a.rs"], &[]));
    ui.say("/mode ask");
    assert!(!applies(&ui.send(diff())));
}

#[test]
fn a_plan_is_built_with_enter() {
    let mut ui = Ui::busy(120, 36);
    ui.app.work = Work::Plan;
    ends(&mut ui, None);
    ui.sees("enter builds it");
    assert!(ui.key(KeyCode::Enter).is_empty());
    ui.rest();
    ui.sees("The plan is there");
    ui.key(KeyCode::Right);
    let c = ui.key(KeyCode::Enter);
    assert!(
        matches!(&c[..], [Command::Prompt { text, .. }] if text == "Carry out the plan above."),
        "{c:?}"
    );
    assert_eq!(ui.app.work, Work::Edits);
}

#[test]
fn the_effort_is_a_bar() {
    let mut ui = Ui::new(120, 36, worked());
    ui.say("/effort");
    ui.rest();
    for word in [
        "How hard should it think?",
        "auto",
        "low",
        "high",
        "max",
        "◆",
    ] {
        ui.sees(word);
    }
    for _ in 0..9 {
        ui.key(KeyCode::Right);
    }
    ui.rest();
    ui.sees("Everything it has");
    let c = ui.key(KeyCode::Enter);
    assert!(
        matches!(&c[..], [Command::SetModel { model: None, effort: Some(e) }] if e == "max"),
        "{c:?}"
    );
    ui.rest();
    ui.lacks("How hard should it think?");
    ui.say("/effort");
    ui.key(KeyCode::Left);
    assert!(ui.key(KeyCode::Esc).is_empty(), "esc changes nothing");
}

#[test]
fn only_the_highest_effort_lights_up_and_only_for_a_while() {
    let mut ui = Ui::new(120, 36, worked());
    let violet = |ui: &Ui| {
        let cells = ui.term.backend().buffer().content();
        let lit = |c: &&ratatui::buffer::Cell| matches!(c.bg, ratatui::style::Color::Rgb(r, g, b) if b > r.max(g) + 20);
        cells.iter().filter(lit).count()
    };
    ui.say("/effort");
    ui.key(KeyCode::Right);
    ui.rest();
    assert_eq!(violet(&ui), 0);
    ui.key(KeyCode::End);
    ui.rest();
    assert!(violet(&ui) > 600, "{}", violet(&ui));
    // The letters stay.
    ui.sees("Everything it has");
    ui.key(KeyCode::Left);
    ui.rest();
    assert_eq!(violet(&ui), 0);
    ui.key(KeyCode::Right);
    ui.key(KeyCode::Enter);
    (0..30).for_each(|_| ui.frame());
    assert!(violet(&ui) > 100, "the prompt lights up");
    (0..4).for_each(|_| ui.rest());
    assert_eq!(violet(&ui), 0);
}

#[test]
fn a_bar_fits_every_window() {
    for (w, h) in [(20, 8), (40, 12), (60, 16), (80, 24), (200, 60)] {
        for colors in [Colors::True, Colors::None] {
            for line in [
                "/effort", "/mode", "/team", "/model", "/history", "/cost", "/race",
            ] {
                let mut ui = Ui::with(w, h, worked(), colors);
                ui.say(line);
                ui.rest();
                ui.key(KeyCode::Right);
                ui.key(KeyCode::Down);
                ui.rest();
                ui.key(KeyCode::Esc);
                ui.rest();
            }
        }
    }
}

#[test]
fn a_question_comes_before_a_bar() {
    let mut ui = Ui::busy(120, 36);
    ui.say("/effort");
    ui.send(Event::Ask {
        id: 1,
        run: 7,
        question: "Let it?".into(),
        detail: "rm x".into(),
        more: String::new(),
    });
    ui.sees("Let it?");
    ui.lacks("How hard should it think?");
}

#[test]
fn a_lead_is_spoken_to_by_name() {
    let mut ui = Ui::busy(120, 36);
    ui.send(Event::Delegated {
        parent: 7,
        child: 8,
        title: "The login page".into(),
    });
    ui.send(Event::Lead {
        run: 8,
        name: "Mochi".into(),
    });
    ui.send(Event::RunStarted {
        run: 8,
        from: 2,
        race: None,
        lane: 0,
    });
    ui.sees("@Mochi");
    let c = ui.say("@mochi keep the old names");
    assert!(
        matches!(&c[..], [Command::Steer { run: 8, text }] if text == "keep the old names"),
        "{c:?}"
    );
    // Nobody has that name, so it is an ordinary message.
    assert!(ui.say("@boo hello").is_empty());
}

#[test]
fn a_draft_can_be_put_aside() {
    let mut ui = Ui::new(120, 36, worked());
    ui.write("a long thought");
    ui.press(KeyCode::Char('s'), CTRL);
    assert!(ui.app.editor.is_empty());
    ui.write("first this");
    ui.press(KeyCode::Char('s'), CTRL);
    assert_eq!(ui.app.editor.text(), "a long thought");
    ui.press(KeyCode::Char('u'), CTRL);
    ui.app.editor.set("");
    ui.press(KeyCode::Char('s'), CTRL);
    assert_eq!(ui.app.editor.text(), "first this");
}

#[test]
fn a_team_starts_with_how_many_lead() {
    let mut ui = Ui::new(120, 36, worked());
    ui.say("/team");
    ui.rest();
    ui.sees("How many shall lead?");
    ui.key(KeyCode::Right);
    ui.key(KeyCode::Enter);
    assert_eq!(ui.app.editor.text(), "/team 2 ");
    let c = ui.say("add accounts");
    assert!(
        matches!(&c[..], [Command::Prompt { text, .. }] if text == "/team 2 add accounts"),
        "{c:?}"
    );
    // A plan changes nothing, and a team does.
    let mut ui = Ui::new(120, 36, worked());
    ui.app.work = Work::Plan;
    assert!(ui.say("/team 2 add accounts").is_empty());
}
