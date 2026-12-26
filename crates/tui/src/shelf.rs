//! `/plugins` and `/mcp`: one screen for what is installed, what can be added, and exactly what each thing brings before
//! it is switched on. It knows neither plugins nor servers; the program around it says what there is, in [`Answer`]s, and
//! gets an [`Ask`] for whatever the user wants done.

use crate::{
    app::{App, Effect, Page, Tone},
    clean::{clean, fit, one_line, visible, width},
    connect::Secret,
    draw::{contains, put, put_right, rect},
    popup::score,
    row::{Row, chop, spans, wrap, wrap_plain},
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
    style::Style,
};
use rw_core::Command;
use std::{sync::Arc, time::Duration};

/// Prose is never wider than this.
const COLUMN: u16 = 100;
/// A key pressed so soon after a page appeared was meant for something else.
const ARM: Duration = Duration::from_millis(400);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Kind {
    #[default]
    Plugins,
    Servers,
}

/// What the user wants done. Each gets its `Answer`s later; nothing here waits.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// What is installed. Answered at once, and again when more is known.
    List(Kind),
    /// Look elsewhere: in the marketplaces, or in the registry of servers.
    Find { kind: Kind, words: String },
    /// Servers in the settings of other agents.
    Import,
    /// What was typed: a folder, an address or a command. Answered with a `Sheet`; nothing is installed yet.
    Add { kind: Kind, text: String },
    /// One of the `deeds` of an `Item`.
    Do {
        kind: Kind,
        id: String,
        deed: String,
    },
    /// A button of the `Sheet` that is shown, with everything that was marked and filled in.
    Press {
        button: String,
        marked: Vec<String>,
        fields: Vec<(String, Secret)>,
    },
    /// Stop what is going on, such as a download or a login.
    Stop,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    /// Instead of what was there before.
    Items(Kind, Vec<Item>),
    Found(Kind, Vec<Item>),
    Sheet(Box<Sheet>),
    /// The page to sign in at, and who asks for the password there.
    Link {
        link: String,
        service: String,
        opened: bool,
    },
    Progress(String),
    /// It worked. `reload`: the engine has to read the files again.
    Done {
        text: String,
        reload: bool,
    },
    Wrong(String),
}

pub type Tell = Arc<dyn Fn(Answer) + Send + Sync>;

/// One line of a list, and what can be done with it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub id: String,
    pub name: String,
    /// In a few words: "on", "ready, 4 tools", "wants you to sign in".
    pub state: String,
    pub tone: Mood,
    pub about: String,
    /// Shown when it is opened.
    pub facts: Vec<String>,
    /// Name for `Ask::Do`, and what it says. The first is what enter does.
    pub deeds: Vec<(String, String)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mood {
    #[default]
    Quiet,
    Good,
    /// It wants something of the user.
    Wants,
    Bad,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Look {
    #[default]
    Plain,
    Head,
    Quiet,
    /// Shown to the last character, with hidden ones spelled out.
    Exact,
    Warn,
}

/// What something brings, before it is switched on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sheet {
    pub title: String,
    pub text: Vec<(Look, String)>,
    /// Things that run or are contacted, each with a yes of its own.
    pub marks: Vec<Mark>,
    pub after: Vec<(Look, String)>,
    pub fields: Vec<Field>,
    /// Name for `Ask::Press`, and what it says.
    pub buttons: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mark {
    pub id: String,
    pub title: String,
    pub text: Vec<(Look, String)>,
    pub on: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Field {
    pub key: String,
    pub title: String,
    pub about: String,
    pub secret: bool,
    pub value: Secret,
    /// There is one already, which stays when nothing is typed.
    pub kept: bool,
}

enum Step {
    List,
    Item {
        id: String,
        found: bool,
        at: usize,
    },
    /// `at` counts the marks, then the fields, then the buttons. `seen` is how far the user has come from the top.
    Sheet {
        sheet: Box<Sheet>,
        at: usize,
        seen: usize,
        since: Duration,
    },
    Login {
        link: String,
        service: String,
        opened: bool,
    },
}

enum Line {
    Gap,
    Head(String),
    Item(usize, bool),
    Add,
    Find,
    Import,
}

pub struct Screen {
    kind: Kind,
    step: Step,
    text: String,
    at: usize,
    top: usize,
    items: Vec<(Kind, Item)>,
    found: Vec<(Kind, Item)>,
    /// For which kinds the list has arrived.
    known: Vec<Kind>,
    busy: Option<String>,
    said: Option<(String, Tone)>,
    /// Where lines were drawn, for the mouse.
    rows: Vec<(Rect, usize)>,
    /// How many rows of a page are below what is shown.
    below: usize,
    /// The mark has moved, so it has to come into view.
    follow: bool,
}

impl Screen {
    fn new(kind: Kind) -> Self {
        Screen {
            kind,
            step: Step::List,
            text: String::new(),
            at: 0,
            top: 0,
            items: vec![],
            found: vec![],
            known: vec![],
            busy: None,
            said: None,
            rows: vec![],
            below: 0,
            follow: false,
        }
    }

    fn lines(&self) -> Vec<Line> {
        let query = self.text.trim();
        let fits = |i: &Item| {
            score(query, &i.name).is_some_and(|s| s.0 < 1000)
                || score(query, &i.about).is_some_and(|s| s.0 < 1000)
        };
        let mine = |(n, (k, i)): (usize, &(Kind, Item))| {
            (*k == self.kind && fits(i)).then_some(Line::Item(n, false))
        };
        let mut out: Vec<Line> = self.items.iter().enumerate().filter_map(mine).collect();
        let found =
            |(n, (k, _)): (usize, &(Kind, Item))| (*k == self.kind).then_some(Line::Item(n, true));
        let found: Vec<Line> = self.found.iter().enumerate().filter_map(found).collect();
        if !found.is_empty() {
            out.push(Line::Gap);
            out.push(Line::Head("Found, not installed".into()));
            out.extend(found);
        }
        let more = match (query.is_empty(), self.kind) {
            (true, Kind::Plugins) => vec![Line::Find],
            (true, Kind::Servers) => vec![Line::Import],
            (false, _) => vec![Line::Add, Line::Find],
        };
        if !out.is_empty() {
            out.push(Line::Gap);
        }
        out.extend(more);
        out
    }

    fn picks(lines: &[Line]) -> impl Iterator<Item = &Line> {
        lines
            .iter()
            .filter(|l| !matches!(l, Line::Gap | Line::Head(_)))
    }

    fn item(&self, id: &str, found: bool) -> Option<&Item> {
        let list = if found { &self.found } else { &self.items };
        list.iter()
            .find(|(k, i)| *k == self.kind && i.id == id)
            .map(|i| &i.1)
    }

    fn go(&mut self, step: Step) {
        (self.step, self.top, self.said, self.follow) = (step, 0, None, false);
    }

    /// How many lines can be chosen on the page that is open.
    fn choices(&self) -> usize {
        match &self.step {
            Step::List => Screen::picks(&self.lines()).count(),
            Step::Item { id, found, .. } => self.item(id, *found).map_or(0, |i| i.deeds.len()),
            Step::Sheet { sheet, .. } => {
                sheet.marks.len() + sheet.fields.len() + sheet.buttons.len()
            }
            Step::Login { .. } => 0,
        }
    }

    fn place(&mut self) -> &mut usize {
        match &mut self.step {
            Step::Item { at, .. } | Step::Sheet { at, .. } => at,
            _ => &mut self.at,
        }
    }
}

impl App {
    /// Opens the screen. False when the program around us has nothing to show there.
    pub(crate) fn open_shelf(&mut self, kind: Kind) -> bool {
        if !self.host.as_ref().is_some_and(|h| h.has_shelf()) {
            return false;
        }
        self.open_page(Page::Shelf(Box::new(Screen::new(kind))));
        self.effects.push(Effect::Shelf(Ask::List(kind)));
        true
    }

    pub(crate) fn on_shelf(&self) -> bool {
        matches!(self.page, Some(Page::Shelf(_)))
    }

    fn shelf(&mut self) -> Option<&mut Screen> {
        match &mut self.page {
            Some(Page::Shelf(s)) => Some(s),
            _ => None,
        }
    }

    /// What the program found out or did.
    pub fn shelved(&mut self, answer: Answer) {
        self.touch();
        let now = self.now;
        if matches!(answer, Answer::Done { reload: true, .. }) {
            let at = self.anchor();
            self.outbox.push(Command::Action {
                at,
                name: "reload".into(),
                args: String::new(),
            });
        }
        let Some(s) = self.shelf() else {
            // The screen is closed, but this is still worth knowing.
            match answer {
                Answer::Wrong(why) => self.say(one_line(&why), Tone::Bad),
                Answer::Done { text, .. } if !text.is_empty() => {
                    self.say(one_line(&text), Tone::Good)
                }
                _ => {}
            }
            return;
        };
        match answer {
            Answer::Items(kind, list) => {
                s.items.retain(|i| i.0 != kind);
                s.items.extend(list.into_iter().map(|i| (kind, i)));
                if !s.known.contains(&kind) {
                    s.known.push(kind);
                }
                // What is open may be gone.
                if let Step::Item {
                    id, found: false, ..
                } = &s.step
                    && s.item(&id.clone(), false).is_none()
                {
                    s.go(Step::List);
                }
            }
            Answer::Found(kind, list) => {
                s.busy = None;
                if list.is_empty() {
                    s.said = Some(("Nothing was found".into(), Tone::Plain));
                }
                s.found.retain(|i| i.0 != kind);
                s.found.extend(list.into_iter().map(|i| (kind, i)));
                (s.text, s.top) = (String::new(), 0);
                let first = |l: &Line| matches!(l, Line::Item(_, true));
                s.at = Screen::picks(&s.lines()).position(first).unwrap_or(0);
            }
            Answer::Sheet(sheet) => {
                s.busy = None;
                s.go(Step::Sheet {
                    sheet,
                    at: 0,
                    seen: 0,
                    since: now,
                });
            }
            Answer::Link {
                link,
                service,
                opened,
            } => {
                s.busy = None;
                s.go(Step::Login {
                    link,
                    service: one_line(&service),
                    opened,
                });
            }
            Answer::Progress(text) => s.busy = Some(one_line(&text)),
            Answer::Done { text, .. } => {
                s.busy = None;
                s.found.clear();
                s.text.clear();
                s.go(Step::List);
                s.said = Some((one_line(&text), Tone::Good));
            }
            Answer::Wrong(why) => {
                s.busy = None;
                if matches!(s.step, Step::Login { .. }) {
                    s.go(Step::List);
                }
                s.said = Some((clean(&why), Tone::Bad));
            }
        }
    }

    pub(crate) fn shelf_paste(&mut self, text: &str) {
        self.touch();
        let Some(s) = self.shelf() else { return };
        let text = one_line(text.trim());
        match &mut s.step {
            Step::List => {
                s.text += &text;
                (s.at, s.top) = (0, 0);
            }
            Step::Sheet { sheet, at, .. } => {
                if let Some(f) = at
                    .checked_sub(sheet.marks.len())
                    .and_then(|i| sheet.fields.get_mut(i))
                {
                    f.value.0 += &text;
                }
            }
            _ => {}
        }
    }

    pub(crate) fn shelf_key(&mut self, key: KeyEvent) {
        self.touch();
        let now = self.now;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let Some(s) = self.shelf() else { return };
        let page = 8;
        match key.code {
            KeyCode::Esc => self.shelf_back(),
            KeyCode::Enter => self.shelf_enter(now),
            KeyCode::Tab | KeyCode::BackTab if matches!(s.step, Step::List) => {
                let kind = if s.kind == Kind::Plugins {
                    Kind::Servers
                } else {
                    Kind::Plugins
                };
                (s.kind, s.at, s.top, s.said) = (kind, 0, 0, None);
                if !s.known.contains(&kind) {
                    self.effects.push(Effect::Shelf(Ask::List(kind)));
                }
            }
            KeyCode::Up => s.step_by(-1),
            KeyCode::Down | KeyCode::Tab => s.step_by(1),
            KeyCode::BackTab => s.step_by(-1),
            KeyCode::PageUp if matches!(s.step, Step::Sheet { .. }) => {
                s.top = s.top.saturating_sub(page)
            }
            KeyCode::PageDown if matches!(s.step, Step::Sheet { .. }) => s.top += s.below.min(page),
            KeyCode::PageUp => s.step_by(-(page as isize)),
            KeyCode::PageDown => s.step_by(page as isize),
            KeyCode::Char('y') if ctrl => {
                if let Step::Login { link, .. } = &s.step {
                    let link = link.clone();
                    s.said = Some(("The link is copied".into(), Tone::Good));
                    self.effects.push(Effect::Copy(link));
                }
            }
            KeyCode::Char('u') if ctrl => s.edit(|t| t.clear()),
            KeyCode::Backspace => s.edit(|t| {
                t.pop();
            }),
            KeyCode::Char(' ') if s.toggle() => {}
            KeyCode::Char(c) if !ctrl && !alt => s.edit(|t| t.push(c)),
            _ => {}
        }
    }

    fn shelf_back(&mut self) {
        let Some(s) = self.shelf() else { return };
        // The first thing esc ends is what is under way.
        let waits = s.busy.take().is_some() || matches!(s.step, Step::Login { .. });
        let list = matches!(s.step, Step::List);
        if !list {
            s.go(Step::List);
        } else if !waits && !s.text.is_empty() {
            (s.at, s.top) = (0, 0);
            s.text.clear();
        } else if !waits {
            return self.close_page();
        }
        if waits {
            self.effects.push(Effect::Shelf(Ask::Stop));
        }
    }

    fn shelf_ask(&mut self, busy: &str, ask: Ask) {
        if let Some(s) = self.shelf() {
            (s.busy, s.said) = (Some(busy.into()), None);
        }
        self.effects.push(Effect::Shelf(ask));
    }

    fn shelf_enter(&mut self, now: Duration) {
        let Some(s) = self.shelf() else { return };
        if s.busy.is_some() {
            return;
        }
        let kind = s.kind;
        match &mut s.step {
            Step::List => {
                let lines = s.lines();
                let text = s.text.trim().to_string();
                match Screen::picks(&lines).nth(s.at) {
                    Some(Line::Item(n, found)) => {
                        let list = if *found { &s.found } else { &s.items };
                        let id = list[*n].1.id.clone();
                        let found = *found;
                        s.go(Step::Item { id, found, at: 0 });
                    }
                    Some(Line::Add) => self.shelf_ask("Looking at it", Ask::Add { kind, text }),
                    Some(Line::Find) => {
                        self.shelf_ask("Searching", Ask::Find { kind, words: text })
                    }
                    Some(Line::Import) => {
                        self.shelf_ask("Looking at the settings of other agents", Ask::Import)
                    }
                    _ => {}
                }
            }
            Step::Item { id, found, at } => {
                let (id, found, at) = (id.clone(), *found, *at);
                let deed = s.item(&id, found).and_then(|i| i.deeds.get(at)).cloned();
                if let Some((deed, what)) = deed {
                    self.shelf_ask(&what, Ask::Do { kind, id, deed });
                }
            }
            Step::Sheet {
                sheet,
                at,
                seen,
                since,
            } => {
                let first = sheet.marks.len() + sheet.fields.len();
                if *at < first {
                    if !s.toggle() {
                        s.step_by(1);
                    }
                    return;
                }
                // Nobody agrees to something they were not shown to the end, nor by a key meant for what was there before.
                if now < *since + ARM {
                    return;
                }
                if *seen != usize::MAX {
                    s.top = *seen;
                    s.said = Some(("There is more to read first".into(), Tone::Plain));
                    return;
                }
                let Some((button, what)) = sheet.buttons.get(*at - first).cloned() else {
                    return;
                };
                let marked = sheet
                    .marks
                    .iter()
                    .filter(|m| m.on)
                    .map(|m| m.id.clone())
                    .collect();
                let fields = sheet
                    .fields
                    .iter()
                    .map(|f| (f.key.clone(), f.value.clone()))
                    .collect();
                self.shelf_ask(
                    &what,
                    Ask::Press {
                        button,
                        marked,
                        fields,
                    },
                );
            }
            Step::Login { .. } => {}
        }
    }

    pub(crate) fn shelf_mouse(&mut self, m: MouseEvent) {
        self.touch();
        let now = self.now;
        let Some(s) = self.shelf() else { return };
        let sheet = matches!(s.step, Step::Sheet { .. });
        match m.kind {
            MouseEventKind::ScrollUp if sheet => s.top = s.top.saturating_sub(3),
            MouseEventKind::ScrollDown if sheet => s.top += s.below.min(3),
            MouseEventKind::ScrollUp => s.step_by(-1),
            MouseEventKind::ScrollDown => s.step_by(1),
            MouseEventKind::Down(MouseButton::Left) => {
                let hit = s
                    .rows
                    .iter()
                    .find(|(r, _)| contains(*r, m.column, m.row))
                    .map(|r| r.1);
                if let Some(n) = hit {
                    // A click on what is marked already, or on a box, does it.
                    let again = *s.place() == n;
                    *s.place() = n;
                    if again || !s.toggle() && !sheet {
                        self.shelf_enter(now);
                    }
                }
            }
            _ => {}
        }
    }
}

impl Screen {
    fn step_by(&mut self, by: isize) {
        let last = self.choices().saturating_sub(1);
        // A long page is read before the mark moves on from its last line in view.
        if matches!(self.step, Step::Sheet { .. }) && self.choices() == 0 {
            self.top = self
                .top
                .saturating_add_signed(by)
                .min(self.top + self.below);
            return;
        }
        let at = self.place();
        *at = at.saturating_add_signed(by).min(last);
        self.follow = true;
    }

    /// The box under the mark. False when there is none.
    fn toggle(&mut self) -> bool {
        let Step::Sheet { sheet, at, .. } = &mut self.step else {
            return false;
        };
        if *at < sheet.marks.len() && !self.rows.iter().any(|r| r.1 == *at) {
            // Not in view: that comes first.
            self.follow = true;
            return true;
        }
        match sheet.marks.get_mut(*at) {
            Some(m) => m.on = !m.on,
            None => return false,
        }
        true
    }

    fn edit(&mut self, change: impl FnOnce(&mut String)) {
        match &mut self.step {
            Step::List => {
                change(&mut self.text);
                (self.at, self.top, self.said) = (0, 0, None);
            }
            Step::Sheet { sheet, at, .. } => {
                if let Some(f) = at
                    .checked_sub(sheet.marks.len())
                    .and_then(|i| sheet.fields.get_mut(i))
                {
                    change(&mut f.value.0);
                }
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------- drawing

pub(crate) fn draw(app: &mut App, buf: &mut Buffer, all: Rect) -> Option<Position> {
    let Some(Page::Shelf(mut s)) = app.page.take() else {
        return None;
    };
    let cursor = paint(app, &mut s, buf, all);
    app.page = Some(Page::Shelf(s));
    cursor
}

fn paint(app: &App, s: &mut Screen, buf: &mut Buffer, all: Rect) -> Option<Position> {
    let t = &app.theme;
    s.rows.clear();
    s.below = 0;
    let top = (all.height >= 16) as u16;
    let area = rect(
        all.x + 2,
        all.y + top,
        all.width.saturating_sub(4),
        all.height.saturating_sub(top + 1),
    );
    // The tabs.
    let mut x = area.x;
    for (kind, name) in [(Kind::Plugins, "Plugins"), (Kind::Servers, "MCP servers")] {
        let style = if kind == s.kind {
            t.strong()
        } else {
            t.faint()
        };
        x = put(buf, area, x, area.y, name, style) + 3;
    }
    let foot = rect(area.x, all.bottom().saturating_sub(1), area.width, 1);
    let keys: &[(&str, &str)] = match &s.step {
        _ if s.busy.is_some() => &[("esc", "stop")],
        Step::List => match s.kind {
            Kind::Plugins => &[("enter", "open"), ("tab", "MCP servers"), ("esc", "back")],
            Kind::Servers => &[("enter", "open"), ("tab", "plugins"), ("esc", "back")],
        },
        Step::Item { .. } => &[("enter", "do it"), ("esc", "back")],
        Step::Sheet { .. } => &[
            ("space", "mark"),
            ("↑ ↓", "move"),
            ("page down", "read on"),
            ("esc", "do nothing"),
        ],
        Step::Login { .. } => &[("ctrl+y", "copy the link"), ("esc", "give up")],
    };
    let mut x = foot.x;
    for (key, what) in keys {
        x = put(buf, foot, x, foot.y, key, t.dim());
        x = put(buf, foot, x + 1, foot.y, what, t.faint()) + 3;
    }
    // What is going on, or how it went, right above the keys.
    let mut page = rect(
        area.x,
        area.y + 2,
        area.width.min(110),
        foot.y.saturating_sub(area.y + 3),
    );
    let note = match (&s.busy, &s.said) {
        (Some(b), _) => Some((b.clone(), t.dim())),
        (_, Some((text, tone))) => Some((
            text.clone(),
            match tone {
                Tone::Good => t.hot(),
                Tone::Bad => Style::new().fg(t.gone),
                Tone::Plain => t.dim(),
            },
        )),
        _ => None,
    };
    if let Some((text, style)) = note {
        let rows = wrap_plain(&text, page.width.min(COLUMN) as usize, style);
        let n = (rows.len() as u16).min(page.height / 2).min(6);
        page.height = page.height.saturating_sub(n + 1);
        for (i, r) in rows.iter().take(n as usize).enumerate() {
            row(
                buf,
                foot.union(area),
                area.x,
                page.bottom() + 1 + i as u16,
                r,
            );
        }
    }
    match &s.step {
        Step::List => return Some(list(app, s, buf, page)),
        Step::Item { id, found, at } => {
            let item = s.item(id, *found).cloned();
            let at = *at;
            if let Some(item) = item {
                one(app, s, &item, at, buf, page);
            }
        }
        Step::Sheet { .. } => return sheet(app, s, buf, page),
        Step::Login {
            link,
            service,
            opened,
        } => {
            let first = match opened {
                true => format!(
                    "Your browser shows the page of {service}. Agree there, then come back."
                ),
                false => format!(
                    "Open this page in a browser on this computer. It belongs to {service}."
                ),
            };
            let w = page.width.min(COLUMN) as usize;
            let mut rows = wrap_plain(&first, w, t.text());
            rows.push(Row::default());
            rows.extend(
                chop(&crate::row::styled(&one_line(link), t.hot()), w)
                    .iter()
                    .map(|l| Row::new(spans(l))),
            );
            rows.push(Row::default());
            rows.extend(wrap_plain(
                "Rewind never sees your password. It keeps the login where it keeps your keys.",
                w,
                t.dim(),
            ));
            for (i, r) in rows.iter().enumerate().take(page.height as usize) {
                row(buf, page, page.x, page.y + i as u16, r);
            }
        }
    }
    None
}

fn row(buf: &mut Buffer, area: Rect, x: u16, y: u16, r: &Row) {
    let mut x = x;
    for s in &r.spans {
        x = put(buf, area, x, y, &s.content, s.style);
    }
}

/// The ground and the mark of a line that can be chosen.
fn ground(app: &App, buf: &mut Buffer, area: Rect, y: u16, on: bool) {
    if on {
        buf.set_style(
            rect(area.x, y, area.width, 1).intersection(buf.area),
            Style::new().bg(app.theme.fill),
        );
        let edge = rect(area.x.saturating_sub(2), y, 2, 1);
        put(buf, edge, edge.x, y, "▸", app.theme.hot());
    }
}

fn list(app: &App, s: &mut Screen, buf: &mut Buffer, page: Rect) -> Position {
    let t = &app.theme;
    let field = rect(page.x, page.y, page.width, 1);
    let edge = rect(field.x.saturating_sub(2), field.y, 2, 1);
    put(buf, edge, edge.x, edge.y, "▸", t.hot());
    let x = field.x;
    let hint = match s.kind {
        Kind::Plugins => "Type to find, or a folder, owner/repo, a git address, plugin@marketplace",
        Kind::Servers => "Type to find, or an address or command of a server",
    };
    let cursor = if s.text.is_empty() {
        put(
            buf,
            field,
            x,
            field.y,
            &fit(hint, field.width.saturating_sub(3) as usize),
            t.faint(),
        );
        x
    } else {
        let shown = crate::clean::fit_end(&s.text, field.width.saturating_sub(4) as usize);
        put(buf, field, x, field.y, &shown, t.text())
    };
    let area = rect(
        page.x,
        page.y + 2,
        page.width,
        page.height.saturating_sub(2),
    );
    let lines = s.lines();
    let mut n = 0;
    let mut numbered = vec![];
    for l in &lines {
        let picks = !matches!(l, Line::Gap | Line::Head(_));
        numbered.push(picks.then_some(n));
        n += picks as usize;
    }
    s.at = s.at.min(n.saturating_sub(1));
    let height = area.height as usize;
    let here = numbered.iter().position(|i| *i == Some(s.at)).unwrap_or(0);
    s.top = s
        .top
        .min(here)
        .max((here + 1).saturating_sub(height))
        .min(lines.len().saturating_sub(height));
    let names = lines
        .iter()
        .filter_map(|l| match l {
            Line::Item(n, found) => Some(width(&one_line(if *found {
                &s.found[*n].1.name
            } else {
                &s.items[*n].1.name
            }))),
            _ => None,
        })
        .max()
        .unwrap_or(0)
        .clamp(12, 34);
    if !s.known.contains(&s.kind) {
        put(
            buf,
            area,
            area.x,
            area.y,
            "Looking at what is there",
            t.dim(),
        );
    }
    let rows: Vec<(usize, &Line)> = lines.iter().enumerate().skip(s.top).take(height).collect();
    let mut hits = vec![];
    for (i, l) in rows {
        let y = area.y + (i - s.top) as u16 + (!s.known.contains(&s.kind)) as u16;
        if y >= area.bottom() {
            break;
        }
        if let Some(k) = numbered[i] {
            ground(app, buf, area, y, k == s.at);
            hits.push((rect(area.x, y, area.width, 1), k));
        }
        match l {
            Line::Gap => {}
            Line::Head(text) => {
                put(buf, area, area.x, y, text, t.dim());
            }
            Line::Item(n, found) => {
                let item = if *found {
                    &s.found[*n].1
                } else {
                    &s.items[*n].1
                };
                put(
                    buf,
                    area,
                    area.x,
                    y,
                    &fit(&one_line(&item.name), names),
                    t.text(),
                );
                let color = match item.tone {
                    Mood::Quiet => t.faint(),
                    Mood::Good => Style::new().fg(t.pass),
                    Mood::Wants => t.hot(),
                    Mood::Bad => Style::new().fg(t.gone),
                };
                let x = area.x + names as u16 + 2;
                let room = area.right().saturating_sub(x) as usize;
                let x = put(
                    buf,
                    area,
                    x,
                    y,
                    &fit(&one_line(&item.state), room.min(40)),
                    color,
                ) + 2;
                let room = area.right().saturating_sub(x) as usize;
                if room > 8 {
                    put(buf, area, x, y, &fit(&one_line(&item.about), room), t.dim());
                }
            }
            Line::Add => {
                let what = format!("Look at {} and add it", fit(&one_line(&s.text), 50));
                put(buf, area, area.x, y, &what, t.text());
            }
            Line::Find => {
                let place = if s.kind == Kind::Plugins {
                    "your marketplaces"
                } else {
                    "the official registry of MCP servers"
                };
                let what = match s.text.trim() {
                    "" => format!("Show what there is in {place}"),
                    w => format!("Search {place} for {}", fit(&one_line(w), 40)),
                };
                put(buf, area, area.x, y, &what, t.text());
            }
            Line::Import => {
                put(
                    buf,
                    area,
                    area.x,
                    y,
                    "Bring in servers from other agents on this computer",
                    t.text(),
                );
            }
        }
    }
    s.rows = hits;
    Position::new(cursor.min(field.right().saturating_sub(1)), field.y)
}

fn one(app: &App, s: &mut Screen, item: &Item, at: usize, buf: &mut Buffer, page: Rect) {
    let t = &app.theme;
    let w = page.width.min(COLUMN) as usize;
    let mut rows = vec![Row::text(fit(&one_line(&item.name), w), t.strong())];
    if !item.state.is_empty() {
        rows.push(Row::text(fit(&one_line(&item.state), w), t.dim()));
    }
    rows.extend(wrap_plain(&clean(&item.about), w, t.text()));
    for f in &item.facts {
        rows.extend(wrap_plain(&clean(f), w, t.dim()));
    }
    let most = (page.height as usize).saturating_sub(item.deeds.len() + 1);
    rows.truncate(most);
    rows.push(Row::default());
    let mut y = page.y;
    for r in &rows {
        row(buf, page, page.x, y, r);
        y += 1;
    }
    for (n, (_, what)) in item.deeds.iter().enumerate() {
        ground(app, buf, page, y, n == at);
        put(buf, page, page.x, y, what, t.text());
        s.rows.push((rect(page.x, y, page.width, 1), n));
        y += 1;
    }
}

fn dressed(app: &App, look: Look, text: &str, w: usize, indent: u16) -> Vec<Row> {
    let t = &app.theme;
    let w = w.saturating_sub(indent as usize);
    let style = match look {
        Look::Plain | Look::Exact => t.text(),
        Look::Head => t.strong(),
        Look::Quiet => t.dim(),
        Look::Warn => Style::new().fg(t.gone),
    };
    let shown = |l: &str| {
        visible(l)
            .into_iter()
            .map(|(c, _)| (c, style))
            .collect::<Vec<_>>()
    };
    let mut out = vec![];
    for l in text.split('\n') {
        match look {
            Look::Exact => out.extend(chop(&shown(l), w.saturating_sub(1)).iter().map(|p| {
                let mut r = Row::new(spans(p));
                r.fill = Some((t.fill, 0));
                r.indent(indent)
            })),
            _ => out.extend(
                wrap(&shown(l), w, "", "", style)
                    .into_iter()
                    .map(|r| r.indent(indent)),
            ),
        }
    }
    out
}

fn sheet(app: &App, s: &mut Screen, buf: &mut Buffer, page: Rect) -> Option<Position> {
    let t = &app.theme;
    let Step::Sheet {
        sheet, at, seen, ..
    } = &mut s.step
    else {
        return None;
    };
    let w = page.width.min(COLUMN) as usize;
    let mut rows = dressed(app, Look::Head, &sheet.title, w, 0);
    // The rows of each thing that can be chosen, from its first to its last.
    let mut spots: Vec<(usize, usize)> = vec![];
    for (look, text) in &sheet.text {
        rows.extend(dressed(app, *look, text, w, 0));
    }
    for m in &sheet.marks {
        rows.push(Row::default());
        let from = rows.len();
        let mark = if m.on { "[x] " } else { "[ ] " };
        rows.extend(dressed(
            app,
            Look::Head,
            &format!("{mark}{}", m.title),
            w,
            0,
        ));
        for (look, text) in &m.text {
            rows.extend(dressed(app, *look, text, w, 4));
        }
        spots.push((from, rows.len()));
    }
    if !sheet.after.is_empty() {
        rows.push(Row::default());
    }
    for (look, text) in &sheet.after {
        rows.extend(dressed(app, *look, text, w, 0));
    }
    let mut cursor = None;
    for (n, f) in sheet.fields.iter().enumerate() {
        rows.push(Row::default());
        let from = rows.len();
        rows.extend(dressed(app, Look::Head, &f.title, w, 0));
        if !f.about.is_empty() {
            rows.extend(dressed(app, Look::Quiet, &f.about, w, 0));
        }
        let value = match f.value.0.as_str() {
            "" if f.kept => "kept from before".into(),
            "" => "not filled in".into(),
            v if f.secret => "•".repeat(v.chars().count().min(40)),
            v => crate::clean::fit_end(v, w.saturating_sub(3)),
        };
        if *at == sheet.marks.len() + n {
            let typed = if f.value.0.is_empty() {
                0
            } else {
                width(&value)
            };
            cursor = Some((rows.len(), 2 + typed as u16));
        }
        let style = if f.value.0.is_empty() {
            t.faint()
        } else {
            t.text()
        };
        rows.push(Row::text(format!("  {value}"), style));
        spots.push((from, rows.len()));
    }
    rows.push(Row::default());
    let text_ends = rows.len();
    for (_, what) in &sheet.buttons {
        spots.push((rows.len(), rows.len() + 1));
        rows.push(Row::text(what.clone(), t.text()));
    }
    let height = page.height.max(1) as usize;
    *at = (*at).min(spots.len().saturating_sub(1));
    let most = rows.len().saturating_sub(height);
    s.top = s.top.min(most);
    // The mark comes into view when it moves, and only then: reading on must not pull the page back.
    if let Some(&(from, to)) = spots.get(*at)
        && std::mem::take(&mut s.follow)
    {
        s.top = s.top.max(to.saturating_sub(height)).min(from.min(most));
    }
    s.below = rows.len() - (s.top + height).min(rows.len());
    if *seen != usize::MAX && s.top <= *seen {
        *seen = (*seen).max(s.top + height);
        // From here on it has all been on the screen.
        if *seen >= text_ends {
            *seen = usize::MAX;
        }
    }
    let enabled = *seen == usize::MAX;
    let first = sheet.marks.len() + sheet.fields.len();
    for (i, r) in rows.iter().enumerate().skip(s.top).take(height) {
        let y = page.y + (i - s.top) as u16;
        if let Some(n) = spots.iter().position(|(a, b)| (*a..*b).contains(&i)) {
            if spots[n].0 == i {
                ground(app, buf, page, y, n == *at);
            }
            s.rows.push((rect(page.x, y, page.width, 1), n));
            if n >= first && !enabled {
                put(buf, page, page.x, y, &r.plain(), t.faint());
                continue;
            }
        }
        if let Some((c, from)) = r.fill {
            let across = rect(
                page.x + from,
                y,
                page.width.min(COLUMN).saturating_sub(from),
                1,
            );
            buf.set_style(across.intersection(buf.area), Style::new().bg(c));
        }
        row(buf, page, page.x, y, r);
    }
    if s.below > 0 {
        let s2 = if s.below == 1 { "" } else { "s" };
        let foot = rect(page.x, page.bottom(), page.width, 1);
        put_right(
            buf,
            foot,
            foot.y,
            &format!("{} more line{s2}, page down", s.below),
            t.hot(),
        );
    }
    cursor
        .filter(|c| (s.top..s.top + height).contains(&c.0))
        .map(|(r, x)| Position::new(page.x + x, page.y + (r - s.top) as u16))
}
