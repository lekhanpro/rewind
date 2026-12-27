//! `/model` and `/connect`: one screen for which models there are and where they come from. It knows no provider; the
//! program around it says what there is, in [`Answer`]s, and gets an [`Ask`] for whatever the user wants done.

use crate::{
    app::{App, Effect, Page, Tone},
    clean::{fit, one_line, width},
    draw::{contains, put, put_right, rect},
    popup::score,
    row::{Row, wrap_plain},
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
};
use rw_core::Command;
use std::{fmt, sync::Arc};

/// Text that must not show up anywhere.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(pub String);

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("[hidden]")
    }
}

/// What the user wants done. Each gets its `Answer`s later; nothing here waits.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// All accounts and models, from the start.
    Look,
    /// Check a key and keep it. `need` is the other thing that some providers want.
    Key {
        id: String,
        key: Secret,
        need: Option<String>,
    },
    /// A server of the user's own.
    Own { address: String, key: Secret },
    /// Sign in. `by_link` opens no browser, for one on another machine.
    Login { id: String, by_link: bool },
    /// What the browser showed at the end, while signing in.
    Paste(String),
    /// Stop signing in, testing or downloading.
    Stop,
    /// One tiny request to this model.
    Test { model: String },
    /// Forget the key or sign out.
    Forget { id: String },
    /// Let a local server download a model.
    Pull { id: String, model: String },
    /// The user chose this model, for this session and the next ones.
    Use { model: String },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    Accounts(Vec<Account>),
    /// The models of one account, instead of those it had before.
    Models {
        from: String,
        list: Vec<Model>,
    },
    /// Everything has been looked at.
    Looked,
    /// The page to sign in at. `help` is for a browser on another machine.
    Link {
        link: String,
        help: String,
        opened: bool,
    },
    /// How far something is that takes long.
    Progress(String),
    /// It worked. With `id`, its models are what the user wants to see next.
    Done {
        text: String,
        id: Option<String>,
    },
    Wrong(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Login,
    Key,
    Local,
    Own,
}

/// A place that models come from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub on: bool,
    /// Who is signed in, where the key is, or in a few words what it costs.
    pub note: String,
    pub ways: Vec<Way>,
    /// Can be forgotten or signed out of here.
    pub ours: bool,
    /// What it costs and what happens to the content, each with a word before it.
    pub facts: Vec<(String, String)>,
    /// Where a key is made.
    pub page: String,
    /// Something besides the key, such as "Account ID".
    pub need: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Model {
    /// What `SetModel` takes.
    pub id: String,
    pub name: String,
    /// Size and price, for people.
    pub about: String,
    pub local: bool,
    pub free: bool,
    /// The one that this session began with.
    pub used: bool,
    /// Limits and what happens to the content.
    pub facts: Vec<(String, String)>,
    /// What stands in the way of working with it.
    pub warning: Option<String>,
}

pub type Tell = Arc<dyn Fn(Answer) + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Models,
    Accounts,
}

/// What can be done with one account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Deed {
    Models,
    Test,
    Login,
    ByLink,
    Key,
    Own,
    Pull,
    Forget,
}

enum Step {
    List,
    Account {
        id: String,
        at: usize,
    },
    /// `key` is there once the other thing is being asked for.
    Key {
        id: String,
        key: Option<Secret>,
    },
    Login {
        id: String,
        link: String,
        help: String,
        opened: bool,
    },
    /// The key comes after the address.
    Own {
        address: Option<String>,
    },
    Pull {
        id: String,
    },
}

/// One line of the list.
enum Line {
    Gap,
    Head(String),
    Model(usize, usize),
    Account(usize),
}

pub struct Screen {
    tab: Tab,
    step: Step,
    at: usize,
    top: usize,
    /// The search, or what is typed into the field of a step.
    text: String,
    accounts: Vec<Account>,
    models: Vec<(String, Vec<Model>)>,
    looked: bool,
    busy: Option<String>,
    said: Option<(String, Tone)>,
    /// Marked by the user, so that nothing moves the mark any more.
    moved: bool,
    /// Opened by itself, as there is no model yet.
    first: bool,
    /// Whose models to show as soon as they are there.
    goal: Option<String>,
    /// Enter once more uses this one in spite of its warning.
    warned: Option<String>,
    tuning: crate::draw::foot::Tuning,
    /// Which model that is about.
    tuned_for: String,
    /// Where the lines were drawn, for the mouse.
    rows: Vec<(Rect, usize)>,
}

impl Screen {
    fn new(tab: Tab) -> Self {
        Screen {
            tab,
            step: Step::List,
            at: 0,
            top: 0,
            text: String::new(),
            accounts: vec![],
            models: vec![],
            looked: false,
            busy: None,
            said: None,
            moved: false,
            first: false,
            goal: None,
            warned: None,
            tuning: Default::default(),
            tuned_for: String::new(),
            rows: vec![],
        }
    }

    fn account(&self, id: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.id == id)
    }

    fn name(&self, id: &str) -> String {
        self.account(id).map_or(id.into(), |a| a.name.clone())
    }

    fn lines(&self) -> Vec<Line> {
        let query = self.text.trim();
        let mut out = vec![];
        let mut add = |head: &str, mut found: Vec<(usize, Line)>| {
            if found.is_empty() {
                return;
            }
            if !query.is_empty() {
                found.sort_by_key(|f| f.0);
            }
            if !out.is_empty() {
                out.push(Line::Gap);
            }
            out.push(Line::Head(head.into()));
            out.extend(found.into_iter().map(|f| f.1));
        };
        if self.tab == Tab::Accounts {
            for (on, head) in [(true, "Connected"), (false, "Not connected")] {
                let all = self.accounts.iter().enumerate().filter(|a| a.1.on == on);
                let found =
                    all.filter_map(|(i, a)| Some((score(query, &a.name)?.0, Line::Account(i))));
                add(head, found.collect());
            }
            return out;
        }
        let found = |wanted: &dyn Fn(&Model) -> bool, only: Option<usize>| {
            let mut found = vec![];
            for (i, (_, list)) in self.models.iter().enumerate() {
                if only.is_some_and(|o| o != i) {
                    continue;
                }
                for (j, m) in list.iter().enumerate().filter(|m| wanted(m.1)) {
                    let rank = [&m.id, &m.name]
                        .into_iter()
                        .filter_map(|t| score(query, t))
                        .map(|s| s.0)
                        .min();
                    found.extend(rank.map(|r| (r, Line::Model(i, j))));
                }
            }
            found
        };
        add("On this machine", found(&|m| m.local, None));
        add("Free", found(&|m| m.free && !m.local, None));
        for (i, (from, _)) in self.models.iter().enumerate() {
            add(&self.name(from), found(&|m| !m.free && !m.local, Some(i)));
        }
        out
    }

    fn picks(lines: &[Line]) -> impl Iterator<Item = &Line> {
        lines
            .iter()
            .filter(|l| matches!(l, Line::Model(..) | Line::Account(_)))
    }

    fn marked(&self) -> Option<Line> {
        let lines = self.lines();
        Self::picks(&lines).nth(self.at).map(|l| match l {
            Line::Model(i, j) => Line::Model(*i, *j),
            Line::Account(i) => Line::Account(*i),
            _ => Line::Gap,
        })
    }

    fn marked_model(&self) -> Option<&Model> {
        match self.marked()? {
            Line::Model(i, j) => self.models.get(i)?.1.get(j),
            _ => None,
        }
    }

    /// Puts the mark on the best model of an account.
    fn seek(&mut self, id: &str) {
        let lines = self.lines();
        let all: Vec<_> = Self::picks(&lines)
            .map(|l| match l {
                Line::Model(i, j) => self
                    .models
                    .get(*i)
                    .and_then(|(from, list)| Some((from, list.get(*j)?))),
                _ => None,
            })
            .collect();
        let of = |sound: bool| {
            all.iter().position(|m| {
                m.is_some_and(|(from, m)| from == id && (!sound || m.warning.is_none()))
            })
        };
        if let Some(at) = of(true).or_else(|| of(false)) {
            self.at = at;
        }
    }

    fn deeds(&self, id: &str) -> Vec<(Deed, String)> {
        let Some(a) = self.account(id) else {
            return vec![];
        };
        let has = |w| a.ways.contains(&w);
        let mut out = vec![];
        if a.on {
            out.push((Deed::Models, "See its models".into()));
            out.push((Deed::Test, "Test it with one tiny request".into()));
        }
        if has(Way::Login) {
            let again = if a.on {
                "Sign in again with the browser"
            } else {
                "Sign in with the browser"
            };
            out.push((Deed::Login, again.into()));
            out.push((
                Deed::ByLink,
                "Sign in with a browser on another machine".into(),
            ));
        }
        if has(Way::Key) {
            let what = if a.on { "Use another key" } else { "Add a key" };
            out.push((Deed::Key, what.into()));
        }
        if has(Way::Own) {
            out.push((Deed::Own, "Enter an address".into()));
        }
        if has(Way::Local) && a.on {
            out.push((Deed::Pull, "Download a model".into()));
        }
        if a.ours {
            let what = if has(Way::Login) && !has(Way::Key) {
                "Sign out"
            } else {
                "Forget its key"
            };
            out.push((Deed::Forget, what.into()));
        }
        out
    }

    fn go(&mut self, step: Step) {
        self.step = step;
        self.text.clear();
        self.said = None;
        self.warned = None;
    }

    fn show(&mut self, tab: Tab) {
        self.go(Step::List);
        self.tab = tab;
        (self.at, self.top) = (0, 0);
    }

    /// Whether what is typed is a field that must not be read by others.
    fn hidden(&self) -> bool {
        match &self.step {
            Step::Key { key, .. } => key.is_none(),
            Step::Own { address } => address.is_some(),
            _ => false,
        }
    }
}

/// Things from servers can hold anything.
fn cleaned(a: Answer) -> Answer {
    let facts = |all: Vec<(String, String)>| {
        all.iter()
            .map(|(a, b)| (one_line(a), one_line(b)))
            .collect()
    };
    match a {
        Answer::Accounts(all) => Answer::Accounts(
            all.into_iter()
                .map(|a| Account {
                    name: one_line(&a.name),
                    note: one_line(&a.note),
                    facts: facts(a.facts),
                    ..a
                })
                .collect(),
        ),
        Answer::Models { from, list } => Answer::Models {
            from,
            list: list
                .into_iter()
                .map(|m| Model {
                    id: one_line(&m.id),
                    name: one_line(&m.name),
                    about: one_line(&m.about.replace("  ", ", ")),
                    facts: facts(m.facts),
                    warning: m.warning.map(|w| one_line(&w)),
                    ..m
                })
                .collect(),
        },
        Answer::Link { link, help, opened } => Answer::Link {
            link: one_line(&link),
            help: one_line(&help),
            opened,
        },
        Answer::Progress(t) => Answer::Progress(one_line(&t)),
        Answer::Done { text, id } => Answer::Done {
            text: one_line(&text),
            id,
        },
        Answer::Wrong(t) => Answer::Wrong(one_line(&t)),
        Answer::Looked => Answer::Looked,
    }
}

impl App {
    /// Opens the screen. False when the program around us cannot connect anything.
    pub(crate) fn open_connect(&mut self, accounts: bool) -> bool {
        if !self.host.as_ref().is_some_and(|h| h.can_connect()) {
            return false;
        }
        let tab = if accounts { Tab::Accounts } else { Tab::Models };
        self.open_page(Page::Connect(Box::new(Screen::new(tab))));
        self.effects.push(Effect::Connect(Ask::Look));
        true
    }

    /// For somebody who has no model yet.
    pub(crate) fn first_connect(&mut self) {
        if self.open_connect(true)
            && let Some(s) = self.screen()
        {
            s.first = true;
        }
    }

    pub(crate) fn on_connect(&mut self) -> bool {
        matches!(self.page, Some(Page::Connect(_)))
    }

    fn screen(&mut self) -> Option<&mut Screen> {
        match &mut self.page {
            Some(Page::Connect(s)) => Some(s),
            _ => None,
        }
    }

    /// What the program found out or did.
    pub fn connected(&mut self, answer: Answer) {
        let answer = cleaned(answer);
        self.touch();
        let Some(s) = self.screen() else {
            // The screen is closed, but this is still worth knowing.
            match answer {
                Answer::Wrong(why) => self.say(why, Tone::Bad),
                Answer::Done { text, .. } if !text.is_empty() => self.say(text, Tone::Good),
                _ => {}
            }
            return;
        };
        match answer {
            Answer::Accounts(all) => s.accounts = all,
            Answer::Models { from, list } => {
                let marked = s.marked_model().map(|m| m.id.clone());
                match s.models.iter_mut().find(|m| m.0 == from) {
                    Some(old) => old.1 = list,
                    None => s.models.push((from.clone(), list)),
                }
                if s.goal.as_ref() == Some(&from) {
                    s.goal = None;
                    s.seek(&from);
                } else if let Some(id) = marked.filter(|_| s.moved) {
                    // What comes in above must not push the mark to another model.
                    let lines = s.lines();
                    let same =
                        |l: &Line| matches!(l, Line::Model(i, j) if s.models[*i].1[*j].id == id);
                    s.at = Screen::picks(&lines).position(same).unwrap_or(s.at);
                }
            }
            Answer::Looked => {
                s.looked = true;
                s.goal = None;
                // With nothing to choose from, the ways to get something are what helps.
                if s.models.iter().all(|m| m.1.is_empty())
                    && !s.moved
                    && matches!(s.step, Step::List)
                {
                    s.tab = Tab::Accounts;
                } else if s.first && !s.moved && matches!(s.step, Step::List) {
                    // Somebody new who has a model on this machine only has to press enter.
                    s.tab = Tab::Models;
                }
            }
            Answer::Link { link, help, opened } => {
                if let Step::Login {
                    link: l,
                    help: h,
                    opened: o,
                    ..
                } = &mut s.step
                {
                    (*l, *h, *o) = (link, help, opened);
                }
            }
            Answer::Progress(text) => s.busy = Some(text),
            Answer::Done { text, id } => {
                s.busy = None;
                if let Some(id) = id {
                    s.show(Tab::Models);
                    s.seek(&id);
                    s.goal = Some(id);
                }
                s.said = Some((text, Tone::Good));
            }
            Answer::Wrong(why) => {
                s.busy = None;
                if let Step::Login { id, .. } = &s.step {
                    let id = id.clone();
                    s.go(Step::Account { id, at: 0 });
                }
                s.said = Some((why, Tone::Bad));
            }
        }
    }

    pub(crate) fn connect_paste(&mut self, text: &str) {
        self.touch();
        if let Some(s) = self.screen() {
            s.text += &one_line(text.trim());
            (s.at, s.top) = if matches!(s.step, Step::List) {
                (0, 0)
            } else {
                (s.at, s.top)
            };
        }
    }

    pub(crate) fn connect_key(&mut self, key: KeyEvent) {
        self.touch();
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Left if self.connect_tune(-1) => return,
            KeyCode::Right if self.connect_tune(1) => return,
            _ => {}
        }
        let Some(s) = self.screen() else { return };
        s.warned = s.warned.take().filter(|_| key.code == KeyCode::Enter);
        let choosing = matches!(s.step, Step::List | Step::Account { .. });
        match key.code {
            KeyCode::Esc => self.connect_back(),
            KeyCode::Enter => self.connect_enter(),
            KeyCode::Tab | KeyCode::BackTab if matches!(s.step, Step::List) => {
                let other = if s.tab == Tab::Models {
                    Tab::Accounts
                } else {
                    Tab::Models
                };
                s.show(other);
                s.moved = true;
            }
            KeyCode::Up if choosing => self.connect_move(-1),
            KeyCode::Down if choosing => self.connect_move(1),
            KeyCode::PageUp if choosing => self.connect_move(-8),
            KeyCode::PageDown if choosing => self.connect_move(8),
            KeyCode::Char('p') if ctrl && choosing => self.connect_move(-1),
            KeyCode::Char('n') if ctrl && choosing => self.connect_move(1),
            KeyCode::Char('t') if ctrl => {
                if let Some(m) = s.marked_model() {
                    let model = m.id.clone();
                    self.connect_test(model);
                }
            }
            KeyCode::Char('y') if ctrl => {
                if let Step::Login { link, .. } = &s.step
                    && !link.is_empty()
                {
                    let link = link.clone();
                    s.said = Some(("The link is copied".into(), Tone::Good));
                    self.effects.push(Effect::Copy(link));
                }
            }
            KeyCode::Char('u') if ctrl => s.text.clear(),
            KeyCode::Backspace => {
                s.text.pop();
                (s.at, s.top) = if matches!(s.step, Step::List) {
                    (0, 0)
                } else {
                    (s.at, s.top)
                };
            }
            KeyCode::Char(c) if !ctrl && !alt && !matches!(s.step, Step::Account { .. }) => {
                s.text.push(c);
                s.said = None;
                if matches!(s.step, Step::List) {
                    (s.at, s.top, s.moved) = (0, 0, true);
                }
            }
            _ => {}
        }
    }

    /// ← and → in the list of models: how hard the marked one is to think.
    fn connect_tune(&mut self, by: isize) -> bool {
        let host = self.host.clone();
        let Some(s) = self.screen() else { return false };
        if s.tab != Tab::Models || !matches!(s.step, Step::List) {
            return false;
        }
        let Some(id) = s.marked_model().map(|m| m.id.clone()) else {
            return false;
        };
        let n = host.map_or(0, |h| h.efforts(Some(&id)).len());
        if n > 0 {
            s.tuning.effort = s.tuning.effort.min(n).saturating_add_signed(by).min(n);
            s.tuning.tuned = true;
        }
        n > 0
    }

    fn connect_move(&mut self, by: isize) {
        let Some(s) = self.screen() else { return };
        s.said = None;
        if let Step::Account { id, at } = &s.step {
            let (id, at) = (id.clone(), *at);
            let last = s.deeds(&id).len().saturating_sub(1);
            s.step = Step::Account {
                id,
                at: at.saturating_add_signed(by).min(last),
            };
            return;
        }
        let last = Screen::picks(&s.lines()).count().saturating_sub(1);
        s.at = s.at.saturating_add_signed(by).min(last);
        s.moved = true;
    }

    fn connect_back(&mut self) {
        let Some(s) = self.screen() else { return };
        let waits = s.busy.take().is_some() || matches!(s.step, Step::Login { .. });
        let next = match &s.step {
            Step::List if !s.text.is_empty() => Some(Step::List),
            Step::List => None,
            Step::Account { .. } => Some(Step::List),
            Step::Login { id, .. } | Step::Pull { id } => Some(Step::Account {
                id: id.clone(),
                at: 0,
            }),
            Step::Key { .. } | Step::Own { .. } => Some(Step::List),
        };
        match next {
            Some(step) => s.go(step),
            None => self.close_page(),
        }
        if waits {
            self.effects.push(Effect::Connect(Ask::Stop));
        }
    }

    fn connect_test(&mut self, model: String) {
        if let Some(s) = self.screen() {
            s.busy = Some(format!("Asking {model}"));
            s.said = None;
            self.effects.push(Effect::Connect(Ask::Test { model }));
        }
    }

    fn connect_enter(&mut self) {
        let Some(s) = self.screen() else { return };
        let text = s.text.trim().to_string();
        let ask = match &s.step {
            Step::List => return self.connect_pick(),
            Step::Account { id, at } => {
                let (id, at) = (id.clone(), *at);
                let Some((deed, _)) = s.deeds(&id).get(at).cloned() else {
                    return;
                };
                return self.connect_do(id, deed);
            }
            _ if text.is_empty() && !matches!(s.step, Step::Own { address: Some(_) }) => return,
            Step::Key { id, key: None } => {
                let id = id.clone();
                if s.account(&id).is_some_and(|a| a.need.is_some()) {
                    return s.go(Step::Key {
                        id,
                        key: Some(Secret(text)),
                    });
                }
                s.busy = Some("Checking the key".into());
                Ask::Key {
                    id,
                    key: Secret(text),
                    need: None,
                }
            }
            Step::Key { id, key: Some(key) } => {
                let (id, key) = (id.clone(), key.clone());
                s.busy = Some("Checking the key".into());
                s.go(Step::Key {
                    id: id.clone(),
                    key: None,
                });
                Ask::Key {
                    id,
                    key,
                    need: Some(text),
                }
            }
            Step::Login { .. } => Ask::Paste(text),
            Step::Own { address: None } => {
                return s.go(Step::Own {
                    address: Some(text),
                });
            }
            Step::Own {
                address: Some(address),
            } => {
                let address = address.clone();
                s.busy = Some(format!("Asking {address}"));
                s.go(Step::Own { address: None });
                s.text = address.clone();
                Ask::Own {
                    address,
                    key: Secret(text),
                }
            }
            Step::Pull { id } => {
                s.busy = Some(format!("Asking for {text}"));
                Ask::Pull {
                    id: id.clone(),
                    model: text,
                }
            }
        };
        if !matches!(s.step, Step::Own { .. }) {
            s.text.clear();
        }
        s.said = None;
        self.effects.push(Effect::Connect(ask));
    }

    /// Enter in one of the lists.
    fn connect_pick(&mut self) {
        let typed = self
            .screen()
            .map_or(String::new(), |s| s.text.trim().to_string());
        let Some(s) = self.screen() else { return };
        match s.marked() {
            Some(Line::Account(i)) => {
                let a = &s.accounts[i];
                let id = a.id.clone();
                let only = |w| !a.on && a.ways == [w];
                s.step = if only(Way::Key) {
                    Step::Key { id, key: None }
                } else if only(Way::Own) {
                    Step::Own { address: None }
                } else {
                    Step::Account { id, at: 0 }
                };
                s.text.clear();
                s.said = None;
            }
            Some(Line::Model(i, j)) => {
                let m = &s.models[i].1[j];
                let id = m.id.clone();
                if let Some(w) = m.warning.clone().filter(|_| s.warned.as_ref() != Some(&id)) {
                    s.said = Some((
                        format!("It {w}. enter again uses it all the same"),
                        Tone::Bad,
                    ));
                    s.warned = Some(id);
                    return;
                }
                self.use_model(id);
            }
            // A list can be incomplete, and its owner knows better.
            _ if s.tab == Tab::Models && typed.contains('/') => self.use_model(typed),
            _ => {}
        }
    }

    /// From now on, in this session and the next ones. The conversation stays.
    fn use_model(&mut self, model: String) {
        let tuning = self.screen().map(|s| s.tuning).filter(|t| t.tuned);
        self.close_page();
        // First, so that the name leads somewhere when the engine asks.
        self.effects.push(Effect::Connect(Ask::Use {
            model: model.clone(),
        }));
        let levels = self
            .host
            .as_ref()
            .map_or(vec![], |h| h.efforts(Some(&model)));
        let fits = |e: &String| levels.is_empty() || levels.contains(e);
        let effort = match &self.effort {
            _ if let Some(t) = tuning => Some(
                t.effort
                    .checked_sub(1)
                    .and_then(|i| levels.get(i).cloned())
                    .unwrap_or("default".into()),
            ),
            Some(e) if !fits(e) => Some("default".into()),
            _ => None,
        };
        self.wants_model = Some(model.clone());
        self.outbox.push(Command::SetModel {
            model: Some(model),
            effort,
        });
    }

    fn connect_do(&mut self, id: String, deed: Deed) {
        let Some(s) = self.screen() else { return };
        let ask = match deed {
            Deed::Models => {
                s.show(Tab::Models);
                return s.seek(&id);
            }
            Deed::Test => {
                let list = s.models.iter().find(|m| m.0 == id).map(|m| &m.1);
                let first = list.and_then(|l| l.iter().find(|m| m.warning.is_none()).or(l.first()));
                let Some(model) = first.map(|m| m.id.clone()) else {
                    s.said = Some(("Its models are not known yet".into(), Tone::Bad));
                    return;
                };
                return self.connect_test(model);
            }
            Deed::Login | Deed::ByLink => {
                let by_link = deed == Deed::ByLink;
                s.go(Step::Login {
                    id: id.clone(),
                    link: String::new(),
                    help: String::new(),
                    opened: false,
                });
                Ask::Login { id, by_link }
            }
            Deed::Key => return s.go(Step::Key { id, key: None }),
            Deed::Own => return s.go(Step::Own { address: None }),
            Deed::Pull => return s.go(Step::Pull { id }),
            Deed::Forget => {
                s.busy = Some("Taking it out".into());
                s.models.retain(|m| m.0 != id);
                s.step = Step::List;
                Ask::Forget { id }
            }
        };
        self.effects.push(Effect::Connect(ask));
    }

    pub(crate) fn connect_mouse(&mut self, m: MouseEvent) {
        self.touch();
        let (x, y) = (m.column, m.row);
        match m.kind {
            MouseEventKind::ScrollUp => self.connect_move(-3),
            MouseEventKind::ScrollDown => self.connect_move(3),
            MouseEventKind::Down(MouseButton::Left) => {
                let Some(s) = self.screen() else { return };
                let Some(n) = s.rows.iter().find(|r| contains(r.0, x, y)).map(|r| r.1) else {
                    return;
                };
                let same = match &mut s.step {
                    Step::Account { at, .. } => std::mem::replace(at, n) == n,
                    _ => std::mem::replace(&mut s.at, n) == n,
                };
                s.moved = true;
                if same {
                    self.connect_enter();
                }
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------- drawing

fn put_rows(buf: &mut Buffer, area: Rect, rows: &[Row]) -> u16 {
    let mut y = area.y;
    for r in rows {
        let mut x = area.x;
        for s in &r.spans {
            x = put(buf, area, x, y, &s.content, s.style);
        }
        y += 1;
    }
    y.min(area.bottom())
}

/// "Costs  You pay per token", wrapped under itself in up to `most` lines. With air between them where there is room.
fn put_facts(
    app: &App,
    buf: &mut Buffer,
    area: Rect,
    facts: &[(String, String)],
    most: usize,
) -> u16 {
    let t = &app.theme;
    let lead = facts.iter().map(|f| width(&f.0)).max().unwrap_or(0) as u16 + 2;
    let w = area.width.saturating_sub(lead) as usize;
    let facts: Vec<(&str, Vec<Row>)> = facts
        .iter()
        .map(|(what, text)| (what.as_str(), wrap_plain(text, w, t.dim())))
        .collect();
    let high: usize = facts.iter().map(|f| f.1.len().min(most)).sum();
    // One without a name belongs to the one before it.
    let gaps = facts.iter().skip(1).filter(|f| !f.0.is_empty()).count();
    let airy = most == usize::MAX && high + gaps <= area.height as usize;
    let mut y = area.y;
    for (i, (what, rows)) in facts.iter().enumerate() {
        if airy && i > 0 && !what.is_empty() {
            y += 1;
        }
        let left = area.bottom().saturating_sub(y) as usize;
        let n = rows.len().min(most).min(left);
        if n == 0 {
            break;
        }
        put(buf, area, area.x, y, what, t.faint());
        let mut shown = rows[..n].to_vec();
        if n < rows.len() {
            let text = format!("{} {}", rows[n - 1].plain(), rows[n].plain());
            shown[n - 1] = Row::text(fit(&text, w), t.dim());
        }
        let rest = rect(area.x + lead, y, w as u16, left as u16);
        y = put_rows(buf, rest, &shown);
    }
    y
}

/// The ground and the mark of a line that can be chosen, as in every other list.
fn chosen(app: &App, buf: &mut Buffer, page: Rect, y: u16) {
    buf.set_style(
        rect(page.x, y, page.width, 1).intersection(buf.area),
        ratatui::style::Style::new().bg(app.theme.fill),
    );
    let edge = rect(page.x.saturating_sub(2), y, 2, 1);
    put(buf, edge, edge.x, y, "▸", app.theme.hot());
}

/// The field that is being typed into. Returns where the cursor goes.
fn put_field(app: &App, s: &Screen, buf: &mut Buffer, area: Rect, hint: &str) -> Position {
    let t = &app.theme;
    let edge = rect(area.x.saturating_sub(2), area.y, 2, 1);
    put(buf, edge, edge.x, edge.y, "▸", t.hot());
    let line = rect(area.x, area.y, area.width.saturating_sub(1), 1);
    if s.text.is_empty() {
        put(buf, line, line.x, line.y, hint, t.faint());
        return Position::new(line.x, line.y);
    }
    let shown = match s.hidden() {
        // Not even its length, beyond what helps to see that something arrived.
        true => "•".repeat(s.text.chars().count().min(24)),
        false => crate::clean::fit_end(&s.text, line.width as usize),
    };
    let x = put(buf, line, line.x, line.y, &shown, t.text());
    Position::new(x.min(line.right()), line.y)
}

/// Returns where the cursor goes, if there is a field.
pub(crate) fn draw(app: &mut App, buf: &mut Buffer, all: Rect) -> Option<Position> {
    let Some(Page::Connect(mut s)) = app.page.take() else {
        return None;
    };
    s.rows.clear();
    let cursor = paint(app, &mut s, buf, all);
    app.page = Some(Page::Connect(s));
    cursor
}

fn paint(app: &App, s: &mut Screen, buf: &mut Buffer, all: Rect) -> Option<Position> {
    let t = app.theme;
    let w = all.width.saturating_sub(4).min(110);
    let top = all.y + (all.height >= 16) as u16;
    let page = rect(all.x + 2, top, w, all.bottom().saturating_sub(top + 2));
    let foot = rect(all.x + 2, all.bottom() - 1, all.width - 4, 1);

    // What is going on or went wrong stands above the keys.
    let said = match (&s.said, &s.busy) {
        (_, Some(b)) => wrap_plain(&format!("{b}…"), w as usize, t.hot()),
        (Some((text, tone)), None) => {
            let style = match tone {
                Tone::Bad => t.text().fg(t.gone),
                Tone::Good => t.hot(),
                Tone::Plain => t.dim(),
            };
            wrap_plain(text, w as usize, style)
        }
        (None, None) => vec![],
    };
    let tall = (said.len() as u16).min(page.height / 3);
    put_rows(buf, rect(page.x, page.bottom() - tall, w, tall), &said);
    let page = rect(
        page.x,
        page.y,
        w,
        page.height.saturating_sub(tall + (tall > 0) as u16),
    );

    let (cursor, keys): (_, &[(&str, &str)]) = match &s.step {
        Step::List => {
            let cursor = paint_list(app, s, buf, page);
            let keys: &[_] = match s.tab {
                Tab::Models => &[
                    ("enter", "use it"),
                    ("ctrl+t", "test"),
                    ("tab", "accounts"),
                    ("esc", "back"),
                ],
                Tab::Accounts => &[("enter", "open"), ("tab", "models"), ("esc", "back")],
            };
            (Some(cursor), keys)
        }
        Step::Account { id, at } => {
            let (id, at) = (id.clone(), *at);
            paint_account(app, s, &id, at, buf, page);
            (None, &[("enter", "do it"), ("esc", "back")])
        }
        _ => (
            paint_step(app, s, buf, page),
            match s.step {
                Step::Login { .. } => &[
                    ("ctrl+y", "copy the link"),
                    ("enter", "send what you pasted"),
                    ("esc", "stop"),
                ],
                _ => &[("enter", "go on"), ("esc", "back")],
            },
        ),
    };
    let mut x = foot.x;
    for (k, what) in keys {
        x = put(buf, foot, x, foot.y, k, t.dim());
        x = put(buf, foot, x + 1, foot.y, what, t.faint()) + 3;
    }
    cursor
}

fn paint_list(app: &App, s: &mut Screen, buf: &mut Buffer, page: Rect) -> Position {
    let t = app.theme;
    let mut x = page.x;
    for (tab, name) in [(Tab::Models, "Models"), (Tab::Accounts, "Accounts")] {
        let style = if s.tab == tab { t.strong() } else { t.faint() };
        x = put(buf, page, x, page.y, name, style) + 3;
    }
    if !s.looked {
        put_right(buf, page, page.y, "looking around", t.faint());
    } else if s.first {
        put_right(
            buf,
            page,
            page.y,
            "Welcome. Where should the model come from?",
            t.hot(),
        );
    }
    let field = rect(page.x, page.y + 2, page.width, 1);
    let cursor = put_field(app, s, buf, field, "Type to search");

    // Below the list: what is worth knowing about the marked line.
    let below = match page.height {
        0..14 => 0,
        14..20 => 3,
        // Two lines for each of two facts, which is what every account has.
        _ if s.tab == Tab::Accounts => 6,
        // The bars, a free line and the facts.
        26.. => 11,
        _ => 8,
    };
    let list = rect(
        page.x,
        page.y + 4,
        page.width,
        page.height.saturating_sub(4 + below),
    );
    let lines = s.lines();
    if lines.is_empty() {
        let text = match (s.tab, s.text.trim().is_empty()) {
            (_, false) if s.tab == Tab::Models && s.text.contains('/') => {
                "Not in the lists. enter uses this name all the same."
            }
            (_, false) => "Nothing has that in its name.",
            (Tab::Models, _) if s.goal.is_some() => "Asking for its models",
            (Tab::Models, _) if s.looked => {
                "Nothing is connected yet. tab shows the ways, also free ones."
            }
            _ => "",
        };
        put(buf, list, list.x, list.y, text, t.dim());
        return cursor;
    }
    let picks = Screen::picks(&lines).count();
    s.at = s.at.min(picks.saturating_sub(1));
    let mut n = 0;
    let mut at_line = 0;
    let numbers: Vec<Option<usize>> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            matches!(l, Line::Model(..) | Line::Account(_)).then(|| {
                if n == s.at {
                    at_line = i;
                }
                n += 1;
                n - 1
            })
        })
        .collect();
    let height = list.height as usize;
    if height == 0 {
        return cursor;
    }
    // The heading of the first line comes into view with it.
    let wanted = if s.at == 0 { 0 } else { at_line };
    s.top = s
        .top
        .min(wanted)
        .max((at_line + 1).saturating_sub(height))
        .min(lines.len().saturating_sub(height));
    for (i, line) in lines.iter().enumerate().skip(s.top).take(height) {
        let y = list.y + (i - s.top) as u16;
        let here = numbers[i] == Some(s.at);
        let (name, about, on) = match line {
            Line::Gap => continue,
            Line::Head(text) => {
                put(buf, list, list.x, y, text, t.faint());
                continue;
            }
            Line::Model(i, j) => {
                let m = &s.models[*i].1[*j];
                let used = app.asked_model.as_ref().map_or(m.used, |a| *a == m.id);
                (&m.name, &m.about, used.then_some("in use"))
            }
            Line::Account(i) => (&s.accounts[*i].name, &s.accounts[*i].note, None),
        };
        if here {
            chosen(app, buf, page, y);
        }
        let half = (list.width as usize * 11 / 20).max(20);
        let x = put(
            buf,
            list,
            list.x,
            y,
            &fit(name, half),
            if here { t.strong() } else { t.text() },
        );
        if let Some(on) = on {
            put(buf, list, x + 2, y, on, t.hot());
        }
        let start = if s.tab == Tab::Accounts {
            list.x + 24
        } else {
            x + 2 + on.map_or(0, |o| o.len() as u16 + 2)
        };
        let room = list.right().saturating_sub(start) as usize;
        match s.tab {
            Tab::Accounts => drop(put(buf, list, start, y, &fit(about, room), t.dim())),
            Tab::Models => drop(put_right(buf, list, y, &fit(about, room), t.dim())),
        }
        s.rows
            .push((rect(page.x, y, page.width, 1), numbers[i].unwrap_or(0)));
    }
    let more = numbers.iter().skip(s.top + height).flatten().count();
    // Only where a line stays free between this and what follows.
    let airy = below > 4;
    if more > 0 && airy {
        let foot = rect(list.x, list.bottom(), list.width, 1);
        put(
            buf,
            foot,
            foot.x,
            foot.y,
            &format!("{more} more"),
            t.faint(),
        );
    }
    if below > 0 {
        let gap = 1 + airy as u16;
        let area = rect(list.x, list.bottom() + gap, list.width, below - gap);
        let marked = s
            .marked_model()
            .map(|m| (m.id.clone(), m.about.clone(), m.used));
        let area = match marked.filter(|_| s.tab == Tab::Models && below > 8) {
            Some((id, about, used)) => {
                if s.tuned_for != id {
                    let used = app.asked_model.as_ref().map_or(used, |a| *a == id);
                    if !s.tuning.tuned {
                        s.tuning.effort = crate::draw::foot::level_of(app, &id, used);
                    }
                    s.tuned_for.clone_from(&id);
                }
                crate::draw::foot::model(app, buf, area, (&id, &about), &mut s.tuning);
                rect(
                    area.x,
                    area.y + 3,
                    area.width,
                    area.height.saturating_sub(3),
                )
            }
            None => area,
        };
        let facts = match s.marked() {
            Some(Line::Model(i, j)) => {
                let m = &s.models[i].1[j];
                let warning = m
                    .warning
                    .iter()
                    .map(|w| ("Mind".to_string(), format!("It {w}.")));
                warning.chain(m.facts.clone()).collect()
            }
            // The two that decide. The page behind it has them all.
            Some(Line::Account(i)) => {
                let all = s.accounts[i].facts.iter();
                all.filter(|f| matches!(f.0.as_str(), "Costs" | "Content"))
                    .cloned()
                    .collect()
            }
            _ => vec![],
        };
        let most = (area.height as usize / facts.len().max(1)).max(1);
        put_facts(app, buf, area, &facts, most);
    }
    cursor
}

fn paint_account(app: &App, s: &mut Screen, id: &str, at: usize, buf: &mut Buffer, page: Rect) {
    let t = app.theme;
    let Some(a) = s.account(id).cloned() else {
        return;
    };
    let x = put(buf, page, page.x, page.y, &a.name, t.strong());
    put(
        buf,
        page,
        x + 3,
        page.y,
        &fit(&a.note, (page.right().saturating_sub(x + 3)) as usize),
        t.dim(),
    );
    let mut y = page.y + 2;
    let deeds = s.deeds(id);
    if deeds.is_empty() {
        put(
            buf,
            page,
            page.x,
            y,
            "It does not answer on this machine. Start it, and come back.",
            t.dim(),
        );
        y += 1;
    }
    for (i, (_, text)) in deeds.iter().enumerate() {
        if i == at {
            chosen(app, buf, page, y);
        }
        put(
            buf,
            page,
            page.x,
            y,
            text,
            if i == at { t.strong() } else { t.text() },
        );
        s.rows.push((rect(page.x, y, page.width, 1), i));
        y += 1;
    }
    let left = rect(
        page.x,
        y + 1,
        page.width,
        page.bottom().saturating_sub(y + 1),
    );
    put_facts(app, buf, left, &a.facts, usize::MAX);
}

/// The steps with a field to fill in.
fn paint_step(app: &App, s: &Screen, buf: &mut Buffer, page: Rect) -> Option<Position> {
    let t = app.theme;
    let w = page.width as usize;
    let mut y = page.y;
    let say = |buf: &mut Buffer, y: &mut u16, text: &str, style| {
        let area = rect(page.x, *y, page.width, page.bottom().saturating_sub(*y));
        *y = put_rows(buf, area, &wrap_plain(text, w, style));
    };
    let (hint, facts) = match &s.step {
        Step::Key { id, key } => {
            let a = s.account(id)?;
            let need = a.need.as_deref().unwrap_or_default();
            match key {
                None => say(buf, &mut y, &format!("Key for {}", a.name), t.strong()),
                Some(_) => say(buf, &mut y, &format!("{need} for {}", a.name), t.strong()),
            }
            y += 1;
            if key.is_none() && !a.page.is_empty() {
                say(
                    buf,
                    &mut y,
                    &format!("You make one at {}", a.page),
                    t.text(),
                );
                y += 1;
            }
            let hint = if key.is_none() {
                "Paste it here. It does not show"
            } else {
                "Type or paste it here"
            };
            (hint, a.facts.clone())
        }
        Step::Login {
            id,
            link,
            help,
            opened,
        } => {
            say(
                buf,
                &mut y,
                &format!("Sign in with {}", s.name(id)),
                t.strong(),
            );
            y += 1;
            if link.is_empty() {
                say(buf, &mut y, "Preparing the page", t.dim());
                return None;
            }
            let first = match opened {
                true => {
                    "Your browser opens the page. Come back here when it says that you are signed in. If nothing opened, this is the link:"
                }
                false => "Open this link in a browser:",
            };
            say(buf, &mut y, first, t.text());
            y += 1;
            // In one piece from edge to edge, so that a terminal knows it as one link.
            say(buf, &mut y, link, t.hot());
            y += 1;
            say(buf, &mut y, help, t.dim());
            y += 1;
            (
                "Paste a code or an address here, if you were given one",
                vec![],
            )
        }
        Step::Own { address } => {
            say(buf, &mut y, "Your own server", t.strong());
            y += 1;
            let (text, hint) = match address {
                None => (
                    "Its address. It has to speak the format of OpenAI, as most do.",
                    "localhost:8000 or https://models.example.com/v1",
                ),
                Some(_) => (
                    "Its key. Enter alone if it needs none.",
                    "Paste it here. It does not show",
                ),
            };
            say(buf, &mut y, text, t.text());
            y += 1;
            (hint, vec![])
        }
        Step::Pull { id } => {
            say(
                buf,
                &mut y,
                &format!("Download a model with {}", s.name(id)),
                t.strong(),
            );
            y += 1;
            say(
                buf,
                &mut y,
                "These are gigabytes. You find names at https://ollama.com/search?c=tools",
                t.text(),
            );
            y += 1;
            ("Its name, as it is written there", vec![])
        }
        Step::List | Step::Account { .. } => return None,
    };
    let field = rect(
        page.x,
        y,
        page.width,
        page.bottom().saturating_sub(y).min(1),
    );
    let cursor = put_field(app, s, buf, field, hint);
    let left = rect(
        page.x,
        y + 2,
        page.width,
        page.bottom().saturating_sub(y + 2),
    );
    put_facts(app, buf, left, &facts, usize::MAX);
    Some(cursor)
}
