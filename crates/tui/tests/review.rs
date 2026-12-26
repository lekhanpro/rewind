//! Reading changes on the pages of /diff and /apply, from the outside: search, folds, files and comments.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Terminal, backend::TestBackend, style::Modifier};
use rw_core::*;
use rw_tui::{App, Colors, HomeLook, Mode, UiOptions, draw};
use std::time::Duration;

const DIFF: &str = "\
diff --git a/src/cart.py b/src/cart.py
--- a/src/cart.py
+++ b/src/cart.py
@@ -1,8 +1,8 @@
 import money
 
 def total(items):
     start = 0
-    return sum(items)
+    return start + sum(items)
 
 def last(items):
     return items[-1]
@@ -40,6 +40,7 @@
 # far
 # away
 # from it
+Total = total
 # the
 # very
 # end
diff --git a/src/tax.py b/src/tax.py
--- a/src/tax.py
+++ b/src/tax.py
@@ -1,1 +1,2 @@
 rate = 2
+total_rate = 3
";

struct Ui {
    app: App,
    term: Terminal<TestBackend>,
}

fn step(id: StepId, parent: Option<StepId>, kind: StepKind) -> Step {
    let change = |p: &str| Change {
        path: p.into(),
        kind: ChangeKind::Modified,
        added: 1,
        removed: 1,
        by_shell: false,
    };
    let works = kind == StepKind::Model;
    Step {
        id,
        parent,
        run: 1,
        kind,
        title: format!("title {id}"),
        messages: vec![],
        layer: works.then_some(id),
        changes: works.then(|| change("src/cart.py")).into_iter().collect(),
        usage: Usage::default(),
        at: 0,
        took_ms: 0,
        typed: None,
    }
}

impl Ui {
    fn new(height: u16) -> Ui {
        let look = HomeLook {
            theme: "off".into(),
            ..Default::default()
        };
        let opts = UiOptions {
            theme: Mode::Dark,
            colors: Colors::True,
            look,
            ..Default::default()
        };
        let steps = vec![
            step(0, None, StepKind::Root),
            step(1, Some(0), StepKind::User),
            step(2, Some(1), StepKind::Model),
        ];
        let mut app = opts.app();
        app.update(Event::Ready {
            project: "/work/demo".into(),
            model: "model-x".into(),
            tree: Tree { steps },
        });
        let term = Terminal::new(TestBackend::new(120, height)).unwrap();
        let mut ui = Ui { app, term };
        ui.rest();
        ui
    }
    fn rest(&mut self) {
        self.app.tick(Duration::from_secs(1));
        let app = &mut self.app;
        self.term.draw(|f| draw(app, f)).unwrap();
    }
    fn key(&mut self, code: KeyCode) -> Vec<Command> {
        let sent = self.app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
        self.rest();
        sent
    }
    fn keys(&mut self, text: &str) -> Vec<Command> {
        text.chars()
            .flat_map(|c| self.key(KeyCode::Char(c)))
            .collect()
    }
    fn say(&mut self, text: &str) -> Vec<Command> {
        self.keys(text);
        self.key(KeyCode::Enter)
    }
    fn send(&mut self, e: Event) {
        self.app.update(e);
        self.rest();
    }
    fn text(&self) -> String {
        let buf = self.term.backend().buffer();
        let w = buf.area.width as usize;
        let lines = buf.content.chunks(w).map(|l| {
            let line: String = l.iter().map(|c| c.symbol()).collect();
            line.trim_end().to_string() + "\n"
        });
        lines.collect()
    }
    #[track_caller]
    fn sees(&self, words: &str) {
        assert!(
            self.text().contains(words),
            "no {words:?} in\n{}",
            self.text()
        );
    }
    #[track_caller]
    fn lacks(&self, words: &str) {
        assert!(
            !self.text().contains(words),
            "{words:?} in\n{}",
            self.text()
        );
    }
    fn last(&self) -> String {
        self.text().lines().last().unwrap().trim().to_string()
    }
    /// The line with the mark.
    fn marked(&self) -> String {
        let text = self.text();
        let line = text.lines().find_map(|l| l.strip_prefix("▸ "));
        line.unwrap_or_default()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }
    fn lit(&self) -> String {
        let buf = self.term.backend().buffer();
        let on = buf
            .content
            .iter()
            .filter(|c| c.modifier.contains(Modifier::REVERSED));
        on.map(|c| c.symbol()).collect()
    }
    fn diff(&mut self) {
        let asked = self.say("/diff");
        assert!(
            matches!(
                asked[..],
                [Command::Diff {
                    step: 2,
                    whole: true
                }]
            ),
            "{asked:?}"
        );
        self.has(2);
    }
    fn has(&mut self, step: StepId) {
        self.send(Event::Diff {
            step,
            whole: true,
            text: DIFF.into(),
        });
    }
}

#[test]
fn searching_folding_and_going_from_file_to_file() {
    let mut ui = Ui::new(16);
    ui.say("/diff");
    // Nothing to do yet, so nothing is offered.
    assert_eq!(ui.last(), "a apply   esc back");
    ui.has(2);
    let last = ui.last();
    assert!(
        last.starts_with("j k mark a line   / search   f fold   [ ] files   a apply   esc back"),
        "{last}"
    );
    ui.key(KeyCode::Char('/'));
    ui.keys("total");
    assert!(ui.last().starts_with("/total"), "{}", ui.last());
    ui.key(KeyCode::Enter);
    assert_eq!(ui.marked(), "3 def total(items):");
    assert!(ui.last().contains("n N match 1 of 3"), "{}", ui.last());
    // In small letters it finds both kinds.
    let mut seen = vec![];
    for _ in 0..4 {
        ui.key(KeyCode::Char('n'));
        seen.push(ui.marked());
    }
    assert_eq!(
        seen,
        [
            "43 + Total = total",
            "2 + total_rate = 3",
            "3 def total(items):",
            "43 + Total = total"
        ]
    );
    assert!(ui.lit().contains("Totaltotal"), "{}", ui.lit());
    ui.key(KeyCode::Char('N'));
    assert_eq!(ui.marked(), "3 def total(items):");
    ui.key(KeyCode::Char('/'));
    ui.say("Total");
    assert!(ui.last().contains("match 1 of 1"), "{}", ui.last());
    ui.key(KeyCode::Char('/'));
    ui.say("nowhere");
    ui.lacks("match");

    ui.key(KeyCode::Home);
    ui.key(KeyCode::Char('f'));
    ui.lacks("import money");
    ui.lacks("# far");
    ui.sees("return start + sum(items)");
    assert!(ui.last().contains("f unfold"), "{}", ui.last());
    ui.key(KeyCode::Char('f'));
    ui.sees("import money");

    ui.key(KeyCode::Char(']'));
    assert!(ui.marked().starts_with("src/cart.py"), "{}", ui.text());
    ui.key(KeyCode::Char(']'));
    assert!(ui.marked().starts_with("src/tax.py"), "{}", ui.text());
    ui.key(KeyCode::Char(']'));
    assert!(ui.marked().starts_with("src/tax.py"), "{}", ui.text());
    ui.key(KeyCode::Char('j'));
    assert_eq!(ui.marked(), "1 rate = 2");
    ui.key(KeyCode::Char('['));
    ui.key(KeyCode::Char('['));
    assert!(ui.marked().starts_with("src/cart.py"), "{}", ui.text());
    // The keys of the page still work.
    let sent = ui.key(KeyCode::Char('a'));
    assert!(
        matches!(sent[..], [Command::PlanApply { step: 2 }]),
        "{sent:?}"
    );
}

#[test]
fn comments_go_all_together_and_only_when_they_are_sent() {
    let mut ui = Ui::new(40);
    ui.keys("a draft");
    ui.app
        .on_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    ui.diff();
    ui.lacks("c comment");
    ui.key(KeyCode::Char('c'));
    ui.sees("j and k mark the line to comment on");
    ui.key(KeyCode::Char('/'));
    ui.say("start +");
    assert!(ui.last().starts_with("c comment"), "{}", ui.last());
    ui.key(KeyCode::Char('c'));
    // Keys with a meaning of their own are letters here.
    ui.keys("s: why f?");
    ui.app.on_paste(" and\n  not a");
    ui.rest();
    assert!(
        ui.last().starts_with("src/cart.py:5  s: why f?and not a"),
        "{}",
        ui.last()
    );
    assert!(ui.key(KeyCode::Enter).is_empty());
    ui.sees("» s: why f?and not a");
    ui.key(KeyCode::Char('k'));
    assert_eq!(ui.marked(), "5 - return sum(items)");
    ui.key(KeyCode::Char('c'));
    ui.keys("gone");
    ui.key(KeyCode::Enter);
    ui.key(KeyCode::Char('c'));
    ui.keys(" too soon");
    ui.key(KeyCode::Enter);
    ui.sees("» gone too soon");
    // One that is left is not kept, and one without words goes.
    ui.key(KeyCode::Char('k'));
    ui.key(KeyCode::Char('c'));
    ui.keys("no");
    ui.key(KeyCode::Esc);
    assert!(ui.last().starts_with("s send 2 comments"), "{}", ui.last());
    ui.key(KeyCode::Char('c'));
    ui.say("x");
    ui.key(KeyCode::Char('c'));
    ui.key(KeyCode::Backspace);
    ui.key(KeyCode::Enter);
    assert!(ui.last().starts_with("s send 2 comments"), "{}", ui.last());

    // Leaving the page sends nothing and loses nothing, and the next step has them, too.
    assert!(ui.key(KeyCode::Esc).is_empty());
    ui.sees("Your 2 comments are not sent yet. /diff has them");
    ui.send(Event::RunStarted {
        run: 5,
        from: 2,
        race: None,
        lane: 0,
    });
    let mut next = step(3, Some(2), StepKind::Model);
    next.run = 5;
    ui.send(Event::StepAdded { step: next });
    ui.send(Event::RunChanged {
        run: 5,
        state: RunState::Done { passed: None },
        note: String::new(),
    });
    let asked = ui.say("/diff");
    assert!(
        matches!(asked.last(), Some(Command::Diff { step: 3, .. })),
        "{asked:?}"
    );
    ui.has(3);
    ui.sees("» gone too soon");
    let sent = ui.key(KeyCode::Char('s'));
    let [Command::Prompt { at, text }] = &sent[..] else {
        panic!("{sent:?}")
    };
    let want = "My comments on your changes:\n\nsrc/cart.py, line 5 before your changes:\n    -     return sum(items)\ngone \
                too soon\n\nsrc/cart.py, line 5:\n    +     return start + sum(items)\ns: why f?and not a";
    assert_eq!((*at, &**text), (3, want));
    // They are not sent twice.
    ui.say("/diff");
    ui.lacks("send");
}

#[test]
fn the_page_before_applying_has_the_same_keys_beside_its_question() {
    let mut ui = Ui::new(40);
    let asked = ui.say("/apply");
    assert!(
        matches!(
            asked[..],
            [Command::PlanApply { step: 2 }, Command::Diff { .. }]
        ),
        "{asked:?}"
    );
    ui.has(2);
    let change = |p: &str| Change {
        path: p.into(),
        kind: ChangeKind::Modified,
        added: 1,
        removed: 1,
        by_shell: false,
    };
    ui.send(Event::ApplyPlanned {
        step: 2,
        plan: ApplyPlan {
            changes: vec![change("src/cart.py"), change("src/tax.py")],
            ..Default::default()
        },
    });
    ui.key(KeyCode::Char(']'));
    ui.key(KeyCode::Char(']'));
    assert!(ui.marked().starts_with("src/tax.py"), "{}", ui.text());
    ui.key(KeyCode::Char('j'));
    ui.key(KeyCode::Char('j'));
    assert_eq!(ui.marked(), "2 + total_rate = 3");
    ui.key(KeyCode::Char('c'));
    // A number is no answer to the question here, and enter agrees to nothing.
    assert!(ui.say("1").is_empty());
    ui.sees("» 1");
    assert!(
        ui.last().contains("enter answer") && ui.last().contains("s send 1 comment"),
        "{}",
        ui.last()
    );
    let sent = ui.key(KeyCode::Char('s'));
    let text = "My comments on your changes:\n\nsrc/tax.py, line 2:\n    + total_rate = 3\n1";
    assert!(
        matches!(&sent[..], [Command::Prompt { at: 2, text: t }] if t == text),
        "{sent:?}"
    );
    ui.lacks("Apply 2 files");
}
