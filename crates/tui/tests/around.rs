//! What is around the conversation: names of sessions and deleting them, without a terminal.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Terminal, backend::TestBackend};
use rw_core::*;
use rw_tui::{
    App, Colors, Effect, HomeLook, Host, Later, Mode, ModelChoice, SessionInfo, UiOptions, draw,
};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

/// What the interface asked of it.
#[derive(Default)]
struct World {
    asked: Mutex<Vec<String>>,
    helper: Mutex<Option<String>>,
}

impl Host for World {
    fn models(&self) -> Later<Result<Vec<ModelChoice>, String>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn cost(&self, _: Option<&str>, usage: &Usage) -> Option<f64> {
        Some(usage.output as f64)
    }
    fn efforts(&self, _: Option<&str>) -> Vec<String> {
        vec![]
    }
    fn helper(&self) -> Option<String> {
        self.helper.lock().unwrap().clone()
    }
    fn set_helper(&self, name: Option<&str>) -> Result<(), String> {
        if name == Some("x/none") {
            return Err("x/none cannot be used: there is no key".into());
        }
        *self.helper.lock().unwrap() = name.map(Into::into);
        Ok(())
    }
    fn rename(&self, name: &str) -> Result<String, String> {
        self.asked.lock().unwrap().push(format!("rename {name}"));
        match name {
            "bad" => Err("The disk is full".into()),
            name => Ok(name.into()),
        }
    }
}

struct Ui {
    app: App,
    term: Terminal<TestBackend>,
    world: Arc<World>,
}

fn step(id: StepId, kind: StepKind, message: Option<Message>) -> Step {
    Step {
        id,
        parent: id.checked_sub(1),
        run: 1,
        kind,
        title: format!("title {id}"),
        messages: message.into_iter().collect(),
        layer: None,
        changes: vec![],
        usage: Usage::default(),
        at: 0,
        took_ms: 0,
        typed: None,
    }
}

fn said() -> Tree {
    let answer = Message::Assistant {
        text: "It is done.".into(),
        calls: vec![],
        opaque: None,
    };
    let prompt = Message::User { text: "go".into() };
    Tree {
        steps: vec![
            step(0, StepKind::Root, None),
            step(1, StepKind::User, Some(prompt)),
            step(2, StepKind::Model, Some(answer)),
        ],
    }
}

impl Ui {
    fn new(tree: Tree) -> Ui {
        let world = Arc::new(World::default());
        let opts = UiOptions {
            theme: Mode::Dark,
            colors: Colors::True,
            look: HomeLook {
                theme: "off".into(),
                ..HomeLook::default()
            },
            can_switch: true,
            host: Some(world.clone()),
            reduced_motion: true,
            ..UiOptions::default()
        };
        let mut app = opts.app();
        app.update(Event::Ready {
            project: "/work/demo".into(),
            model: "model-x".into(),
            tree,
        });
        app.effects.clear();
        let term = Terminal::new(TestBackend::new(110, 34)).unwrap();
        let mut ui = Ui { app, term, world };
        ui.rest();
        ui
    }
    fn press(&mut self, code: KeyCode, mods: KeyModifiers) -> Vec<Command> {
        let c = self.app.on_key(KeyEvent::new(code, mods));
        self.rest();
        c
    }
    fn key(&mut self, code: KeyCode) -> Vec<Command> {
        self.press(code, KeyModifiers::NONE)
    }
    fn say(&mut self, text: &str) -> Vec<Command> {
        for c in text.chars() {
            self.key(KeyCode::Char(c));
        }
        self.key(KeyCode::Enter)
    }
    fn rest(&mut self) {
        self.app.tick(Duration::from_millis(900));
        self.term.draw(|f| draw(&mut self.app, f)).unwrap();
    }
    fn effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.app.effects)
    }
    fn screen(&self) -> String {
        let b = self.term.backend().buffer();
        let row = |r: &[ratatui::buffer::Cell]| r.iter().map(|c| c.symbol()).collect::<String>();
        let rows = b.content().chunks(b.area.width as usize).map(row);
        rows.map(|r| r.trim_end().to_string() + "\n").collect()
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
fn the_open_session_gets_a_name() {
    let mut ui = Ui::new(said());
    assert!(ui.say("/rename The new parser").is_empty());
    ui.sees("This session is called \"The new parser\" now");
    ui.say("/rename bad");
    ui.sees("The disk is full");
    // The name can still be written when the command was picked from the list.
    ui.say("/renam");
    assert_eq!(ui.app.editor.text(), "/rename ");
    ui.say("x");
    let asked = ui.world.asked.lock().unwrap().clone();
    assert_eq!(asked, ["rename The new parser", "rename bad", "rename x"]);
}

#[test]
fn a_session_is_deleted_only_after_a_second_question() {
    let mut ui = Ui::new(said());
    let past = |id: &str, title: &str| SessionInfo {
        id: id.into(),
        title: title.into(),
        when: "2 h ago".into(),
        steps: 9,
        prompts: vec![],
    };
    ui.app
        .set_past(vec![past("s1", "Fix the lexer"), past("s2", "Dark theme")]);
    ui.say("/sessions");
    assert_eq!(ui.effects(), [Effect::WeighSessions]);
    ui.lacks("12 MB");
    ui.key(KeyCode::Down);
    ui.app.set_sizes(vec![
        ("s1".into(), "3 kB".into()),
        ("s2".into(), "12 MB".into()),
    ]);
    ui.rest();
    ui.sees("2 h ago, 9 steps, 12 MB");

    let ctrl_x = |ui: &mut Ui| ui.press(KeyCode::Char('x'), KeyModifiers::CONTROL);
    ctrl_x(&mut ui);
    ui.sees("Delete the session \"Dark theme\" for good?");
    // Enter alone, a no and esc leave it.
    ui.key(KeyCode::Enter);
    ui.key(KeyCode::Char('2'));
    ui.key(KeyCode::Enter);
    assert_eq!(ui.effects(), []);
    ui.sees("Which session?");
    ui.sees("Dark theme");
    ui.key(KeyCode::Down);
    ctrl_x(&mut ui);
    ui.key(KeyCode::Char('1'));
    ui.key(KeyCode::Enter);
    assert_eq!(ui.effects(), [Effect::DeleteSession("s2".into())]);
    ui.lacks("Dark theme");
    ui.sees("Fix the lexer");
    // It is still there after all.
    ui.app
        .deleted("s2", Err("it is open in another Rewind".into()));
    ui.key(KeyCode::Esc);
    ui.sees("open in another Rewind");
    ui.say("/sessions");
    ui.sees("Dark theme");
    ui.key(KeyCode::Esc);
    assert!(!ui.app.quit);
}

#[test]
fn a_model_for_helpers_is_chosen_and_taken_away() {
    let mut ui = Ui::new(said());
    assert!(ui.say("/helpers").is_empty());
    assert_eq!(ui.effects(), [Effect::ListModels]);
    let model = |id: &str| ModelChoice {
        id: id.into(),
        about: "$1 in, $5 out".into(),
    };
    ui.app
        .set_models(Ok(vec![model("x/large"), model("x/small")]));
    ui.rest();
    ui.sees("Which model works for helpers?");
    ui.sees("the same as yours");
    ui.say("small");
    ui.sees("New helpers use x/small");
    assert_eq!(ui.world.helper(), Some("x/small".into()));
    ui.say("/status");
    ui.sees("work with x/small");
    ui.key(KeyCode::Esc);
    ui.say("/helpers x/none");
    ui.sees("there is no key");
    assert_eq!(ui.world.helper(), Some("x/small".into()));
    ui.say("/helpers");
    ui.sees("works for helpers now");
    ui.say("the same");
    ui.sees("Helpers use the model of the session");
    assert_eq!(ui.world.helper(), None);
    // The other list of models fills itself in the same way.
    ui.say("/helpers x/large");
    ui.say("/helpers off");
    assert_eq!(ui.world.helper(), None);
}

#[test]
fn a_side_question_has_a_page_of_its_own() {
    let mut ui = Ui::new(said());
    ui.app.update(Event::RunStarted {
        run: 7,
        from: 2,
        race: None,
        lane: 0,
    });
    assert!(ui.say("/btw").is_empty());
    let sent = ui.say("which port was it?");
    assert!(
        matches!(&sent[..], [Command::Aside { id: 1, at: 2, text }] if text == "which port was it?"),
        "{sent:?}"
    );
    ui.sees("which port was it?");
    ui.sees("Thinking about it");
    ui.sees("esc stop and go back");
    let hear = |ui: &mut Ui, e: Event| {
        ui.app.update(e);
        ui.rest();
    };
    let text = |id, text: &str| Event::AsideText {
        id,
        text: text.into(),
    };
    hear(
        &mut ui,
        Event::AsideWaiting {
            id: 1,
            until: 0,
            reason: "too many requests".into(),
        },
    );
    ui.sees("Waiting for the server: too many requests");
    hear(&mut ui, text(1, "It was **81"));
    // One from before says nothing here.
    hear(&mut ui, text(9, "wrong"));
    hear(&mut ui, text(1, "23**.\x1b[2J"));
    ui.sees("It was 8123.");
    ui.lacks("wrong");
    let usage = Usage {
        input: 2000,
        output: 3,
        cached: 0,
    };
    hear(&mut ui, Event::AsideSpent { model: None, usage });
    hear(&mut ui, Event::AsideEnded { id: 1, error: None });
    ui.sees("stays out of the conversation");
    assert!(ui.key(KeyCode::Esc).is_empty());
    ui.lacks("8123");
    assert_eq!(ui.app.tree.steps.len(), 3);
    ui.say("/cost");
    ui.sees("1 side question, counted in");
    ui.sees("Sent      2,000 tokens");
    ui.sees("about $3.00");
    ui.key(KeyCode::Esc);

    // Going away before the end stops it, and the next one can be typed right away.
    ui.say("/btw first");
    let sent = ui.key(KeyCode::Char('/'));
    assert!(
        matches!(sent[..], [Command::StopAside { id: 2 }]),
        "{sent:?}"
    );
    let sent = ui.say("btw second");
    assert!(
        matches!(&sent[..], [Command::Aside { id: 3, .. }]),
        "{sent:?}"
    );
    hear(
        &mut ui,
        Event::AsideEnded {
            id: 3,
            error: Some("There is no key".into()),
        },
    );
    ui.sees("There is no key");
}
