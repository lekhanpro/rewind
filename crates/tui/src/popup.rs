//! Lists that open above the composer and filter while the user types.

use std::time::Duration;

use crate::{
    app::{App, ms},
    clean::{fit, one_line},
};

/// What the interface does itself. The engine lists the rest.
pub(crate) const COMMANDS: &[(&str, &str, &str)] = &[
    ("diff", "", "Everything that changed up to here"),
    (
        "apply",
        "",
        "Review the changes, then put them into your folder",
    ),
    ("undo", "", "Back to before your last prompt"),
    ("rewind", "", "Go back in time, to any step"),
    (
        "race",
        "[lanes] [check]",
        "Try the next prompt several times at once",
    ),
    (
        "team",
        "[leads] <work>",
        "Your companions lead a group of helpers each",
    ),
    ("model", "[name]", "Which model does the work"),
    (
        "fallback",
        "[model|off]",
        "Who goes on when the model has reached a limit",
    ),
    (
        "helpers",
        "[model|off]",
        "A cheaper model for helpers, or the same as yours",
    ),
    (
        "mode",
        "[plan|ask|edits|auto]",
        "How much it may do by itself",
    ),
    ("plan", "[what]", "Plan first, without changing anything"),
    ("unapply", "", "Reverse the last apply"),
    ("connect", "", "Accounts, keys and models on this machine"),
    ("effort", "[level]", "How hard it thinks"),
    ("check", "<command>", "Test the files of this step"),
    (
        "autocheck",
        "[command]",
        "Test after every change, or stop doing so",
    ),
    ("bisect", "<command>", "Find the step that broke it"),
    ("compact", "", "Make room by summarising what came before"),
    (
        "sessions",
        "",
        "Earlier sessions of this project, to open or delete",
    ),
    ("rename", "<name>", "Give this session a name of your own"),
    ("new", "", "Start over; what you have stays on the tape"),
    ("export", "[file]", "Write this conversation to a file"),
    ("copy", "", "Copy the last answer"),
    (
        "btw",
        "<question>",
        "Ask something on the side, also while it works",
    ),
    ("cost", "", "Tokens and money so far"),
    ("status", "", "Model, project and what is switched on"),
    ("find", "[word]", "Find something in this conversation"),
    ("history", "", "Your earlier prompts, to send one again"),
    (
        "pets",
        "",
        "See your companions with their tricks, and choose one",
    ),
    (
        "theme",
        "[name]",
        "The picture and colours of the home screen",
    ),
    ("vim", "", "Vim keys in the composer"),
    (
        "plugins",
        "",
        "Skills, commands and servers that others made",
    ),
    (
        "jobs",
        "",
        "Programs that keep running: see, open in the browser, stop",
    ),
    ("mcp", "", "MCP servers: add, sign in, switch on and off"),
    (
        "agents",
        "[list]",
        "Everybody at work: helpers, races, workflows",
    ),
    ("skills", "", "What it has learned to do"),
    ("help", "", "Every key and command"),
    ("quit", "", "Leave"),
];

/// Names that people know from elsewhere, and what they are called here.
pub(crate) const ALIASES: &[(&str, &str)] = &[
    ("permissions", "mode"),
    ("swarm", "team"),
    ("orchestrate", "team"),
    ("clear", "new"),
    ("resume", "sessions"),
    ("exit", "quit"),
    ("login", "connect"),
    ("usage", "cost"),
    ("keys", "help"),
    ("commands", "help"),
    ("themes", "theme"),
    ("models", "model"),
    ("companion", "pets"),
    ("buddy", "pets"),
    ("pet", "pets"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Models that go on after a limit.
    Fallback,
    /// The model that works for helpers.
    Helpers,
    Command,
    File,
    /// Shell commands the user ran before. Nothing in it is marked until an arrow key says so.
    Shell,
    History,
    Session,
    Theme,
    Model,
    Effort,
    /// The lanes of the race that is being set up.
    Race,
    /// Who runs one of them.
    Runner,
    /// Rows of the conversation that hold a word.
    Find,
    /// Programs that keep running.
    Jobs,
}

#[derive(Clone, Debug, Default)]
pub struct Pick {
    /// What is shown, and which of its characters matched.
    pub label: String,
    pub hit: Vec<usize>,
    pub args: String,
    pub about: String,
    pub value: String,
}

#[derive(Debug)]
pub struct Popup {
    pub kind: Kind,
    pub list: Vec<Pick>,
    pub at: usize,
    /// First visible row.
    pub top: usize,
    /// What the composer held before it became the filter.
    pub draft: Option<String>,
    /// An arrow key moved the mark.
    pub moved: bool,
    /// Where the ground of the marked line is on its way.
    pub glide: crate::anim::Ease,
    /// When another line was marked.
    pub turned: Duration,
    pub(crate) tuning: crate::draw::foot::Tuning,
}

/// Before what is said about the model that works now.
pub(crate) const IN_USE: &str = "in use  ";

/// Puts files that git ignores behind the others. See [`score`].
const LEFT_OUT: usize = 400;

/// A name that is in no list may still be one the server knows. A sentence is not.
pub(crate) fn may_be_model(name: &str) -> bool {
    !name.is_empty() && !name.contains(char::is_whitespace)
}

/// How well `query` fits `text`: lower is better, None is not at all. With the places that matched.
pub fn score(query: &str, text: &str) -> Option<(usize, Vec<usize>)> {
    if query.is_empty() {
        return Some((0, vec![]));
    }
    let low = |c: char| c.to_lowercase().next().unwrap_or(c);
    let q: Vec<char> = query.chars().map(low).collect();
    let t: Vec<char> = text.chars().map(low).collect();
    if q.len() > t.len() {
        return None;
    }
    // In one piece: best at the start, then at the start of a word, then anywhere, later ones first.
    let whole = (0..=t.len() - q.len())
        .rev()
        .filter(|&i| t[i..i + q.len()] == q[..]);
    let edge = |i: usize| i == 0 || !t[i - 1].is_alphanumeric();
    if let Some(i) = whole.min_by_key(|&i| (i != 0, !edge(i))) {
        let rank = if i == 0 {
            0
        } else if edge(i) {
            100
        } else {
            300
        };
        return Some((rank + t.len().min(99), (i..i + q.len()).collect()));
    }
    let mut hits = vec![];
    let mut from = 0;
    for c in q {
        let i = from + t[from..].iter().position(|&x| x == c)?;
        hits.push(i);
        from = i + 1;
    }
    let spread = hits[hits.len() - 1] - hits[0];
    Some((1000 + spread * 10 + t.len().min(99), hits))
}

/// Whether all characters are there in this order. Cheap, for lists of a hundred thousand files.
fn may_fit(query: &[char], text: &str) -> bool {
    let mut want = query.iter();
    let Some(mut next) = want.next() else {
        return true;
    };
    for c in text.chars() {
        if c == *next || c.to_lowercase().next() == Some(*next) {
            match want.next() {
                Some(n) => next = n,
                None => return true,
            }
        }
    }
    false
}

/// The best of many names with how well they fit, without a copy of those that are not among them.
fn best<'a>(query: &str, all: impl Iterator<Item = &'a str>, most: usize) -> Vec<(usize, Pick)> {
    let low: Vec<char> = query
        .chars()
        .map(|c| c.to_lowercase().next().unwrap_or(c))
        .collect();
    let mut found: Vec<(usize, &str, Vec<usize>)> = all
        .filter(|t| may_fit(&low, t))
        .take(if query.is_empty() { most } else { usize::MAX })
        .filter_map(|t| score(query, t).map(|(rank, hit)| (rank, t, hit)))
        .collect();
    if !query.is_empty() {
        found.sort_by_key(|p| p.0);
    }
    found.truncate(most);
    let pick = |(rank, t, hit): (usize, &str, Vec<usize>)| {
        let pick = Pick {
            label: t.into(),
            value: t.into(),
            hit,
            ..Default::default()
        };
        (rank, pick)
    };
    found.into_iter().map(pick).collect()
}

fn filter(query: &str, all: impl Iterator<Item = Pick>, most: usize) -> Vec<Pick> {
    let mut found: Vec<(usize, Pick)> = all
        .filter_map(|mut p| {
            let (rank, hit) = score(query, &p.label)?;
            p.hit = hit;
            Some((rank, p))
        })
        .collect();
    if !query.is_empty() {
        found.sort_by_key(|p| p.0);
    }
    found.truncate(most);
    found.into_iter().map(|p| p.1).collect()
}

impl App {
    /// The word being written that a popup completes: its kind and how many bytes it has.
    fn open_word(&self) -> Option<(Kind, String)> {
        let before = self.editor.before_cursor();
        if let Some(name) = before.strip_prefix('/')
            && !name.contains(char::is_whitespace)
            && !name.contains('/')
        {
            return Some((Kind::Command, name.into()));
        }
        if let Some(line) = before.strip_prefix('!') {
            return Some((Kind::Shell, line.trim_start().into()));
        }
        let start = before.rfind(char::is_whitespace).map_or(0, |i| {
            i + before[i..].chars().next().map_or(1, char::len_utf8)
        });
        Some((Kind::File, before[start..].strip_prefix('@')?.into()))
    }

    pub(crate) fn refresh_popup(&mut self) {
        let chosen = self
            .popup
            .as_ref()
            .map(|p| p.kind)
            .filter(|k| !matches!(k, Kind::Command | Kind::File | Kind::Shell));
        // A list would take the arrow keys away.
        if chosen.is_none() && self.editor.browses() {
            return self.drop_popup();
        }
        let (kind, query) = match chosen {
            Some(k) => (k, self.editor.text()),
            None => match self.open_word() {
                Some(w) => w,
                None => return self.drop_popup(),
            },
        };
        if kind == Kind::File && self.files.is_none() {
            self.files = Some(vec![]);
            self.effects.push(crate::app::Effect::ListFiles);
        }
        let list = self.picks(kind, query.trim());
        if let Some(first) = list
            .first()
            .filter(|_| kind == Kind::Theme && !query.trim().is_empty())
        {
            let first = first.value.clone();
            self.try_theme(&first);
        }
        if list.is_empty() && matches!(kind, Kind::Command | Kind::File | Kind::Shell) {
            return self.drop_popup();
        }
        match &mut self.popup {
            Some(p) if p.kind == kind => {
                p.at = 0;
                p.top = 0;
                p.moved = false;
                p.glide = Default::default();
                p.list = list;
                self.mark_turned();
                self.look_at_find();
            }
            _ => {
                self.popup = Some(Popup {
                    kind,
                    list,
                    at: 0,
                    top: 0,
                    draft: None,
                    moved: false,
                    glide: Default::default(),
                    turned: self.now,
                    tuning: Default::default(),
                });
                self.moving(ms(120));
            }
        }
    }

    fn drop_popup(&mut self) {
        if self.popup.take().is_some() {
            self.moving(ms(120));
        }
    }

    /// Open a list to choose from. The composer becomes its filter until it closes.
    pub(crate) fn choose(&mut self, kind: Kind) {
        if matches!(kind, Kind::Model | Kind::Fallback | Kind::Helpers)
            && self.models.is_none()
            && self.host.is_some()
        {
            self.effects.push(crate::app::Effect::ListModels);
        }
        if kind == Kind::Runner {
            if self.models.is_none() && self.host.is_some() {
                self.effects.push(crate::app::Effect::ListModels);
            }
            if self.guests.is_none() {
                self.outbox.push(rw_core::Command::ListGuests);
            }
        }
        let draft = self.editor.text();
        self.editor.set("");
        self.popup = Some(Popup {
            kind,
            list: vec![],
            at: 0,
            top: 0,
            draft: Some(draft),
            moved: false,
            glide: Default::default(),
            turned: self.now,
            tuning: Default::default(),
        });
        self.refresh_popup();
        self.moving(ms(120));
    }

    pub(crate) fn close_popup(&mut self) {
        self.end_theme(false);
        if let Some(p) = self.popup.take()
            && let Some(d) = p.draft
        {
            self.editor.set(&d);
        }
        self.moving(ms(120));
    }

    fn picks(&self, kind: Kind, query: &str) -> Vec<Pick> {
        let pick = |label: &str, about: &str| Pick {
            label: label.into(),
            value: label.into(),
            about: about.into(),
            ..Default::default()
        };
        match kind {
            Kind::Command => {
                let mine = COMMANDS.iter().map(|(n, args, about)| Pick {
                    args: args.to_string(),
                    ..pick(n, about)
                });
                let known = |n: &str| COMMANDS.iter().any(|c| c.0 == n);
                let theirs = self
                    .actions
                    .iter()
                    .filter(|a| !known(&a.name))
                    .map(|a| Pick {
                        args: a.args.clone(),
                        about: match a.source.as_str() {
                            "built in" | "" => a.about.clone(),
                            s => format!("{}  ({s})", a.about),
                        },
                        ..pick(&a.name, "")
                    });
                // Only for those who type them, so that nothing is there twice.
                let also = ALIASES
                    .iter()
                    .filter(|(n, _)| {
                        !query.is_empty() && !self.actions.iter().any(|a| a.name == *n)
                    })
                    .map(|(n, of)| pick(n, &format!("The same as /{of}")));
                filter(query, mine.chain(theirs).chain(also), 200)
            }
            Kind::File => {
                let newest = self.changed_files();
                let there = newest.iter().filter(|c| c.1).map(|c| c.0.as_str());
                let seen: std::collections::HashSet<&str> =
                    newest.iter().map(|c| c.0.as_str()).collect();
                let known = self
                    .files
                    .iter()
                    .flatten()
                    .map(String::as_str)
                    .filter(|f| !seen.contains(f));
                let mut found = best(query, there.chain(known), 200);
                // Those come after every other file that has the word in it, and before mere likeness.
                let left_out = self.ignored.iter().map(String::as_str);
                let left_out = best(query, left_out.filter(|f| !seen.contains(f)), 200);
                found.extend(left_out.into_iter().map(|(rank, mut p)| {
                    p.about = "ignored by git".into();
                    (rank + LEFT_OUT, p)
                }));
                found.sort_by_key(|p| p.0);
                found.truncate(200);
                // The leads at work come first: what follows such a name goes to that one.
                let leads = self.leads();
                let leads = leads.iter().map(|(_, name, title)| Pick {
                    label: name.to_string(),
                    value: name.to_string(),
                    about: format!("leads {}", one_line(title)),
                    ..Default::default()
                });
                let mut all = filter(query, leads, 7);
                all.extend(found.into_iter().map(|p| p.1));
                all
            }
            Kind::Race => {
                let Some(a) = &self.armed else { return vec![] };
                let row = |label: String, about: &str, value: String| Pick {
                    value,
                    ..pick(&label, about)
                };
                let mut all = vec![row(
                    "Lanes".into(),
                    &format!("‹ {} ›", a.lanes.len()),
                    "go".into(),
                )];
                all.extend(
                    a.lanes.iter().enumerate().map(|(i, l)| {
                        row(format!("Lane {}", i + 1), &self.runner(l), i.to_string())
                    }),
                );
                let check = a
                    .check
                    .as_deref()
                    .map_or("none yet, so no lane can win".into(), one_line);
                all.push(row("Check".into(), &check, "check".into()));
                all
            }
            Kind::Runner => {
                let ours = Pick {
                    value: String::new(),
                    ..pick("the same as now", &self.runner(&None))
                };
                let guests = self.guests.iter().flatten().map(|g| {
                    let mut about = if g.agreed {
                        g.cost.clone()
                    } else {
                        format!("asks you first; {}", g.cost)
                    };
                    for line in &g.heads_up {
                        about = format!("{}. {line}", about.trim_end_matches('.'));
                    }
                    Pick {
                        value: format!("guest:{}", g.id),
                        ..pick(&one_line(&g.name), &one_line(&about))
                    }
                });
                let models = self.models.iter().flatten().map(|m| pick(&m.id, &m.about));
                let mut found = filter(
                    query,
                    std::iter::once(ours).chain(guests).chain(models),
                    300,
                );
                if found.is_empty() && may_be_model(query) {
                    found.push(pick(query, "use this name"));
                }
                found
            }
            Kind::Find => {
                let low = query.to_lowercase();
                let rows = (0..self.talk.total)
                    .rev()
                    .filter_map(|i| Some((i, self.talk.row(i)?.plain())));
                let hits = rows
                    .filter(|(_, t)| !low.is_empty() && t.to_lowercase().contains(&low))
                    .take(200);
                hits.map(|(i, t)| {
                    let label = one_line(&t);
                    Pick {
                        value: i.to_string(),
                        hit: score(query, &label).map_or(vec![], |s| s.1),
                        ..pick(&label, "")
                    }
                })
                .collect()
            }
            Kind::Shell => {
                let mut seen = std::collections::HashSet::new();
                let ran = self
                    .editor
                    .history()
                    .iter()
                    .rev()
                    .filter_map(|h| h.strip_prefix('!'));
                let all = ran.map(str::trim).chain(self.last_check.as_deref());
                let all = all.filter(|l| {
                    !l.is_empty() && !l.contains('\n') && *l != query && seen.insert(*l)
                });
                filter(query, all.map(|l| pick(&one_line(l), "")), 5)
            }
            Kind::History => {
                let mut seen = std::collections::HashSet::new();
                let all = self
                    .editor
                    .history()
                    .iter()
                    .rev()
                    // A command that only opened something is nothing to send again.
                    .filter(|h| !h.starts_with('/') || h.trim().contains(char::is_whitespace))
                    .filter(|h| seen.insert(h.as_str()));
                let all = all.map(|h| Pick {
                    label: fit(&one_line(h), 300),
                    value: h.clone(),
                    ..Default::default()
                });
                // Newest first stays the order: what was said last is what is looked for most.
                all.filter_map(|mut p| {
                    let (rank, hit) = score(query, &p.label)?;
                    p.hit = hit;
                    (rank < 1000).then_some(p)
                })
                .take(200)
                .collect()
            }
            Kind::Jobs => filter(query, self.job_picks().into_iter(), 50),
            Kind::Session => {
                let all = self.sessions.iter().map(|s| {
                    let mut about = format!("{}, {} steps", s.when, s.steps);
                    if let Some(size) = self.sizes.get(&s.id) {
                        about += &format!(", {size}");
                    }
                    Pick {
                        value: s.id.clone(),
                        ..pick(&one_line(&s.title), &about)
                    }
                });
                filter(query, all, 200)
            }
            Kind::Theme => {
                let all = rw_buddy::gallery::entries().into_iter().map(|e| Pick {
                    value: e.id.into(),
                    args: e.credit,
                    ..pick(&e.name, &e.by)
                });
                let more = [
                    ("surprise", "Surprise me", "another one every day"),
                    ("off", "Off", "no picture, and the terminal's own colours"),
                ];
                let more = more.map(|(id, name, about)| Pick {
                    value: id.into(),
                    ..pick(name, about)
                });
                filter(query, all.chain(more), 99)
            }
            Kind::Fallback => {
                // The one at work cannot go on for itself. It may be known without its provider.
                let ours = |id: &str| {
                    let id = id.strip_suffix(self.model.as_str());
                    id.is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
                };
                let now = self.host.as_ref().map_or(vec![], |h| h.fallback());
                let mut all: Vec<Pick> = now
                    .iter()
                    .enumerate()
                    .map(|(i, id)| pick(id, &format!("number {}, enter takes it off", i + 1)))
                    .collect();
                let models = self.models.iter().flatten();
                all.extend(
                    models
                        .filter(|m| !now.contains(&m.id) && !ours(&m.id))
                        .map(|m| pick(&m.id, &m.about)),
                );
                if !now.is_empty() {
                    all.push(Pick {
                        value: "off".into(),
                        ..pick("Off", "wait until the limit is over")
                    });
                }
                filter(query, all.into_iter(), 300)
            }
            Kind::Helpers => {
                let now = self.host.as_ref().and_then(|h| h.helper());
                let same = Pick {
                    value: "off".into(),
                    ..pick(
                        "the same as yours",
                        match now {
                            None => "as it is now",
                            Some(_) => "helpers use the model of the session",
                        },
                    )
                };
                let models = self.models.iter().flatten();
                let models = models.filter(|m| Some(&m.id) != now.as_ref());
                let models = models.map(|m| pick(&m.id, &m.about));
                let first = now.iter().map(|id| pick(id, "works for helpers now"));
                let all: Vec<Pick> = first.chain([same]).chain(models).collect();
                let mut found = filter(query, all.into_iter(), 300);
                if found.is_empty() && query.contains('/') && may_be_model(query) {
                    found.push(pick(query, "use this name"));
                }
                found
            }
            Kind::Model => {
                let list = self.models.iter().flatten();
                let ours =
                    |id: &str| id == self.model || id.rsplit('/').next() == Some(&self.model);
                let mut all: Vec<Pick> = list
                    .map(|m| {
                        let now = if ours(&m.id) { IN_USE } else { "" };
                        pick(&m.id, &format!("{now}{}", m.about))
                    })
                    .collect();
                if !all.iter().any(|m| ours(&m.label)) {
                    all.insert(0, pick(&self.model, "in use"));
                }
                let mut found = filter(query, all.into_iter(), 300);
                if found.is_empty() && may_be_model(query) {
                    found.push(pick(query, "use this name"));
                }
                found
            }
            Kind::Effort => {
                let levels = self
                    .host
                    .as_ref()
                    .map_or(vec![], |h| h.efforts(self.asked_model.as_deref()));
                let about = |l: &str| match l {
                    "none" => "no thinking at all",
                    "minimal" | "low" => "quick answers",
                    "medium" => "for most work",
                    "high" => "thinks longer, costs more",
                    "xhigh" | "max" => "for the hardest problems",
                    _ => "",
                };
                let mut all = vec![pick("default", "what the model does by itself")];
                all.extend(levels.iter().map(|l| pick(l, about(l))));
                filter(query, all.into_iter(), 9)
            }
        }
    }

    pub(crate) fn popup_move(&mut self, by: isize) {
        if let Some(p) = &mut self.popup
            && !p.list.is_empty()
        {
            let n = p.list.len() as isize;
            // The first step in a list without a mark is onto its nearest end.
            let from = if p.kind == Kind::Shell && !p.moved {
                if by > 0 { -1 } else { 0 }
            } else {
                p.at as isize
            };
            let first = !p.moved && p.kind == Kind::Shell;
            p.at = (from + by).rem_euclid(n) as usize;
            p.moved = true;
            // From one end to the other is no way to glide.
            let far = (p.at as isize - from).abs() > 6 || first;
            p.glide.go(
                p.at as f32,
                self.now,
                if far { Duration::ZERO } else { ms(130) },
            );
            if p.kind == Kind::Theme {
                let id = p.list[p.at].value.clone();
                self.try_theme(&id);
            }
        }
        self.mark_turned();
        self.look_at_find();
    }

    /// Another line is marked, and what is below the list is about that one now.
    fn mark_turned(&mut self) {
        let now = self.now;
        let tuned = self.popup.as_ref().is_some_and(|p| p.tuning.tuned);
        let pick = self.popup.as_ref().filter(|p| p.kind == Kind::Model);
        let pick = pick.and_then(|p| p.list.get(p.at)).filter(|_| !tuned);
        let effort = pick.map_or(0, |p| crate::draw::foot::effort_of(self, p));
        if let Some(p) = &mut self.popup {
            p.turned = now;
            if !tuned {
                p.tuning.effort = effort;
            }
        }
        self.moving(ms(600));
    }

    /// ← and → in the list of models. False when there is nothing to tune, so that the keys move the cursor.
    pub(crate) fn tune(&mut self, by: isize) -> bool {
        let levels = |v: &str| self.host.as_ref().map_or(0, |h| h.efforts(Some(v)).len());
        let Some(p) = self.popup.as_ref().filter(|p| p.kind == Kind::Model) else {
            return false;
        };
        let Some(n) = p.list.get(p.at).map(|p| levels(&p.value)) else {
            return false;
        };
        if n == 0 || !self.editor.is_empty() {
            return false;
        }
        if let Some(p) = &mut self.popup {
            p.tuning.effort = p.tuning.effort.min(n).saturating_add_signed(by).min(n);
            p.tuning.tuned = true;
        }
        self.changed();
        true
    }

    /// The conversation shows the row that is marked in the list of what was found.
    fn look_at_find(&mut self) {
        if let Some(p) = self.popup.as_ref().filter(|p| p.kind == Kind::Find)
            && let Some(row) = p.list.get(p.at).and_then(|i| i.value.parse().ok())
        {
            self.talk.show(row);
        }
    }

    /// Files changed on the way to what is in view, by the newest change of each, and whether they are still there.
    pub(crate) fn changed_files(&self) -> Vec<(String, bool)> {
        let path = self.tree.path(self.anchor());
        let changes = path
            .iter()
            .rev()
            .flat_map(|&s| &self.tree.steps[s as usize].changes);
        let mut seen = std::collections::HashSet::new();
        changes
            .filter(|c| seen.insert(&c.path))
            .map(|c| {
                (
                    c.path.to_string_lossy().into_owned(),
                    c.kind != rw_core::ChangeKind::Deleted,
                )
            })
            .collect()
    }

    /// A file that a prompt names with an `@` and that is not there. Only what looks like one, since an `@` has other
    /// uses, and only once the files are known.
    pub(crate) fn names_nothing(&self, text: &str) -> Option<String> {
        let files = self.files.as_ref().filter(|f| !f.is_empty())?;
        let changed = self.changed_files();
        let words = text.split_whitespace().filter_map(|w| w.strip_prefix('@'));
        let names = words.map(|w| w.trim_end_matches(|c: char| ".,;:!?)".contains(c)));
        names
            .filter(|n| n.contains(['/', '.']) && !n.contains(['"', '\\', '(']))
            .find(|n| match changed.iter().find(|c| c.0 == *n) {
                Some(c) => !c.1,
                None => {
                    !files.iter().any(|f| f == n)
                        && !self.root.join(n).exists()
                        && !n.starts_with("~/")
                }
            })
            .map(one_line)
    }

    /// Who runs a lane, for people.
    pub(crate) fn runner(&self, lane: &Option<String>) -> String {
        let Some(id) = lane else {
            return self.model.clone();
        };
        let guest = id.strip_prefix("guest:");
        let known = guest.and_then(|g| self.guests.iter().flatten().find(|i| i.id == g));
        known.map_or(one_line(guest.unwrap_or(id)), |g| one_line(&g.name))
    }

    /// One lane more or less in the race that is being set up.
    pub(crate) fn more_lanes(&mut self, more: bool) {
        let Some(a) = &mut self.armed else { return };
        match more {
            true if a.lanes.len() < crate::keys::MOST_LANES => a.lanes.push(None),
            false if a.lanes.len() > 2 => drop(a.lanes.pop()),
            _ => {}
        }
        let at = self.popup.as_ref().map_or(0, |p| p.at);
        self.refresh_popup();
        if let Some(p) = &mut self.popup {
            p.at = at.min(p.list.len().saturating_sub(1));
        }
    }

    /// Show a theme while the list is open.
    fn try_theme(&mut self, id: &str) {
        if self.look.theme != id {
            self.look.theme = id.into();
            self.apply_look();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn better_matches_come_first() {
        let s = |q, t| score(q, t).map(|s| s.0);
        assert!(s("co", "copy") < s("co", "tests/copy"));
        assert!(s("cart", "src/cart.py") < s("cart", "src/xcart.py"));
        assert!(s("cart", "src/xcart.py") < s("cart", "c/a/r/t.py"));
        assert_eq!(s("xyz", "copy"), None);
        assert_eq!(s("copyright", "copy"), None);
        assert_eq!(score("ct", "cart").unwrap().1, [0, 3]);
        let names = ["src/Cart.rs", "README.md", "c/a/r/t.py"];
        let found: Vec<_> = best("cart", names.into_iter(), 9)
            .into_iter()
            .map(|p| p.1.label)
            .collect();
        assert_eq!(found, ["src/Cart.rs", "c/a/r/t.py"]);
        assert_eq!(best("", names.into_iter(), 2).len(), 2);
    }
}
