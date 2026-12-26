//! Plays a made-up crew in the terminal, to look at and to try out:
//!
//!     cargo run -p rw-crew --example crew -- [one|crew|race|sixty|hundred|several|comment|cut] [--at SECONDS]
//!         [--speed N] [--light] [--strip] [--still] [--ground '#101010'] [--rewinds]
//!
//! `--rewinds` shows going back with a whole workflow, which the engine cannot do yet.
//!
//! Answers, comments, stops and going back work as far as a story without an engine can: q leaves.

mod story;

use crossterm::event::{self as term, Event as Input};
use rw_crew::{
    Crew, Event, Reply, Request, State, Target, Theme, View, strip, strip_height, strip_key,
};
use std::{
    io,
    time::{Duration, Instant},
};
use story::{Story, Timed};

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

struct Show {
    crew: Crew,
    story: Story,
    /// What is still to happen, in real time.
    next: std::collections::VecDeque<(u64, Event)>,
    in_view: bool,
}

impl Show {
    fn later(&mut self, now: u64, list: Timed) {
        let mut all: Vec<_> = self
            .next
            .drain(..)
            .chain(list.into_iter().map(|(t, e)| (now + t, e)))
            .collect();
        all.sort_by_key(|e| e.0);
        self.next = all.into();
    }

    fn job(&mut self, at: u64, job: u64, state: State) {
        self.crew.apply(
            at,
            Event::JobState {
                job,
                state,
                note: String::new(),
            },
        );
    }

    /// Plays the engine. Returns whether to leave.
    fn does(&mut self, now: u64, r: Request) -> bool {
        self.crew.sent(now, &r);
        match r {
            Request::Close => return true,
            Request::Answer { question, reply } => {
                let after = self
                    .story
                    .after
                    .remove(&question)
                    .filter(|_| reply != Reply::No);
                self.later(now, after.unwrap_or_default());
            }
            Request::Diff(agent) => {
                let files = self
                    .crew
                    .agent(agent)
                    .map(|a| a.files.clone())
                    .unwrap_or_default();
                let made_up = || {
                    files.iter().map(|f| format!("diff --git a/{0} b/{0}\n@@ -1 +1 @@\n (this story has no text for it)\n", f.path.display())).collect()
                };
                let text = self
                    .story
                    .diffs
                    .get(&agent)
                    .cloned()
                    .unwrap_or_else(made_up);
                self.later(now, vec![(120, Event::Diff { agent, text })]);
            }
            Request::Stop(Target::Job(job)) => {
                self.next.clear();
                self.crew.apply(
                    now,
                    Event::JobState {
                        job,
                        state: State::Stopped,
                        note: "You stopped it.".into(),
                    },
                );
            }
            Request::Stop(Target::Agent(agent)) => {
                self.next.retain(|e| !about(&e.1, agent));
                self.crew.apply(
                    now,
                    Event::State {
                        agent,
                        state: State::Stopped,
                        note: "you stopped it".into(),
                    },
                );
            }
            Request::Pause(Target::Job(job)) => self.job(now, job, State::Paused),
            Request::Resume(Target::Job(job)) => {
                let known = self.crew.job(job).filter(|j| j.state.over());
                if let Some((kind, title)) = known.map(|j| (j.kind, j.title.clone())) {
                    let phases = vec![];
                    self.crew.apply(
                        now,
                        Event::Job {
                            job,
                            kind,
                            title,
                            phases,
                        },
                    );
                }
                self.job(now, job, State::Working);
            }
            Request::Say { agent, .. } => {
                let say = Event::Said {
                    agent,
                    text: "Understood, I'll take that into account.".into(),
                };
                self.later(now, vec![(1500, say)]);
            }
            Request::Rewind(r) => {
                self.next.clear();
                self.crew.apply(
                    now,
                    Event::Rewound {
                        job: r.job,
                        to: r.to,
                    },
                );
            }
            _ => {}
        }
        false
    }
}

fn about(e: &Event, id: u64) -> bool {
    serde_json::to_value(e).is_ok_and(|v| v["agent"] == id)
}

fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |f: &str| args.iter().any(|a| a == f);
    let number = |f: &str| {
        args.iter()
            .position(|a| a == f)
            .and_then(|i| args.get(i + 1)?.parse::<f64>().ok())
    };
    let story = args
        .iter()
        .find_map(|a| Story::named(a))
        .unwrap_or_else(story::crew);
    let speed = number("--speed").unwrap_or(1.0).max(0.01);
    let at = number("--at").map_or(0, |s| (s * 1000.0) as u64);
    let at = if has("--look") { story.look } else { at };

    let start = now_ms();
    let mut show = Show {
        crew: Crew::default(),
        next: Default::default(),
        in_view: !has("--strip"),
        story,
    };
    // What lies before `at` has already happened.
    for (t, e) in std::mem::take(&mut show.story.events) {
        if t <= at {
            show.crew.apply(start - at + t, e);
        } else {
            show.next
                .push_back((start + ((t - at) as f64 / speed) as u64, e));
        }
    }
    let theme = if has("--light") {
        Theme::light()
    } else {
        Theme::dark()
    };
    // The real program asks the terminal.
    let ground = args
        .iter()
        .position(|a| a == "--ground")
        .and_then(|i| args.get(i + 1)?.parse().ok());
    let mut view = View::new(ground.map_or(theme, |g| {
        Theme::on(g, theme.ink, theme.hot, has("--light"))
    }));
    view.still = has("--still");
    view.rewinds = has("--rewinds");

    let mut terminal = ratatui::init();
    crossterm::execute!(
        io::stdout(),
        term::EnableMouseCapture,
        term::EnableBracketedPaste
    )?;
    let mut slowest = Duration::ZERO;
    let result = loop {
        let now = now_ms();
        while show.next.front().is_some_and(|e| e.0 <= now) {
            let (t, e) = show.next.pop_front().expect("there is one");
            show.crew.apply(t, e);
        }
        let drawn = terminal.draw(|f| {
            let area = f.area();
            let begun = Instant::now();
            if show.in_view {
                if let Some(c) = view.draw(&show.crew, area, f.buffer_mut(), now) {
                    f.set_cursor_position(c);
                }
            } else {
                let h = strip_height(&show.crew, area.width).min(area.height);
                let line = ratatui::layout::Rect {
                    y: area.height.saturating_sub(h + 1),
                    height: h,
                    ..area
                };
                strip(&show.crew, &view, line, f.buffer_mut(), now);
            }
            slowest = slowest.max(begun.elapsed());
        });
        if let Err(e) = drawn {
            break Err(e);
        }
        let due = show.next.front().map(|e| e.0.saturating_sub(now));
        let wait = view
            .next_frame(&show.crew, now)
            .into_iter()
            .chain(due)
            .min()
            .unwrap_or(1000);
        if !term::poll(Duration::from_millis(wait))? {
            continue;
        }
        let now = now_ms();
        let requests = match term::read()? {
            Input::Key(k) if !show.in_view => {
                let w = terminal.size()?.width;
                match strip_key(&show.crew, &mut view, k, now, w) {
                    Some(r) => {
                        show.in_view = r.open;
                        r.requests
                    }
                    None if k.code == term::KeyCode::Char('q') => break Ok(()),
                    None => vec![],
                }
            }
            Input::Key(k)
                if k.modifiers.contains(term::KeyModifiers::CONTROL)
                    && k.code == term::KeyCode::Char('c') =>
            {
                break Ok(());
            }
            Input::Key(k) => view.key(&show.crew, k, now),
            Input::Mouse(m) if show.in_view => view.mouse(&show.crew, m, now),
            Input::Paste(t) => {
                view.paste(&t);
                vec![]
            }
            _ => vec![],
        };
        let mut leave = false;
        for r in requests {
            leave |= show.does(now, r);
        }
        if leave {
            break Ok(());
        }
    };
    let _ = crossterm::execute!(
        io::stdout(),
        term::DisableMouseCapture,
        term::DisableBracketedPaste
    );
    ratatui::restore();
    eprintln!("slowest frame {:.2} ms", slowest.as_secs_f64() * 1000.0);
    result
}
