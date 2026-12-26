//! `/model` and `/connect`, from an empty machine to a model in use, without a terminal.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{Terminal, backend::TestBackend};
use rw_core::{Command, Event, Tree, Usage};
use rw_tui::{
    App, Colors, Effect, HomeLook, Host, Mode, ModelChoice, UiOptions,
    connect::{Account, Answer, Ask, Model, Secret, Tell, Way},
    draw,
};
use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

struct World;

impl Host for World {
    fn models(&self) -> Pin<Box<dyn Future<Output = Result<Vec<ModelChoice>, String>> + Send>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn cost(&self, _: Option<&str>, _: &Usage) -> Option<f64> {
        None
    }
    fn efforts(&self, model: Option<&str>) -> Vec<String> {
        match model {
            Some("ollama/tiny") => vec!["low".into()],
            _ => vec![],
        }
    }
    fn beside(&self, model: Option<&str>) -> Option<String> {
        model?
            .starts_with("chatgpt/")
            .then(|| "Using ChatGPT plan".into())
    }
    fn can_connect(&self) -> bool {
        true
    }
    fn connect(&self, _: Ask, _: Tell) {
        unreachable!("the terminal loop calls this, and there is none")
    }
}

struct Ui {
    app: App,
    term: Terminal<TestBackend>,
}

impl Ui {
    fn new(w: u16, h: u16) -> Ui {
        let opts = UiOptions {
            theme: Mode::Dark,
            colors: Colors::True,
            look: HomeLook {
                theme: "off".into(),
                ..HomeLook::default()
            },
            host: Some(Arc::new(World)),
            reduced_motion: true,
            ..UiOptions::default()
        };
        let mut app = opts.app();
        let mut tree = Tree::default();
        tree.steps.push(
            serde_json::from_value(serde_json::json!({"id": 0, "parent": null, "run": 0, "kind": "root", "title": "",
                "messages": [], "layer": null, "changes": [], "usage": {"input": 0, "output": 0, "cached": 0}, "at": 0,
                "took_ms": 0}))
            .unwrap(),
        );
        app.update(Event::Ready {
            project: "/work/demo".into(),
            model: "model-x".into(),
            tree,
        });
        let mut ui = Ui {
            app,
            term: Terminal::new(TestBackend::new(w, h)).unwrap(),
        };
        ui.frame();
        ui
    }
    fn frame(&mut self) {
        self.app.tick(Duration::from_millis(300));
        self.term.draw(|f| draw(&mut self.app, f)).unwrap();
    }
    fn key(&mut self, code: KeyCode) -> Vec<Command> {
        self.press(code, KeyModifiers::NONE)
    }
    fn press(&mut self, code: KeyCode, mods: KeyModifiers) -> Vec<Command> {
        let c = self.app.on_key(KeyEvent::new(code, mods));
        self.frame();
        c
    }
    fn write(&mut self, text: &str) {
        text.chars().for_each(|c| drop(self.key(KeyCode::Char(c))));
    }
    /// What the program around it was asked for.
    fn asked(&mut self) -> Vec<Ask> {
        let all = std::mem::take(&mut self.app.effects).into_iter();
        all.filter_map(|e| match e {
            Effect::Connect(a) => Some(a),
            _ => None,
        })
        .collect()
    }
    fn hear(&mut self, a: Answer) {
        self.app.connected(a);
        self.frame();
        if std::env::var_os("SHOW").is_some() {
            println!("{}\n{}", self.screen(), "=".repeat(100));
        }
    }
    fn screen(&self) -> String {
        let b = self.term.backend().buffer();
        let rows = b.content.chunks(b.area.width as usize);
        let rows = rows.map(|r| {
            r.iter()
                .map(|c| c.symbol())
                .collect::<String>()
                .trim_end()
                .to_string()
        });
        rows.collect::<Vec<_>>().join("\n")
    }
    fn shows(&self, text: &str) {
        assert!(
            self.screen().contains(text),
            "no \"{text}\" in:\n{}",
            self.screen()
        );
    }
    /// The line with the mark.
    fn marked(&self) -> String {
        let screen = self.screen();
        let line = screen.lines().rfind(|l| l.trim_start().starts_with('▸'));
        line.unwrap_or_default().to_string()
    }
}

fn facts(all: &[(&str, &str)]) -> Vec<(String, String)> {
    all.iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

fn accounts(router: bool) -> Vec<Account> {
    let account = |id: &str, name: &str, on, note: &str, ways: &[Way]| Account {
        id: id.into(),
        name: name.into(),
        on,
        note: note.into(),
        ways: ways.to_vec(),
        ours: on,
        facts: facts(&[
            (
                "Costs",
                "You pay per token from credits, at the price of the company that runs the model.",
            ),
            (
                "Free",
                "Models with a price of zero need no credits. 20 requests a minute and 50 a day.",
            ),
            ("Content", "Depends on the company that runs the model."),
        ]),
        page: "https://keys.example.com".into(),
        need: (id == "cloudflare").then(|| "Account ID".into()),
    };
    vec![
        account(
            "openrouter",
            "OpenRouter",
            router,
            "sign in; has free models",
            &[Way::Login, Way::Key],
        ),
        account(
            "chatgpt",
            "ChatGPT",
            false,
            "sign in, and use your plan",
            &[Way::Login],
        ),
        account("mistral", "Mistral", false, "needs a key", &[Way::Key]),
        account(
            "cloudflare",
            "Cloudflare Workers AI",
            false,
            "needs a key",
            &[Way::Key],
        ),
        account("own", "Your own address", false, "any server", &[Way::Own]),
    ]
}

fn model(id: &str, free: bool) -> Model {
    Model {
        id: format!("openrouter/{id}"),
        name: id.into(),
        about: "OpenRouter  262k context".into(),
        free,
        facts: facts(&[
            ("Limits", "20 requests a minute and 50 a day."),
            ("Content", "May be read by people."),
        ]),
        ..Model::default()
    }
}

fn router() -> Answer {
    let blind = Model {
        warning: Some("cannot call tools".into()),
        ..model("a/blind:free", true)
    };
    let list = vec![blind, model("b/coder:free", true), model("c/paid", false)];
    Answer::Models {
        from: "openrouter".into(),
        list,
    }
}

#[test]
fn from_nothing_to_a_free_model() {
    for (w, h) in [(80, 24), (200, 60)] {
        let mut ui = Ui::new(w, h);
        ui.write("/model");
        ui.key(KeyCode::Enter);
        assert_eq!(ui.asked(), [Ask::Look]);
        ui.shows("looking around");
        ui.hear(Answer::Accounts(accounts(false)));
        ui.hear(Answer::Looked);
        // Nothing to choose from, so it goes to where one gets something.
        ui.shows("Not connected");
        assert!(ui.marked().contains("OpenRouter"), "{}", ui.screen());
        // The list has what decides, the page behind it all there is to know.
        ui.shows("You pay per token");
        assert!(!ui.screen().contains("20 requests a minute"));

        ui.key(KeyCode::Enter);
        ui.shows("20 requests a minute");
        ui.shows("Sign in with the browser");
        ui.key(KeyCode::Enter);
        assert_eq!(
            ui.asked(),
            [Ask::Login {
                id: "openrouter".into(),
                by_link: false
            }]
        );
        let link = format!("https://openrouter.example.com/auth?x={}", "y".repeat(150));
        ui.hear(Answer::Link {
            link: link.clone(),
            help: "On another machine: ssh".into(),
            opened: true,
        });
        ui.shows("Your browser opens the page");
        ui.press(KeyCode::Char('y'), KeyModifiers::CONTROL);
        assert!(ui.app.effects.contains(&Effect::Copy(link)));
        ui.asked();
        ui.app.on_paste("the-code\n");
        ui.key(KeyCode::Enter);
        assert_eq!(ui.asked(), [Ask::Paste("the-code".into())]);

        ui.hear(Answer::Done {
            text: "OpenRouter is connected.".into(),
            id: Some("openrouter".into()),
        });
        ui.hear(Answer::Accounts(accounts(true)));
        ui.hear(router());
        ui.shows("OpenRouter is connected.");
        ui.shows("Free");
        // The first that can do the work, not the first of all.
        assert!(ui.marked().contains("b/coder:free"), "{}", ui.screen());
        ui.shows("May be read by people");

        let done = ui.key(KeyCode::Enter);
        let id = "openrouter/b/coder:free".to_string();
        assert!(
            matches!(&done[..], [Command::SetModel { model: Some(m), effort: None }] if *m == id)
        );
        assert_eq!(ui.asked(), [Ask::Use { model: id }]);
        assert!(ui.app.page.is_none());
    }
}

#[test]
fn a_key_never_shows() {
    let mut ui = Ui::new(100, 30);
    ui.write("/connect");
    ui.key(KeyCode::Enter);
    ui.asked();
    ui.hear(Answer::Accounts(accounts(false)));
    ui.write("cloud");
    assert!(ui.marked().contains("Cloudflare"), "{}", ui.screen());
    ui.key(KeyCode::Enter);
    ui.shows("You make one at https://keys.example.com");
    ui.app.on_paste("sk-secret-1234");
    ui.frame();
    assert!(
        !ui.screen().contains("sk-") && ui.screen().contains("•••"),
        "{}",
        ui.screen()
    );
    ui.key(KeyCode::Enter);
    ui.shows("Account ID for Cloudflare");
    assert_eq!(ui.asked(), []);
    ui.write("abc");
    ui.shows("abc");
    ui.key(KeyCode::Enter);
    let asked = ui.asked();
    let key = Secret("sk-secret-1234".into());
    assert_eq!(
        asked,
        [Ask::Key {
            id: "cloudflare".into(),
            key,
            need: Some("abc".into())
        }]
    );
    assert!(!format!("{asked:?}").contains("sk-secret"));
    ui.shows("Checking the key");
    // Wrong: the field is there again.
    ui.hear(Answer::Wrong("Cloudflare does not accept this key".into()));
    ui.shows("does not accept this key");
    ui.shows("Paste it here");
    ui.key(KeyCode::Esc);
    ui.shows("Not connected");
    ui.key(KeyCode::Esc);
    assert!(ui.app.page.is_none());
}

#[test]
fn a_local_model_comes_first_and_a_poor_one_is_explained() {
    let mut ui = Ui::new(100, 30);
    ui.app.effort = Some("high".into());
    ui.write("/model");
    ui.key(KeyCode::Enter);
    ui.asked();
    ui.hear(Answer::Accounts(accounts(true)));
    ui.hear(router());
    let near = |id: &str, warning: Option<&str>| Model {
        id: format!("ollama/{id}"),
        name: id.into(),
        about: "Ollama  5.2 GB".into(),
        local: true,
        warning: warning.map(str::to_string),
        ..Model::default()
    };
    // The mark was moved, so what comes in above does not push it to another model.
    ui.key(KeyCode::Down);
    let was = ui.marked();
    let list = vec![near("tiny", None), near("old", Some("cannot call tools"))];
    ui.hear(Answer::Models {
        from: "ollama".into(),
        list,
    });
    assert_eq!(ui.marked(), was);
    let screen = ui.screen();
    assert!(
        screen.find("On this machine") < screen.find("Free"),
        "{screen}"
    );

    ui.write("old");
    assert_eq!(ui.key(KeyCode::Enter).len(), 0);
    ui.shows("enter again uses it all the same");
    ui.press(KeyCode::Char('u'), KeyModifiers::CONTROL);
    ui.write("tiny");
    ui.press(KeyCode::Char('t'), KeyModifiers::CONTROL);
    assert_eq!(
        ui.asked(),
        [Ask::Test {
            model: "ollama/tiny".into()
        }]
    );
    ui.shows("Asking ollama/tiny");
    ui.hear(Answer::Done {
        text: "tiny answered after 0.4 seconds.".into(),
        id: None,
    });
    ui.shows("after 0.4 seconds");
    // It has no level "high", which would be refused.
    let done = ui.key(KeyCode::Enter);
    assert!(
        matches!(&done[..], [Command::SetModel { effort: Some(e), .. }] if e == "default"),
        "{done:?}"
    );
}

#[test]
fn the_plan_shows_beside_the_model() {
    let mut ui = Ui::new(100, 30);
    ui.write("/model chatgpt/gpt-7");
    ui.key(KeyCode::Enter);
    ui.app.update(Event::ModelChanged {
        model: "gpt-7".into(),
        effort: None,
    });
    (0..30).for_each(|_| ui.frame());
    ui.shows("gpt-7  Using ChatGPT plan");
}

#[test]
fn stopping_a_sign_in_and_the_mouse() {
    let mut ui = Ui::new(100, 30);
    ui.write("/connect");
    ui.key(KeyCode::Enter);
    ui.asked();
    ui.hear(Answer::Accounts(accounts(false)));
    let y = ui
        .screen()
        .lines()
        .position(|l| l.contains("ChatGPT"))
        .unwrap() as u16;
    let mouse = |kind| MouseEvent {
        kind,
        column: 8,
        row: y,
        modifiers: KeyModifiers::NONE,
    };
    for _ in 0..2 {
        ui.app
            .on_mouse(mouse(MouseEventKind::Down(MouseButton::Left)));
        ui.frame();
    }
    ui.key(KeyCode::Down);
    ui.key(KeyCode::Enter);
    assert_eq!(
        ui.asked(),
        [Ask::Login {
            id: "chatgpt".into(),
            by_link: true
        }]
    );
    ui.key(KeyCode::Esc);
    assert_eq!(ui.asked(), [Ask::Stop]);
    ui.shows("Sign in with the browser");
    // A question from a run comes first, and the screen is there again after it.
    let ask = Event::Ask {
        id: 1,
        run: 0,
        question: "Use the network?".into(),
        detail: String::new(),
        more: String::new(),
    };
    ui.app.update(ask);
    ui.frame();
    ui.shows("Use the network?");
    (0..3).for_each(|_| ui.frame());
    // What is typed there may be a key, and must not turn up anywhere else.
    "sk-se1".chars().for_each(|c| {
        drop(
            ui.app
                .on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)),
        )
    });
    ui.app.on_paste("sk-secret");
    ui.key(KeyCode::Enter);
    assert_eq!(ui.app.editor.text(), "");
    ui.shows("Use the network?");
    (0..80).for_each(|_| ui.frame());
    ui.key(KeyCode::Esc);
    ui.shows("Sign in with the browser");
}
