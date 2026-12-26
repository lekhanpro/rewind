//! `/loop`: the same prompt again and again while the session is open. A round begins at its time or, when something is
//! still going on, once that is over. So rounds never overlap, neither with each other nor with what the user does.

use crate::moments::Typed;
use crate::text::one_line;
use crate::{Engine, Prompt, lock};
use anyhow::ensure;
use rw_core::*;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::task::JoinSet;
use tokio::time::Instant;

const ROUNDS: u32 = 24;
const MOST_ROUNDS: u32 = 1_000;
const LONGEST: Duration = Duration::from_secs(7 * 24 * 3600);
/// It ends when so many rounds in a row broke off.
const FAILED: u32 = 3;
/// What the user has just sent goes first.
const GRACE: Duration = Duration::from_secs(1);
const MAX_TEXT: usize = 20_000;

#[derive(Clone, Debug, PartialEq)]
struct Wish {
    every: Duration,
    rounds: u32,
    text: String,
}

/// The one that is on.
pub struct Loop {
    wish: Wish,
    /// Where the first one begins. The others go on from where the last work ended.
    at: Option<StepId>,
    /// The last one that began, from 1.
    round: u32,
    /// Its run, while that is at work.
    run: Option<RunId>,
    began: Instant,
    /// When the next one begins.
    next: Instant,
    /// Rounds in a row that broke off.
    failed: u32,
}

/// `10m`, `90s`, `1h30m`, `2 hours` without the space.
fn interval(word: &str) -> Option<Duration> {
    let mut rest = word;
    let mut secs: u64 = 0;
    while !rest.is_empty() {
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let n: u64 = rest[..digits].parse().ok()?;
        rest = &rest[digits..];
        let letters = rest
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(rest.len());
        let unit = match &rest[..letters] {
            "s" | "sec" | "secs" | "second" | "seconds" => 1,
            "m" | "min" | "mins" | "minute" | "minutes" => 60,
            "h" | "hour" | "hours" => 3600,
            "d" | "day" | "days" => 86_400,
            _ => return None,
        };
        secs = secs.checked_add(n.checked_mul(unit)?)?;
        rest = &rest[letters..];
    }
    (secs > 0).then(|| Duration::from_secs(secs))
}

/// What comes after `/loop`.
fn read(args: &str) -> anyhow::Result<Wish> {
    let two = |text: &str| -> (String, String) {
        let (first, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        (first.to_string(), rest.trim().to_string())
    };
    let (mut first, mut rest) = two(args.trim());
    let mut rounds = ROUNDS;
    if let Ok(n) = first.parse::<u32>() {
        rounds = n;
        (first, rest) = two(&rest);
    }
    let every = interval(&first.to_lowercase());
    let Some(every) = every.filter(|_| !rest.is_empty()) else {
        anyhow::bail!(
            "Say how often and what, such as: /loop 10m check the build. /loop 50 10m does it 50 times instead of {ROUNDS}."
        )
    };
    ensure!(
        every <= LONGEST,
        "A week is the longest time between two rounds."
    );
    ensure!(
        (1..=MOST_ROUNDS).contains(&rounds),
        "A loop can have 1 to {MOST_ROUNDS} rounds."
    );
    ensure!(rest.len() <= MAX_TEXT, "The prompt is too long for a loop.");
    Ok(Wish {
        every,
        rounds,
        text: rest,
    })
}

/// In the two largest units: "1 h 30 min".
fn long(time: Duration) -> String {
    // Rounded up, as the next round is never sooner.
    let secs = time.as_millis().div_ceil(1000) as u64;
    let parts = [
        (secs / 86_400, "d"),
        (secs % 86_400 / 3600, "h"),
        (secs % 3600 / 60, "min"),
        (secs % 60, "s"),
    ];
    let first = parts.iter().position(|p| p.0 > 0).unwrap_or(3);
    let some = parts[first..].iter().take(2).filter(|p| p.0 > 0);
    let some: Vec<_> = some.map(|(n, unit)| format!("{n} {unit}")).collect();
    match some.is_empty() {
        true => "0 s".into(),
        false => some.join(" "),
    }
}

impl Loop {
    fn info(&self) -> LoopInfo {
        let left = self.next.saturating_duration_since(Instant::now());
        LoopInfo {
            text: self.wish.text.clone(),
            every: self.wish.every.as_secs(),
            round: self.round,
            rounds: self.wish.rounds,
            next: (self.run.is_none()).then(|| now_ms() + left.as_millis() as u64),
        }
    }

    fn when(&self) -> String {
        let left = self.next.saturating_duration_since(Instant::now());
        format!(
            "Round {} of {} is in {}",
            self.round + 1,
            self.wish.rounds,
            long(left)
        )
    }
}

impl Engine {
    /// `/loop` and what comes after it.
    pub fn about_loop(&self, at: StepId, args: &str) {
        let text = match args {
            "" => match &*lock(&self.looping) {
                None => format!(
                    "Nothing is repeated. `/loop 10m check the build` sends that prompt every 10 minutes while this session \
                     is open, {ROUNDS} times at most, and `/loop 50 10m check the build` 50 times."
                ),
                Some(l) => {
                    let now = match l.run {
                        Some(_) => format!("Round {} of {} is at work", l.round, l.wish.rounds),
                        None if !lock(&self.open).is_empty() => format!(
                            "Round {} of {} begins when what is at work now is done",
                            l.round + 1,
                            l.wish.rounds
                        ),
                        None => l.when(),
                    };
                    format!(
                        "{}\nEvery {}. {now}.\n/loop off ends it, and so does esc.",
                        one_line(&l.wish.text, 200),
                        long(l.wish.every)
                    )
                }
            },
            "off" | "stop" => match self.drop_loop() {
                Some(l) if l.run.is_some() => {
                    format!(
                        "It is off. Round {} is still finished; esc stops that, too.",
                        l.round
                    )
                }
                Some(l) if l.round == 1 => "It is off, after 1 round.".into(),
                Some(l) => format!("It is off, after {} rounds.", l.round),
                None => "Nothing is repeated.".into(),
            },
            wish => match self.set_loop(at, wish) {
                Ok(()) => return,
                Err(e) => return self.error(None, format!("{e:#}")),
            },
        };
        self.notice("Loop", text);
    }

    fn set_loop(&self, at: StepId, args: &str) -> anyhow::Result<()> {
        let wish = read(args)?;
        if let Some(rest) = wish.text.strip_prefix('/') {
            let name = rest.split_whitespace().next().unwrap_or("");
            let own = self.own_action(name, "").is_some();
            ensure!(
                own || name == "plan",
                "/{name} cannot be repeated. A prompt, a skill, a command from a file and /plan can."
            );
        }
        let mut now = lock(&self.looping);
        ensure!(
            now.is_none(),
            "Something is repeated already. /loop shows it, and /loop off ends it."
        );
        let l = now.insert(Loop {
            wish,
            // While something is at work, nobody knows yet where that ends.
            at: lock(&self.open).is_empty().then_some(at),
            round: 0,
            run: None,
            began: Instant::now(),
            next: Instant::now(),
            failed: 0,
        });
        let (info, waits) = (l.info(), l.at.is_none());
        drop(now);
        self.emit(Event::Loop { info: Some(info) });
        if waits {
            self.notice(
                "Loop",
                "The first round begins when what is at work now is done.",
            );
        }
        Ok(())
    }

    fn drop_loop(&self) -> Option<Loop> {
        let gone = lock(&self.looping).take()?;
        self.emit(Event::Loop { info: None });
        Some(gone)
    }

    /// When the next round begins. None while anything is at work.
    pub fn next_round_at(&self) -> Option<Instant> {
        let free = lock(&self.open).is_empty();
        let next = lock(&self.looping).as_ref().map(|l| l.next);
        next.filter(|_| free)
    }

    /// A run of the user is over, and maybe more of theirs is on its way.
    pub fn let_user_first(&self) {
        if let Some(l) = &mut *lock(&self.looping) {
            l.next = l.next.max(Instant::now() + GRACE);
        }
    }

    pub async fn begin_round(self: &Arc<Self>, jobs: &mut JoinSet<()>) {
        // Only this task starts runs while none is at work.
        let run = self.next_run.load(Ordering::Relaxed);
        let (text, title, info, at) = {
            let mut now = lock(&self.looping);
            let Some(l) = now.as_mut() else { return };
            l.round += 1;
            (l.run, l.began) = (Some(run), Instant::now());
            let title = format!("Round {}: {}", l.round, l.wish.text);
            (
                l.wish.text.clone(),
                one_line(&title, 60),
                l.info(),
                l.at.take(),
            )
        };
        self.emit(Event::Loop { info: Some(info) });
        let own = text.strip_prefix('/').map(|t| {
            let (name, args) = t.split_once(char::is_whitespace).unwrap_or((t, ""));
            (name.to_string(), args.trim().to_string())
        });
        let own = own.filter(|(name, _)| self.own_action(name, "").is_some());
        let prompt = Prompt {
            typed: own.map(|(name, args)| Typed { name, args }),
            made_from: Some((title, text.clone())),
            text,
        };
        let at = at.unwrap_or(*lock(&self.last));
        if !self.begin(jobs, at, prompt, None, VecDeque::new()).await {
            // Why has been said.
            self.drop_loop();
        }
    }

    /// The round that was `run` has ended. Gives the note for its end, with when the next one is.
    pub fn round_over(&self, run: RunId, state: RunState, note: String) -> String {
        let said = {
            let mut now = lock(&self.looping);
            let Some(l) = now.as_mut().filter(|l| l.run == Some(run)) else {
                return note;
            };
            l.run = None;
            l.failed = if state == RunState::Failed {
                l.failed + 1
            } else {
                0
            };
            let (round, rounds) = (l.round, l.wish.rounds);
            let why = match state {
                RunState::Cancelled => Some("because you stopped the agent".to_string()),
                _ if l.failed >= FAILED => {
                    Some(format!("because {FAILED} rounds in a row broke off"))
                }
                _ if round >= rounds => Some(String::new()),
                _ => None,
            };
            match why {
                None => {
                    // One that took longer than the time between two leaves a whole one before the next.
                    let now = Instant::now();
                    l.next = match l.began + l.wish.every {
                        next if next > now => next,
                        _ => now + l.wish.every,
                    };
                    Ok((format!("{}.", l.when()), l.info()))
                }
                Some(why) => Err((why, round, rounds)),
            }
        };
        match said {
            Ok((when, info)) => {
                self.emit(Event::Loop { info: Some(info) });
                if state == RunState::Failed {
                    // The reason stands alone there.
                    self.notice("Loop", format!("It goes on. {when} /loop off ends it."));
                    return note;
                }
                format!("{note} {when}").trim_start().into()
            }
            Err((why, round, rounds)) => {
                let gone = self.drop_loop();
                if self.stop.is_cancelled() {
                    return note;
                }
                if why.is_empty() && state != RunState::Failed {
                    return format!("{note} Round {round} of {rounds} was the last.")
                        .trim_start()
                        .into();
                }
                let what = gone.map_or(String::new(), |l| one_line(&l.wish.text, 200));
                let why = if why.is_empty() {
                    "which was the last".into()
                } else {
                    why
                };
                let text = format!("It ended in round {round} of {rounds}, {why}: {what}");
                self.notice("The loop is off", text);
                note
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wishes_are_read() {
        let wish = |secs, rounds, text: &str| Wish {
            every: Duration::from_secs(secs),
            rounds,
            text: text.into(),
        };
        for (args, want) in [
            ("10m check the build", wish(600, 24, "check the build")),
            (" 50  90S  go\non ", wish(90, 50, "go\non")),
            ("1h30m /ship it", wish(5400, 24, "/ship it")),
            ("2hours x", wish(7200, 24, "x")),
        ] {
            assert_eq!(read(args).unwrap(), want, "{args}");
        }
        for bad in [
            "10m",
            "check the build",
            "10 minutes x",
            "0m x",
            "m x",
            "10x x",
            "0 10m x",
            "8d x",
            "50",
            "99999999999999999999h x",
        ] {
            assert!(read(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn times_are_short() {
        for (secs, want) in [
            (0, "0 s"),
            (59, "59 s"),
            (600, "10 min"),
            (5400, "1 h 30 min"),
            (90_061, "1 d 1 h"),
            (3601, "1 h"),
        ] {
            assert_eq!(long(Duration::from_secs(secs)), want);
        }
        assert_eq!(long(Duration::from_millis(9_001)), "10 s");
    }
}
