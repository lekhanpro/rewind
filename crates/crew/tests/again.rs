//! Crews fed by the engine alone: workflows, comments on finished work, prices, and coming back after the program was
//! closed.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{buffer::Buffer, layout::Rect};
use rw_core::{
    Change, ChangeKind, Choice, Command, Event as Core, FileConflict, Message, RunState, Step,
    StepKind, ToolCall, Tree, Usage, WorkflowPhase,
};
use rw_crew::*;
use std::time::{Duration, Instant};

const T0: u64 = 1_700_000_000_000;
const DONE: RunState = RunState::Done { passed: None };

/// The engine, as far as the crew can tell: a tree that stays, and events.
struct Rig {
    tree: Tree,
    crew: Crew,
    view: View,
    file: String,
    now: u64,
}

impl Rig {
    fn new() -> Self {
        let root = Step {
            id: 0,
            parent: None,
            run: 0,
            kind: StepKind::Root,
            title: "Start".into(),
            messages: vec![],
            layer: None,
            changes: vec![],
            usage: Usage::default(),
            at: T0,
            took_ms: 0,
            typed: None,
        };
        let mut rig = Rig {
            tree: Tree { steps: vec![root] },
            crew: Crew::default(),
            view: View::new(Theme::dark()),
            file: String::new(),
            now: T0,
        };
        rig.start();
        rig
    }
    /// The program begins, with whatever is on disk.
    fn start(&mut self) {
        (self.crew, self.view) = (Crew::default(), View::new(Theme::dark()));
        self.view.still = true;
        self.crew.recall(&self.file, &self.tree);
        let ready = Core::Ready {
            project: "/p".into(),
            model: "session-model".into(),
            tree: self.tree.clone(),
        };
        self.hear(ready);
    }
    fn hear(&mut self, event: Core) {
        self.now += 100;
        // Run 12 is the guest, whose bill nobody here sees.
        let price = |run, u: &Usage| (run != 12 && run != 20).then_some(u.output as f64 / 1000.0);
        self.crew.hear(self.now, &event, &price);
        self.file += &self.crew.unsaved();
    }
    fn all(&mut self, events: impl IntoIterator<Item = Core>) {
        events.into_iter().for_each(|e| self.hear(e));
    }
    fn step(&mut self, parent: u32, run: u32, messages: Vec<Message>, changes: Vec<Change>) -> u32 {
        let id = self.tree.steps.len() as u32;
        let user = messages.iter().find_map(|m| match m {
            Message::User { text } => Some(text.clone()),
            _ => None,
        });
        let output = if user.is_some() { 0 } else { 20 };
        let step = Step {
            id,
            parent: Some(parent),
            run,
            kind: if user.is_some() {
                StepKind::User
            } else {
                StepKind::Model
            },
            title: user.unwrap_or_default(),
            messages,
            layer: None,
            changes,
            usage: Usage {
                input: output * 5,
                output,
                cached: 0,
            },
            at: self.now,
            took_ms: 50,
            typed: None,
        };
        self.tree.steps.push(step.clone());
        self.hear(Core::StepAdded { step });
        id
    }
    fn says(&mut self, parent: u32, run: u32, text: &str, file: Option<&str>) -> u32 {
        let calls = file.map(|f| ToolCall {
            id: format!("{run}-{parent}"),
            name: "edit".into(),
            args: serde_json::json!({ "path": f }),
        });
        let mut messages = vec![Message::Assistant {
            text: text.into(),
            calls: calls.clone().into_iter().collect(),
            opaque: None,
        }];
        messages.extend(calls.map(|c| Message::Tool {
            call_id: c.id,
            output: "ok".into(),
            ok: true,
        }));
        let changes = file.into_iter().map(|f| Change {
            path: f.into(),
            kind: ChangeKind::Modified,
            added: 3,
            removed: 1,
            by_shell: false,
        });
        self.step(parent, run, messages, changes.collect())
    }
    fn screen(&mut self) -> String {
        self.now += 1000;
        let area = Rect::new(0, 0, 160, 45);
        let mut buf = Buffer::empty(area);
        self.view.draw(&self.crew, area, &mut buf, self.now);
        let rows = buf.content.chunks(160);
        let line = |r: &[ratatui::buffer::Cell]| r.iter().map(|c| c.symbol()).collect::<String>();
        rows.map(|r| line(r).trim_end().to_string() + "\n")
            .collect()
    }
    fn key(&mut self, code: KeyCode) -> Vec<Request> {
        self.screen();
        // Past the moment in which a new question takes no answer.
        self.screen();
        let out = self.view.key(
            &self.crew,
            KeyEvent::new(code, KeyModifiers::NONE),
            self.now,
        );
        self.screen();
        out
    }
    fn press(&mut self, keys: &str) -> Vec<Request> {
        keys.chars()
            .flat_map(|c| self.key(KeyCode::Char(c)))
            .collect()
    }
    /// Sends it on, as the program around does.
    fn does(&mut self, r: &Request) -> Vec<Command> {
        let commands = r.commands(&self.crew).unwrap_or_default();
        self.crew.sent(self.now, r);
        self.file += &self.crew.unsaved();
        commands
    }
    fn agent(&self, title: &str) -> &Agent {
        let mut all = self.crew.agents.iter();
        all.find(|a| a.title == title)
            .unwrap_or_else(|| panic!("no {title}"))
    }
    fn has(&mut self, all: &[&str]) {
        let screen = self.screen();
        for s in all {
            assert!(screen.contains(s), "no {s:?} in\n{screen}");
        }
    }

    // ---------------------------------------------------- a workflow of three

    /// Announces it and its agents. `numbers` are theirs in this round.
    fn flow(&mut self, flow: u32, run: u32, again: bool, numbers: [u32; 3]) {
        self.all([
            Core::RunStarted {
                run,
                from: 1,
                race: None,
                lane: 0,
            },
            Core::WorkflowStarted {
                flow,
                id: "audit-7f".into(),
                run,
                name: "audit".into(),
                about: "Look at the routes".into(),
                phases: vec![WorkflowPhase {
                    title: "Look".into(),
                    detail: String::new(),
                }],
                again,
            },
        ]);
        for (n, (label, who)) in
            numbers
                .into_iter()
                .zip([("users", ""), ("orders", "Claude Code"), ("carts", "")])
        {
            self.hear(Core::WorkflowAgent {
                flow,
                agent: n,
                label: label.into(),
                phase: Some("Look".into()),
                who: who.into(),
                prompt: "look".into(),
            });
        }
    }
    fn begin(&mut self, flow: u32, agent: u32, run: u32, who: Option<&str>) -> u32 {
        let ask = Message::User {
            text: "look".into(),
        };
        let from = self.step(1, run, vec![ask], vec![]);
        self.all([
            Core::WorkflowAgentRun { flow, agent, run },
            Core::Delegated {
                parent: 10,
                child: run,
                title: "x".into(),
            },
            Core::RunStarted {
                run,
                from,
                race: None,
                lane: 0,
            },
        ]);
        if let Some(who) = who {
            self.hear(by(run, who));
        }
        self.hear(Core::RunChanged {
            run,
            state: RunState::Thinking,
            note: String::new(),
        });
        from
    }
    fn end(&mut self, flow: u32, agent: u32, run: u32, text: &str) {
        self.all([
            Core::RunChanged {
                run,
                state: DONE,
                note: String::new(),
            },
            Core::WorkflowAgentEnded {
                flow,
                agent,
                state: DONE,
                reused: false,
                usage: Usage::default(),
                files: 1,
                text: text.into(),
            },
        ]);
    }
    /// One agent is done, one at work, one to come.
    fn half(&mut self) {
        let ask = Message::User {
            text: "Audit it".into(),
        };
        self.step(0, 9, vec![ask], vec![]);
        self.flow(1, 10, false, [1, 2, 3]);
        let at = self.begin(1, 2, 12, Some("Claude Code"));
        let at = self.says(at, 12, "Two holes in orders.", Some("orders.ts"));
        self.says(at, 12, "Both are closed.", None);
        self.end(1, 2, 12, "Both are closed.");
        let at = self.begin(1, 1, 13, None);
        self.says(at, 13, "Reading the users.", Some("users.ts"));
    }
}

/// Written so that the event may get more fields.
fn by(run: u32, who: &str) -> Core {
    let event = serde_json::json!({ "event": "run_by", "run": run, "who": who });
    serde_json::from_value(event).unwrap()
}

fn said(r: &[Command]) -> Vec<String> {
    match r {
        [Command::Reply { said, .. }] => said.clone(),
        r => panic!("{r:?}"),
    }
}

// ---------------------------------------------------------------- workflows

#[test]
fn a_workflow_needs_only_the_events_of_the_engine() {
    let mut r = Rig::new();
    r.half();
    r.has(&[
        "audit: Look at the routes",
        "orders",
        "Both are closed.",
        "1 at work, 1 done, 1 to come",
    ]);
    let job = Target::Job(r.crew.jobs[0].id);
    let (users, orders) = (r.agent("users").id, r.agent("orders").id);
    let line = |r: &Rig, q: Request| format!("{:?}", q.commands(&r.crew).unwrap());
    assert_eq!(
        line(&r, Request::Pause(job)),
        "[PauseWorkflow { flow: 1, paused: true }]"
    );
    assert_eq!(
        line(&r, Request::Resume(job)),
        "[PauseWorkflow { flow: 1, paused: false }]"
    );
    assert_eq!(line(&r, Request::Stop(job)), "[StopWorkflow { flow: 1 }]");
    assert_eq!(
        line(&r, Request::Stop(Target::Agent(users))),
        "[StopAgent { flow: 1, agent: 1 }]"
    );
    assert_eq!(
        line(&r, Request::Retry(users)),
        "[RetryAgent { flow: 1, agent: 1 }]"
    );
    // A comment is worked on beside the workflow, so stopping that is no matter of the workflow.
    let say = Request::Say {
        agent: orders,
        text: "And the tests?".into(),
    };
    r.does(&say);
    let (end, text) = (
        r.agent("orders").last_step().unwrap(),
        "And the tests?".into(),
    );
    let from = r.step(end, 14, vec![Message::User { text }], vec![]);
    r.hear(Core::RunStarted {
        run: 14,
        from,
        race: None,
        lane: 0,
    });
    assert_eq!(
        line(&r, Request::Stop(Target::Agent(orders))),
        "[Cancel { run: 14 }]"
    );
    r.view.choose(orders);
    assert_eq!(r.press("r"), []);

    let c = FileConflict {
        path: "a.ts".into(),
        kept: "users".into(),
        other: "orders".into(),
        step: None,
    };
    r.all([
        Core::WorkflowConflict {
            flow: 1,
            conflict: c.clone(),
        },
        Core::WorkflowEnded {
            flow: 1,
            state: DONE,
            note: "3 agents".into(),
            step: None,
            changes: vec![],
            conflicts: vec![c],
        },
    ]);
    // It goes on, although the workflow is over.
    assert!(r.agent("orders").state.active());
    r.has(&[
        "The workflow is done  1 file changed by several to look at. 3 agents",
        "y look at it",
    ]);
}

// ---------------------------------------------------------------- comments

/// Whoever did the work is asked, and it is said who that is. Somebody else never answers under its name.
#[test]
fn a_comment_says_who_answers_it() {
    for guest in [true, false] {
        let mut r = Rig::new();
        r.half();
        r.view.choose(r.agent("orders").id);
        r.press("s");
        r.has(&[
            "What should orders do better?",
            "Claude Code goes on from where this ended, on a new branch. The workflow does not use it.",
        ]);
        r.press("Test it");
        let say = r.key(KeyCode::Enter).remove(0);
        let to = r.does(&say);
        assert!(
            matches!(&to[..], [Command::Steer { run: 12, text }] if text == "Test it"),
            "{to:?}"
        );

        let end = r.agent("orders").last_step().unwrap();
        let text = "Test it".into();
        let from = r.step(end, 20, vec![Message::User { text }], vec![]);
        r.hear(Core::RunStarted {
            run: 20,
            from,
            race: None,
            lane: 0,
        });
        if guest {
            r.hear(by(20, "Claude Code"));
        }
        r.hear(Core::RunChanged {
            run: 20,
            state: RunState::Thinking,
            note: String::new(),
        });
        r.says(from, 20, "There is a test now.", Some("orders.test.ts"));
        r.hear(Core::RunChanged {
            run: 20,
            state: DONE,
            note: "1 file changed".into(),
        });
        let screen = r.screen();
        assert_eq!(
            screen.contains("From here on session-model"),
            !guest,
            "{screen}"
        );
        assert_eq!(
            r.agent("orders").who,
            if guest {
                "Claude Code"
            } else {
                "session-model"
            }
        );
        assert!(!screen.contains("passed"), "{screen}");
        // The answer is news, until it was looked at.
        r.has(&[
            "One thing needs you",
            "orders  answers you: There is a test now.",
            "y look at it",
            "over $0",
        ]);
        let id = r.agent("orders").id;
        let seen = r.press("y");
        assert_eq!(seen, [Request::Seen(Target::Agent(id))]);
        r.does(&seen[0]);
        assert!(!r.screen().contains("needs you"));
        assert_eq!(r.view.agent(), Some(id));
    }
}

/// When the one who did the work is gone, the engine asks before another gets it.
#[test]
fn a_question_about_finished_work_leaves_it_finished() {
    let mut r = Rig::new();
    r.half();
    let took = r.agent("orders").took(r.now);
    r.hear(Core::Ask {
        id: 5,
        run: 12,
        question: "Claude Code is gone. Go on with session-model?".into(),
        detail: String::new(),
        more: String::new(),
    });
    r.has(&["orders  Claude Code is gone. Go on with session-model?"]);
    assert_eq!(r.agent("orders").state, State::Asking);
    let no = r.press("n").remove(0);
    assert!(matches!(
        r.does(&no)[..],
        [Command::Answer { id: 5, yes: false }]
    ));
    let a = r.agent("orders");
    assert_eq!((a.state, a.took(r.now)), (State::Done, took));
}

#[test]
fn an_agent_that_never_took_a_step_can_be_told_something_too() {
    let mut r = Rig::new();
    r.half();
    let from = r.begin(1, 3, 15, None);
    r.hear(Core::RunChanged {
        run: 15,
        state: RunState::Failed,
        note: "no such model".into(),
    });
    let agent = r.agent("carts").id;
    r.does(&Request::Say {
        agent,
        text: "Try now".into(),
    });
    let text = "Try now".into();
    r.step(from, 16, vec![Message::User { text }], vec![]);
    assert_eq!(r.agent("carts").run, Some(16));
}

/// What was said to an agent at work does not hide that it broke off later.
#[test]
fn steering_does_not_hide_a_failure() {
    let mut r = Rig::new();
    r.half();
    let agent = r.agent("users").id;
    r.does(&Request::Say {
        agent,
        text: "Keep it small".into(),
    });
    r.hear(Core::Error {
        run: Some(13),
        text: "the server is down, and will be for long".into(),
    });
    r.hear(Core::RunChanged {
        run: 13,
        state: RunState::Failed,
        note: "the server is down, and...".into(),
    });
    r.has(&[
        "users  the server is down, and will be for long",
        "n put it away",
    ]);
    // Its reason stands there once.
    let a = r.agent("users");
    assert!(!a.entries.iter().any(|e| matches!(e.what, What::Note(_))));
    r.does(&Request::Say {
        agent,
        text: "first line\nsecond line".into(),
    });
    r.view.choose(agent);
    let screen = r.screen();
    assert!(!screen.contains("first line second"), "{screen}");
}

// ---------------------------------------------------------------- answers

fn question(id: u32, several: bool, typed: bool, n: usize) -> Core {
    let label = |i| Choice {
        label: format!("suite  {i}"),
        about: format!("takes {i} minutes"),
    };
    Core::Question {
        id,
        run: 13,
        question: "Which tests should I run?".into(),
        detail: String::new(),
        choices: (1..=n).map(label).collect(),
        several,
        typed,
    }
}

#[test]
fn several_answers_can_be_marked_and_sent_together() {
    let mut r = Rig::new();
    r.half();
    r.hear(question(7, true, true, 3));
    r.has(&[
        "1  ○ suite 1  takes 1 minutes",
        "mark, more than one if you like",
        "i something else",
        "n no answer",
    ]);
    assert_eq!(r.press("321"), []);
    assert_eq!(r.press("2"), []);
    r.has(&["1  ● suite 1", "2  ○ suite 2", "enter send 2 answers"]);
    assert!(!r.screen().contains("enter open"));
    let send = r.key(KeyCode::Enter);
    let id = r.crew.questions[0].id;
    assert_eq!(
        send,
        [Request::Answer {
            question: id,
            reply: Reply::Several(vec![0, 2])
        }]
    );
    // As the engine wrote them, not as they are shown.
    assert_eq!(said(&r.does(&send[0])), ["suite  1", "suite  3"]);
    assert!(r.crew.questions.is_empty());

    // Marks are taken back one thing at a time, and never carried over to another question.
    r.hear(question(8, true, true, 3));
    r.press("1");
    assert_eq!(r.key(KeyCode::Esc), []);
    assert!(!r.screen().contains("●  suite") && r.screen().contains("1-9 mark"));
    r.press("2");
    r.hear(Core::Answered { id: 8 });
    r.hear(question(9, true, true, 3));
    assert!(r.screen().contains("1-9 mark"));

    // Words instead.
    r.press("1i");
    r.has(&["in your words, instead of those you marked"]);
    r.press("none");
    let send = r.key(KeyCode::Enter).remove(0);
    assert_eq!(said(&r.does(&send)), ["none"]);
}

#[test]
fn only_what_is_allowed_is_offered() {
    let mut r = Rig::new();
    r.half();
    r.hear(question(7, false, false, 2));
    let screen = r.screen();
    assert!(
        !screen.contains("something else") && !screen.contains("○"),
        "{screen}"
    );
    assert_eq!(r.press("i3"), []);
    assert!(!r.screen().contains("in your words"));
    let no = r.press("n").remove(0);
    assert!(matches!(
        no.commands(&r.crew).unwrap()[..],
        [Command::Answer { id: 7, yes: false }]
    ));
    // The answers are buttons as well.
    let screen = r.screen();
    let row = screen.lines().position(|l| l.contains("suite 2")).unwrap() as u16;
    let click = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 8,
        row,
        modifiers: KeyModifiers::NONE,
    };
    let two = r.view.mouse(&r.crew, click, r.now).remove(0);
    assert_eq!(said(&two.commands(&r.crew).unwrap()), ["suite  2"]);
    // More than there are digits: that is said.
    r.hear(Core::Answered { id: 7 });
    r.hear(question(8, false, true, 12));
    r.has(&["3 more, which only the conversation shows"]);
}

// ---------------------------------------------------------------- going back

/// Only where the engine knows it, and going on afterwards is a new round.
#[test]
fn a_workflow_that_was_put_back_goes_on_from_there() {
    let mut r = Rig::new();
    r.half();
    r.screen();
    r.key(KeyCode::Left);
    r.has(&["enter go on from here with this one"]);
    r.view.rewinds = true;
    r.has(&["enter put the crew back to here"]);
    let job = r.crew.jobs[0].id;
    let done = r.agent("orders").ended.unwrap();
    let back = r.crew.rewind(job, done);
    assert_eq!(back.keep, [r.agent("orders").id]);
    assert_eq!(r.crew.agent_number(back.keep[0]), Some((1, 2)));
    assert!(Request::Rewind(back).commands(&r.crew).is_none());
    r.key(KeyCode::Esc);

    r.crew.apply(r.now, Event::Rewound { job, to: done });
    r.has(&["p go on"]);
    let on = r.press("p").remove(0);
    assert!(matches!(
        &on.commands(&r.crew).unwrap()[..],
        [Command::ResumeWorkflow { .. }]
    ));
    r.flow(1, 30, true, [1, 2, 3]);
    let wait = Request::Pause(Target::Job(job));
    assert!(matches!(
        wait.commands(&r.crew).unwrap()[..],
        [Command::PauseWorkflow { .. }]
    ));

    // From an earlier session it can be looked at, and gone on with.
    r.start();
    r.view.rewinds = true;
    r.key(KeyCode::Left);
    assert!(!r.screen().contains("put the crew back"));
}

// ---------------------------------------------------------------- money

#[test]
fn money_is_shown_where_the_price_is_known() {
    let mut r = Rig::new();
    r.half();
    let users = r.agent("users");
    assert_eq!((users.tokens(), users.dollars), (120, Some(0.02)));
    assert_eq!(r.agent("orders").dollars, None);
    // Somebody whose price nobody knows took part.
    r.has(&["over $0.02"]);
}

// ---------------------------------------------------------------- the next day

const NIGHT: u64 = 12 * 3_600_000;

#[test]
fn everything_is_back_after_a_restart_and_the_workflow_goes_on() {
    let mut r = Rig::new();
    r.half();
    let took = r.agent("orders").took(r.now);
    // The program was killed in the middle of a line.
    r.file += "[17000,{\"event\":\"sta";
    r.now += NIGHT;
    r.start();
    r.has(&[
        "The workflow was cut off  Rewind was closed before it was done",
        "1 agent is done and not asked or paid for again.",
        "y go on with it",
        "One thing needs you. Cut off. 1 stopped, 1 done, 1 to come",
        "Look   •–·",
        "1 of 3",
        "p go on",
    ]);
    let orders = r.agent("orders");
    assert_eq!(
        (orders.state, orders.who.as_str(), orders.took(r.now)),
        (State::Done, "Claude Code", took)
    );
    assert_eq!((orders.files.len(), orders.tokens()), (1, 240));
    let words: Vec<_> = orders
        .entries
        .iter()
        .filter_map(|e| match &e.what {
            What::Said(s) => Some(s.as_str()),
            What::Tool(t) => Some(t.object.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        words,
        ["Two holes in orders.", "orders.ts", "Both are closed."]
    );
    assert_eq!(
        (r.agent("users").state, r.agent("users").dollars),
        (State::Stopped, Some(0.02))
    );
    assert_eq!(r.agent("carts").state, State::Planned);

    let yes = r.press("y").remove(0);
    let to = r.does(&yes);
    assert!(
        matches!(&to[..], [Command::ResumeWorkflow { at: 1, id }] if id == "audit-7f"),
        "{to:?}"
    );
    assert!(!r.screen().contains("needs you"));

    // The engine counts from one again, and the agents come in another order.
    r.flow(1, 30, true, [3, 1, 2]);
    r.hear(Core::WorkflowAgentEnded {
        flow: 1,
        agent: 1,
        state: DONE,
        reused: true,
        usage: Usage::default(),
        files: 1,
        text: "Both are closed.".into(),
    });
    assert_eq!((r.crew.jobs.len(), r.crew.agents.len()), (1, 3));
    r.has(&["1 done, 2 to come"]);
    let at = r.begin(1, 3, 31, None);
    r.says(at, 31, "The users are fine.", None);
    r.end(1, 3, 31, "The users are fine.");
    let users = r.agent("users");
    assert_eq!((users.state, users.run), (State::Done, Some(31)));
    // The night does not count.
    assert!(users.took(r.now).unwrap() < 60_000);
    let job = &r.crew.jobs[0];
    assert!(r.now - job.began < 120_000 && job.state == State::Working);

    // A third time, from the same file.
    r.now += NIGHT;
    r.start();
    assert_eq!(
        (r.agent("users").state, r.agent("orders").state),
        (State::Done, State::Done)
    );
    assert_eq!((r.crew.jobs.len(), r.crew.agents.len()), (1, 3));
    r.has(&["2 agents are done and not asked or paid for again."]);
    // Put away is put away, for good.
    let no = r.press("n").remove(0);
    r.does(&no);
    r.start();
    assert!(!r.screen().contains("needs you"));
}

fn race(r: &mut Rig, race: u32, first: u32) {
    for lane in 0..2 {
        r.hear(Core::RunStarted {
            run: first + lane,
            from: 1,
            race: Some(race),
            lane,
        });
    }
}

#[test]
fn numbers_that_are_given_again_do_not_mix_up_old_and_new() {
    let mut r = Rig::new();
    let text = "Race it".into();
    r.step(0, 9, vec![Message::User { text }], vec![]);
    race(&mut r, 1, 10);
    let end = r.says(1, 10, "Lane one.", Some("a.ts"));
    r.start();
    r.has(&["The race was cut off"]);
    assert_eq!(r.crew.agents.len(), 2);
    // Run 11 left nothing behind, so the engine gives its number and that of the race again.
    race(&mut r, 1, 11);
    assert_eq!((r.crew.jobs.len(), r.crew.agents.len()), (2, 4));
    assert_eq!(r.crew.agents[1].state, State::Stopped);
    assert_eq!(r.crew.agent_of(11).unwrap().id, r.crew.agents[2].id);
    // A comment still finds the old one.
    let agent = r.crew.agents[0].id;
    let to = r.does(&Request::Say {
        agent,
        text: "More".into(),
    });
    assert!(matches!(to[..], [Command::Steer { run: 10, .. }]));
    let text = "More".into();
    r.step(end, 13, vec![Message::User { text }], vec![]);
    assert_eq!(r.crew.agents[0].run, Some(13));
}

#[test]
fn a_new_session_has_nothing_and_writes_nothing_before_something_happens() {
    let r = Rig::new();
    assert!(r.crew.is_empty() && r.file.is_empty());
    // And nothing is kept for a program that never asks for it.
    let mut crew = Crew::default();
    let job = Event::Job {
        job: 1,
        kind: Kind::Race,
        title: "x".into(),
        phases: vec![],
    };
    crew.apply(T0, job);
    assert_eq!(crew.unsaved(), "");
}

/// A long day: 60 agents with 50 steps each. Coming back may not be felt.
#[test]
fn coming_back_is_quick() {
    let mut r = Rig::new();
    let ask = Message::User {
        text: "Audit it".into(),
    };
    r.step(0, 9, vec![ask], vec![]);
    r.flow(1, 10, false, [1, 2, 3]);
    for n in 4..64 {
        r.hear(Core::WorkflowAgent {
            flow: 1,
            agent: n,
            label: format!("agent {n}"),
            phase: None,
            who: String::new(),
            prompt: String::new(),
        });
        let mut at = r.begin(1, n, n + 100, None);
        for s in 0..50 {
            let file = format!("src/{n}/{}.ts", s % 9);
            at = r.says(at, n + 100, &"Some words. ".repeat(20), Some(&file));
        }
        r.end(1, n, n + 100, "Done.");
    }
    let mut crew = Crew::default();
    let begun = Instant::now();
    crew.recall(&r.file, &r.tree);
    let took = begun.elapsed();
    println!(
        "{} steps, {} KB: {took:.2?}",
        r.tree.steps.len(),
        r.file.len() / 1024
    );
    assert_eq!(crew.agents.len(), 63);
    let most = if cfg!(debug_assertions) { 3000 } else { 250 };
    assert!(took < Duration::from_millis(most), "{took:?}");
}
