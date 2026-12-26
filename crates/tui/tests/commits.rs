//! The page of an apply when the agent made commits, branches or tags.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Terminal, backend::TestBackend};
use rw_core::*;
use rw_tui::{App, Colors, HomeLook, Mode, UiOptions, draw};
use std::time::Duration;

struct Ui {
    app: App,
    term: Terminal<TestBackend>,
}

impl Ui {
    /// The page of step 1, with these plans.
    fn new(files: &[&str], commits: CommitPlan) -> Ui {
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
        let changes: Vec<_> = (files.iter())
            .map(|p| Change {
                path: p.into(),
                kind: ChangeKind::Modified,
                added: 1,
                removed: 0,
                by_shell: false,
            })
            .collect();
        let step = |id: StepId| Step {
            id,
            parent: id.checked_sub(1),
            run: 1,
            kind: if id == 0 {
                StepKind::Root
            } else {
                StepKind::Model
            },
            title: format!("title {id}"),
            messages: vec![],
            layer: (id > 0).then_some(id),
            changes: if id > 0 { changes.clone() } else { vec![] },
            usage: Usage::default(),
            at: 0,
            took_ms: 0,
            typed: None,
        };
        let mut app = opts.app();
        app.update(Event::Ready {
            project: "/work/demo".into(),
            model: "model-x".into(),
            tree: Tree {
                steps: vec![step(0), step(1)],
            },
        });
        let mut ui = Ui {
            app,
            term: Terminal::new(TestBackend::new(110, 50)).unwrap(),
        };
        ui.rest();
        for c in "/apply".chars() {
            ui.key(KeyCode::Char(c));
        }
        let asked = ui.key(KeyCode::Enter);
        assert!(
            asked
                .iter()
                .any(|c| matches!(c, Command::PlanApply { step: 1 }))
        );
        ui.app.update(Event::CommitsPlanned {
            step: 1,
            plan: commits,
        });
        let plan = ApplyPlan {
            changes,
            ..Default::default()
        };
        ui.app.update(Event::ApplyPlanned { step: 1, plan });
        ui.rest();
        ui
    }
    fn key(&mut self, code: KeyCode) -> Vec<Command> {
        let sent = self.app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
        self.frame();
        sent.into_iter()
            .filter(|c| !matches!(c, Command::Diff { .. }))
            .collect()
    }
    fn answer(&mut self, n: char) -> Vec<Command> {
        self.key(KeyCode::Char(n));
        self.key(KeyCode::Enter)
    }
    fn frame(&mut self) {
        self.app.tick(Duration::from_millis(16));
        self.term.draw(|f| draw(&mut self.app, f)).unwrap();
    }
    fn rest(&mut self) {
        (0..62).for_each(|_| self.frame());
    }
    #[track_caller]
    fn sees(&self, text: &str) {
        let b = self.term.backend().buffer();
        let rows = b.content().chunks(b.area.width as usize);
        let screen: String = rows
            .map(|r| r.iter().map(|c| c.symbol()).collect::<String>() + "\n")
            .collect();
        assert!(screen.contains(text), "{text:?} is not in\n{screen}");
    }
}

fn commit(id: char, message: &str) -> CommitInfo {
    CommitInfo {
        id: id.to_string().repeat(40),
        author: "Ann <ann@b.c>".into(),
        message: message.into(),
        files: vec![
            ("a.rs".into(), ChangeKind::Modified),
            ("new.rs".into(), ChangeKind::Added),
        ],
    }
}

fn plan() -> CommitPlan {
    CommitPlan {
        branch: Some("main".into()),
        commits: vec![
            commit('a', "First\u{1b}[8m\n\nWhy it is so."),
            commit('b', "Second"),
        ],
        tip: Some("b".repeat(40)),
        ..Default::default()
    }
}

#[test]
fn commits_are_read_and_agreed_to() {
    let mut ui = Ui::new(&["a.rs", "new.rs"], plan());
    ui.sees("2 commits would go to main:");
    ui.sees("aaaaaaaaa  First<ESC>[8m");
    ui.sees("Why it is so.");
    ui.sees("Ann <ann@b.c>  ~a.rs  +new.rs");
    ui.sees("Apply 2 files and 2 commits for main?");
    ui.sees("Yes, with 2 commits");
    let sent = ui.answer('1');
    let [Command::ApplyWith { step: 1, take }] = &sent[..] else {
        panic!("{sent:?}")
    };
    assert_eq!(
        (take.tip.clone(), take.refs.len()),
        (Some("b".repeat(40)), 0)
    );
    assert!(ui.answer('1').is_empty(), "only once");
    let brought = Brought {
        branch: Some("main".into()),
        commits: 2,
        ..Default::default()
    };
    ui.app.update(Event::CommitsBrought { step: 1, brought });
    ui.app.update(Event::Applied {
        step: 1,
        id: "1".into(),
        files: 2,
    });
    ui.rest();
    ui.sees("Applied 2 files to demo and 2 commits to main. /unapply reverses it");
}

#[test]
fn files_can_go_without_their_commits() {
    let mut ui = Ui::new(&["a.rs", "new.rs"], plan());
    ui.sees("Yes, but only the files");
    let sent = ui.answer('2');
    assert!(matches!(sent[..], [Command::Apply { step: 1 }]), "{sent:?}");
    // Commits do not come with a part of the files.
    let mut ui = Ui::new(&["a.rs", "new.rs"], plan());
    ui.answer('3');
    ui.key(KeyCode::Char(' '));
    ui.key(KeyCode::Enter);
    ui.rest();
    ui.sees("The commits stay behind, as not all files are chosen");
    ui.sees("Apply 1 file to demo?");
    let sent = ui.answer('1');
    assert!(matches!(sent[..], [Command::Action { .. }]), "{sent:?}");
}

#[test]
fn branches_are_offered_and_reasons_are_given() {
    let mut p = plan();
    p.refs.push(NewRef {
        name: "refs/heads/feature".into(),
        tip: "c".repeat(40),
        switch: true,
        commits: vec![commit('c', "Third")],
    });
    // The files may be there from before.
    let mut ui = Ui::new(&[], p.clone());
    ui.sees("New branch feature with 1 commit, if you want it");
    ui.sees("Bring 2 commits for main?");
    ui.sees("Yes, bring 2 commits");
    ui.sees("Yes, with 2 commits and the new branch feature, and check it out");
    let sent = ui.answer('2');
    assert!(
        matches!(&sent[..], [Command::ApplyWith { take, .. }] if take.refs[0].0 == "refs/heads/feature"),
        "{sent:?}"
    );

    (p.tip, p.held) = (
        None,
        Some("2 commits cannot be brought: main has moved.".into()),
    );
    p.refs.clear();
    let mut ui = Ui::new(&["a.rs"], p);
    ui.sees("2 commits of the agent:");
    ui.sees("2 commits cannot be brought: main has moved.");
    ui.sees("Apply 1 file to demo?");
    let sent = ui.answer('1');
    assert!(matches!(sent[..], [Command::Apply { step: 1 }]), "{sent:?}");
    let brought = Brought {
        notes: vec!["The tag v1 was not made: it is there.".into()],
        ..Default::default()
    };
    ui.app.update(Event::CommitsBrought { step: 1, brought });
    ui.app.update(Event::Applied {
        step: 1,
        id: "1".into(),
        files: 1,
    });
    ui.rest();
    ui.sees("The tag v1 was not made: it is there.");
}
