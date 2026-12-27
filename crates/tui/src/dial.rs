//! The choice behind the sliding bar: what there is, what is marked, and what happens when it is taken.

use crate::{
    anim::Ease,
    app::{App, Tone, ms},
};
use crossterm::event::KeyCode;
use rw_buddy::Act;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum What {
    Effort,
    Mode,
    /// How a plan is carried out.
    Build,
    Team,
}

#[derive(Clone, Debug)]
pub(crate) struct Stop {
    /// What is taken.
    pub id: String,
    pub name: String,
    pub about: String,
}

#[derive(Debug)]
pub(crate) struct Dial {
    pub what: What,
    pub stops: Vec<Stop>,
    pub at: usize,
    pub x: Ease,
    since: Duration,
    /// When the mark went elsewhere, if it ever did.
    pub turned: Duration,
    pub moved: bool,
}

const SLIDE: Duration = ms(340);

impl Dial {
    pub fn title(&self) -> &'static str {
        match self.what {
            What::Effort => "How hard should it think?",
            What::Mode => "How much may it do by itself?",
            What::Build => "The plan is there. How should it be built?",
            What::Team => "How many shall lead?",
        }
    }

    /// 0 to 1, how far it has unrolled.
    pub fn opened(&self, now: Duration) -> f32 {
        crate::anim::out_cubic(crate::anim::progress(now, self.since, ms(260)))
    }

    /// What the companion does on the bar: it walks there, and then it shows what the place means.
    pub fn act(&self, now: Duration) -> Act {
        if self.what == What::Effort {
            return Act::Idle;
        }
        let left = self.at as f32 - self.x.get(now);
        if left > 0.06 {
            return Act::Walk;
        }
        if left < -0.06 {
            return Act::Rewind;
        }
        match self.what {
            What::Mode | What::Build => match self.stops[self.at].id.as_str() {
                "plan" => Act::Think,
                "ask" => Act::Ask,
                "edits" => Act::Type,
                _ => Act::Run,
            },
            What::Team => Act::Run,
            // It is not on this bar.
            What::Effort => Act::Idle,
        }
    }
}

/// What a level means, for somebody who has not read the pages of the provider.
fn effort_means(level: &str) -> &'static str {
    match level {
        "none" => "Answers at once, without thinking first",
        "minimal" => "Hardly thinks, for the smallest things",
        "low" => "Quick and cheap, for small changes",
        "medium" => "A good balance for most work",
        "high" => "Takes its time. For work with more than one step",
        "xhigh" => "Thinks long. For what high did not solve",
        "max" => "Everything it has. Slow, and it costs the most",
        _ => "",
    }
}

impl App {
    pub(crate) fn open_dial(&mut self, what: What, stops: Vec<Stop>, at: usize) {
        self.popup = None;
        self.notice = None;
        self.dial = Some(Dial {
            what,
            at: at.min(stops.len().saturating_sub(1)),
            x: Ease::at(at as f32),
            stops,
            since: self.now,
            turned: self.now,
            moved: false,
        });
        self.moving(ms(300));
        self.changed();
        self.light_up();
    }

    /// The pixels are there for as long as the highest effort is marked.
    fn light_up(&mut self) {
        let top = |d: &Dial| d.what == What::Effort && d.at > 0 && d.at + 1 == d.stops.len();
        let on = self.dial.as_ref().is_some_and(top);
        if on && self.burst.is_none() && !self.theme.flat() {
            self.burst = Some(rw_buddy::Burst::new(self.reduced));
        }
        if let Some(b) = &mut self.burst {
            b.turn(on);
        }
        self.burst_until = None;
    }

    /// `/effort` without a word. False when the model has no levels.
    pub(crate) fn dial_effort(&mut self) -> bool {
        let model = self.asked_model.clone();
        let levels = match &self.host {
            Some(h) => h.efforts(model.as_deref()),
            None => vec![],
        };
        if levels.is_empty() {
            return false;
        }
        let first = Stop {
            id: "default".into(),
            name: "auto".into(),
            about: "What the model does by itself".into(),
        };
        let stops: Vec<Stop> = std::iter::once(first)
            .chain(levels.into_iter().map(|l| Stop {
                about: effort_means(&l).into(),
                name: l.clone(),
                id: l,
            }))
            .collect();
        let now = self.effort.as_deref().unwrap_or("default");
        let at = stops.iter().position(|s| s.id == now).unwrap_or(0);
        self.open_dial(What::Effort, stops, at);
        true
    }

    /// `/team` without a word: how many of the companions lead.
    pub(crate) fn dial_team(&mut self) {
        let others: Vec<&str> = rw_buddy::Pet::ALL
            .into_iter()
            .filter(|p| *p != self.pet)
            .map(|p| p.name())
            .collect();
        let first = Stop {
            id: "auto".into(),
            name: "auto".into(),
            about: "As many as the work has parts. Each lead has helpers of its own".into(),
        };
        let some = (2..=5).map(|n| Stop {
            id: n.to_string(),
            name: n.to_string(),
            about: format!(
                "{} and {} lead. More leads cost more tokens",
                others[..n - 1].join(", "),
                others[n - 1]
            ),
        });
        let stops = std::iter::once(first).chain(some).collect();
        self.open_dial(What::Team, stops, 0);
    }

    /// The marks move, the companion follows.
    pub(crate) fn dial_to(&mut self, at: usize) {
        let now = self.now;
        let Some(d) = &mut self.dial else { return };
        let at = at.min(d.stops.len() - 1);
        if at != d.at {
            (d.turned, d.moved) = (now, true);
        }
        d.at = at;
        d.x.go(d.at as f32, now, SLIDE);
        self.moving(SLIDE);
        self.changed();
        self.light_up();
    }

    /// True when the key was for the bar.
    pub(crate) fn dial_key(&mut self, code: KeyCode, ctrl: bool) -> bool {
        let Some(d) = &self.dial else { return false };
        let (at, last) = (d.at, d.stops.len() - 1);
        match code {
            KeyCode::Left | KeyCode::Up | KeyCode::Char('h') if !ctrl => {
                self.dial_to(at.saturating_sub(1))
            }
            KeyCode::Right | KeyCode::Down | KeyCode::Char('l') if !ctrl => self.dial_to(at + 1),
            KeyCode::Tab => self.dial_to(if at == last { 0 } else { at + 1 }),
            KeyCode::BackTab => self.dial_to(if at == 0 { last } else { at - 1 }),
            KeyCode::Home => self.dial_to(0),
            KeyCode::End => self.dial_to(last),
            KeyCode::Char(c @ '1'..='9') if !ctrl => self.dial_to(c as usize - '1' as usize),
            KeyCode::Enter => self.dial_take(),
            KeyCode::Esc => self.dial_close(),
            _ => return !ctrl && matches!(code, KeyCode::Char(_)),
        }
        true
    }

    pub(crate) fn dial_close(&mut self) {
        self.dial = None;
        self.light_up();
        self.moving(ms(120));
        self.changed();
    }

    pub(crate) fn dial_take(&mut self) {
        let Some(d) = self.dial.take() else { return };
        let stop = d.stops[d.at].clone();
        self.changed();
        if d.what == What::Effort && self.burst.as_ref().is_some_and(|b| b.there() > 0.0) {
            // It was switched on, so the composer lights up for a moment.
            self.burst_until = Some(self.now + ms(2300));
        } else {
            self.light_up();
        }
        self.acts(Act::Wave, ms(1600));
        match d.what {
            What::Effort => {
                self.chosen(crate::popup::Kind::Effort, &stop.id);
                let text = match stop.id.as_str() {
                    "default" => "It thinks as much as it likes".to_string(),
                    level => format!("It thinks with {level} effort now"),
                };
                self.say(text, Tone::Good);
            }
            What::Mode => self.take_mode(&stop.id),
            What::Build => self.build_plan(&stop.id),
            What::Team => {
                let n = match stop.id.as_str() {
                    "auto" => String::new(),
                    n => format!("{n} "),
                };
                self.editor.set(&format!("/team {n}"));
                self.say("Now say what the team should do", Tone::Plain);
            }
        }
    }
}
