//! What a workflow would do, before it does it: the script is run with made-up answers and asks nobody.

use crate::js::{Call, Limits};
use crate::player::{Play, Player};
use crate::run::{Flow, typical};
use crate::schema::Sample;
use crate::script::{Script, ScriptError};
use anyhow::Result;
use rw_core::Usage;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeSet, VecDeque};
use std::fmt;
use std::time::Duration;
use tokio::time::Instant;

/// From this many on the user is asked again, when nobody can say how many there will be.
const OPEN_ENDED: u32 = 50;
/// Output tokens an agent is taken to use, for scripts that go by their budget.
const TOKENS: u64 = 5_000;
/// Time for one guess. A script that takes longer is taken to go on for ever.
const PATIENCE: Duration = Duration::from_secs(2);
/// How long lists are taken to be, and what questions with yes or no are answered.
const GUESSES: [(usize, bool); 3] = [(1, false), (5, false), (5, true)];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Range {
    pub least: u32,
    pub most: u32,
}

impl fmt::Display for Range {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self.least == self.most {
            true => write!(f, "{}", self.most),
            false => write!(f, "{} to {}", self.least, self.most),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Stage {
    /// Empty for agents outside of any phase.
    pub title: String,
    pub detail: String,
    pub agents: Range,
    /// Models the script names. Other agents have the one of the session.
    pub models: BTreeSet<String>,
    pub kinds: BTreeSet<String>,
    /// Of the first agent.
    pub prompt: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Preview {
    pub name: String,
    pub about: String,
    pub stages: Vec<Stage>,
    /// An estimate, since the real answers decide.
    pub agents: Range,
    /// Nothing in the script itself ends it before the limit.
    pub open_ended: bool,
    /// More agents than that are never possible.
    pub limit: u32,
    /// The script did not get to its end with the made-up answers, so there may be more to come. This does not mean that
    /// it is wrong.
    pub unsure: Option<ScriptError>,
    /// Why some of its agents could not work, see `Agents::check`. It should not be started then.
    pub problems: Vec<String>,
    /// What agents took on average before. None when there is nothing to go by.
    pub typical: Option<Usage>,
    /// Kinds and models in it that never said what they used, so nothing is known about their cost.
    pub silent: BTreeSet<String>,
    /// All its agents are among those.
    pub all_silent: bool,
    pub budget: Option<u64>,
}

/// How far a workflow may go without asking again: what the user saw when they said yes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Agreed {
    /// Agents that are really asked, so those of earlier rounds do not count.
    pub agents: u32,
    pub models: BTreeSet<String>,
    pub kinds: BTreeSet<String>,
}

/// What a workflow wants beyond that.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Beyond {
    /// All that it has asked for by now, and up to how many it may.
    pub agents: u32,
    pub agreed: u32,
    /// Those that were not in the plan, as the script says them.
    pub models: BTreeSet<String>,
    pub kinds: BTreeSet<String>,
}

/// One line for a question to the user.
impl fmt::Display for Beyond {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let mut what = vec![];
        if self.agents > self.agreed {
            what.push(format!(
                "{} so far, where you agreed to {} at most",
                agents(self.agents),
                self.agreed
            ));
        }
        let names = |names: &BTreeSet<String>| {
            let names: Vec<_> = names.iter().map(|n| short(n, 60)).collect();
            names.join(", ")
        };
        if !self.models.is_empty() {
            what.push(format!("the model {}", names(&self.models)));
        }
        if !self.kinds.is_empty() {
            what.push(format!("the agent {}", names(&self.kinds)));
        }
        write!(
            f,
            "The workflow wants more than its plan said: {}.",
            what.join(", and ")
        )
    }
}

impl Preview {
    /// Input and output tokens for the whole workflow, from the least to the most.
    pub fn tokens(&self) -> Option<(Usage, Usage)> {
        let times = |u: Usage, n: u32| Usage {
            input: u.input * n as u64,
            output: u.output * n as u64,
            cached: u.cached * n as u64,
        };
        let typical = self.typical?;
        Some((
            times(typical, self.agents.least),
            times(typical, self.agents.most),
        ))
    }

    /// The agents in a few words.
    pub fn agents_text(&self) -> String {
        match (self.open_ended, &self.unsure) {
            (true, _) => format!(
                "an unknown number of agents, up to the limit of {}",
                self.agents.most
            ),
            (_, Some(_)) => format!("at least {}", agents(self.agents.most)),
            _ if self.agents.least == self.agents.most => agents(self.agents.most),
            _ => format!("about {} agents", self.agents),
        }
    }

    /// For `Flow::start_agreed`, once the user has seen this and said yes. Real lists are often longer than made-up ones,
    /// so there is some room.
    pub fn agreed(&self) -> Agreed {
        let most = self.agents.most;
        let agents = match self.open_ended {
            true => OPEN_ENDED,
            false => most.saturating_mul(2).max(most + 10),
        };
        let all = |names: fn(&Stage) -> &BTreeSet<String>| {
            let names = self.stages.iter().flat_map(names);
            names.cloned().collect()
        };
        Agreed {
            agents: agents.min(self.limit),
            models: all(|s| &s.models),
            kinds: all(|s| &s.kinds),
        }
    }

    /// What the plan is worth, for the page the user agrees to.
    pub fn promise(&self) -> String {
        let agreed = self.agreed().agents;
        let mut out = String::from(
            "This is an estimate: the script decides as it goes, and it can do other things than are shown here.",
        );
        out += &match agreed < self.limit {
            true => format!(
                " You are asked again before it starts more than {}, or uses a model or agent that is not named here. More \
                 than {} are never possible.",
                agents(agreed),
                self.limit
            ),
            false => format!(
                " You are asked again before it uses a model or agent that is not named here. More than {} are never \
                 possible.",
                agents(self.limit)
            ),
        };
        out
    }

    /// What it may cost, for the same page. When `typical` is None, the program may put in what it knows itself.
    pub fn cost(&self) -> String {
        if self.agents.most == 0 {
            return "It asks no agent, so it costs nothing.".into();
        }
        let names = |plain: &str| {
            let name = |n: &String| match n.is_empty() {
                true => "the model of the session".to_string(),
                false => short(n, 60),
            };
            let names: Vec<_> = self.silent.iter().map(name).collect();
            let verb = if names.len() == 1 { "does" } else { "do" };
            format!("{} {verb} not say {plain}", names.join(", "))
        };
        let budget = match self.budget {
            Some(b) if !self.silent.is_empty() => {
                format!(" The budget of {b} output tokens cannot hold for that.")
            }
            Some(b) => format!(" No agent starts once {b} output tokens are used."),
            None => String::new(),
        };
        if self.all_silent {
            return format!(
                "What it costs is unknown: {}.{budget}",
                names("how many tokens it takes")
            );
        }
        let mut out = match self.tokens() {
            Some((a, b)) if a == b => format!(
                "Roughly {} tokens in and {} out, going by earlier work.",
                rounded(b.input),
                rounded(b.output)
            ),
            Some((a, b)) => format!(
                "Roughly {} to {} tokens in and {} to {} out, going by earlier work.",
                rounded(a.input),
                rounded(b.input),
                rounded(a.output),
                rounded(b.output)
            ),
            None => "What it costs is not known yet: each agent takes about as much as a small conversation.".into(),
        };
        if !self.silent.is_empty() {
            out += &format!(" That can be wrong, since {}.", names("what it takes"));
        }
        out + &budget
    }
}

fn rounded(n: u64) -> String {
    match n {
        0..1000 => n.to_string(),
        1000..1_000_000 => format!("{}k", n.div_ceil(1000)),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

/// A name from a script, which can be anything.
fn short(name: &str, max: usize) -> String {
    let plain: String = name.chars().filter(|c| !c.is_control()).collect();
    let name = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    match name.char_indices().nth(max) {
        Some((cut, _)) => format!("{}…", &name[..cut]),
        None => name,
    }
}

impl Flow {
    /// Err when the script is wrong whatever the agents answer. Usually takes less than a tenth of a second, and never more
    /// than a few seconds. Ends at once when it is dropped. Has to be called inside a tokio runtime.
    pub async fn preview(
        &self,
        script: &Script,
        args: Option<Value>,
        budget: Option<u64>,
    ) -> Result<Preview> {
        let play = Play {
            script,
            args: args.as_ref(),
            budget,
            limits: Limits {
                busy: self.limits.busy.min(PATIENCE),
                ..self.limits.js()
            },
        };
        let rounds = GUESSES.map(|(items, yes)| self.round(play, Sample::new(items, yes)));
        let rounds = futures::future::try_join_all(rounds).await?;
        let mut preview = joined(script, &rounds, self.limits.agents);
        preview.budget = budget;
        let who: BTreeSet<&Who> = rounds.iter().flat_map(|r| &r.who).collect();
        for (kind, model) in &who {
            if let Err(why) = self.agents.check(kind.as_deref(), model.as_deref())
                && !preview.problems.contains(&why)
            {
                preview.problems.push(why);
            }
        }
        let (folder, name) = (self.folder.clone(), script.meta.name.clone());
        let known = tokio::task::spawn_blocking(move || typical(&folder, &name)).await?;
        preview.typical = known.usage;
        let silent = |who: &Who| -> Vec<String> {
            let names: Vec<_> = [&who.0, &who.1].into_iter().flatten().cloned().collect();
            let names = if names.is_empty() {
                vec![String::new()]
            } else {
                names
            };
            names
                .into_iter()
                .filter(|n| known.silent.contains(n))
                .collect()
        };
        preview.all_silent = !who.is_empty() && who.iter().all(|w| !silent(w).is_empty());
        preview.silent = who.iter().flat_map(|w| silent(w)).collect();
        Ok(preview)
    }

    async fn round(&self, play: Play<'_>, sample: Sample) -> Result<Round> {
        let mut player = Player::start(play, self.library.clone())?;
        let mut out = Round::default();
        let began = Instant::now();
        let mut waiting = VecDeque::new();
        let mut spent = 0;
        let mut answered = false;
        loop {
            let turn = player.turn().await;
            for call in turn.calls {
                match call {
                    Call::Agent { id, ask } => {
                        out.total += 1;
                        out.who.insert((ask.kind.clone(), ask.model.clone()));
                        let title = ask.phase.or(ask.inside).unwrap_or_default();
                        let at = out.stages.iter().position(|s| s.title == title);
                        let at = at.unwrap_or_else(|| {
                            out.stages.push(Stage {
                                title,
                                prompt: ask.prompt.clone(),
                                ..Stage::default()
                            });
                            out.stages.len() - 1
                        });
                        let stage = &mut out.stages[at];
                        stage.agents.most += 1;
                        stage.models.extend(ask.model);
                        stage.kinds.extend(ask.kind);
                        let answer = match &ask.schema {
                            Some(schema) => sample.answer(schema),
                            None => sample.text().into(),
                        };
                        waiting.push_back((id, answer, TOKENS));
                    }
                    Call::Join { id, .. } => {
                        let nothing = serde_json::json!({"files": [], "conflicts": []});
                        waiting.push_front((id, nothing, 0));
                    }
                    _ => {}
                }
            }
            if let Some(end) = turn.end {
                match end.err() {
                    // It never saw a made-up answer, so the script itself is wrong.
                    Some(e) if !answered => return Err(e.into()),
                    error => out.error = error,
                }
                break;
            }
            let late = began.elapsed() > PATIENCE;
            if late || budget_is_used(play.budget, spent) || out.total >= play.limits.agents {
                out.capped = late || play.budget.is_none();
                break;
            }
            let Some((id, answer, tokens)) = waiting.pop_front() else {
                break;
            };
            answered = true;
            spent += tokens;
            player.settle(id, Ok(answer), spent);
        }
        Ok(out)
    }
}

fn budget_is_used(budget: Option<u64>, spent: u64) -> bool {
    budget.is_some_and(|b| spent >= b)
}

pub(crate) fn agents(n: u32) -> String {
    format!("{n} agent{}", if n == 1 { "" } else { "s" })
}

/// Kind and model, as the script says them.
type Who = (Option<String>, Option<String>);

/// One guess: every stage with its number of agents.
#[derive(Default)]
struct Round {
    stages: Vec<Stage>,
    who: BTreeSet<Who>,
    total: u32,
    capped: bool,
    error: Option<ScriptError>,
}

fn joined(script: &Script, rounds: &[Round], limit: u32) -> Preview {
    let mut stages: Vec<Stage> = script
        .meta
        .phases
        .iter()
        .map(|p| Stage {
            title: p.title.clone(),
            detail: p.detail.clone(),
            ..Stage::default()
        })
        .collect();
    for r in rounds {
        for s in &r.stages {
            if !stages.iter().any(|t| t.title == s.title) {
                stages.push(Stage {
                    title: s.title.clone(),
                    ..Stage::default()
                });
            }
        }
    }
    for stage in &mut stages {
        stage.agents.least = u32::MAX;
        for r in rounds {
            let same = r.stages.iter().find(|s| s.title == stage.title);
            let n = same.map_or(0, |s| s.agents.most);
            stage.agents.least = stage.agents.least.min(n);
            stage.agents.most = stage.agents.most.max(n);
            if let Some(same) = same {
                stage.models.extend(same.models.iter().cloned());
                stage.kinds.extend(same.kinds.iter().cloned());
                if stage.prompt.is_empty() {
                    stage.prompt.clone_from(&same.prompt);
                }
            }
        }
    }
    let totals = rounds.iter().map(|r| r.total);
    let open_ended = rounds.iter().any(|r| r.capped);
    Preview {
        name: script.meta.name.clone(),
        about: script.meta.description.clone(),
        stages,
        agents: Range {
            least: totals.clone().min().unwrap_or(0),
            // However far it came in the time it had.
            most: match open_ended {
                true => limit,
                false => totals.max().unwrap_or(0),
            },
        },
        open_ended,
        limit,
        unsure: rounds
            .iter()
            .find_map(|r| r.error.clone().filter(|_| !r.capped)),
        problems: vec![],
        typical: None,
        silent: BTreeSet::new(),
        all_silent: false,
        budget: None,
    }
}
