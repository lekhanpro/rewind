//! Before a session begins: programs that would run outside the rules of the sandbox, each shown in full, one by one.

use crate::{
    app::ms,
    clean::visible,
    draw::{put, rect},
    row::{Row, chop, spans, wrap},
    theme::Theme,
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::{Frame, style::Style};
use std::time::Duration;

/// One thing to agree to. The text may be anything; hidden characters in it are shown by name.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Approval {
    /// "Run a hook after a tool".
    pub title: String,
    /// The exact command.
    pub what: String,
    /// Where it is written.
    pub from: String,
    /// What else belongs to it, such as files it names or variables it gets, one per line.
    pub facts: Vec<String>,
    pub warnings: Vec<String>,
}

/// The state of that screen. The answers are None where the user wants to be asked again.
pub struct Approve {
    theme: Theme,
    list: Vec<Approval>,
    pub answers: Vec<Option<bool>>,
    now: Duration,
    shown: Duration,
    scroll: usize,
    below: usize,
    /// The marked answer. Only enter gives it.
    mark: Option<usize>,
    pub quit: bool,
}

impl Approve {
    pub fn new(theme: Theme, list: Vec<Approval>) -> Self {
        Approve {
            theme,
            list,
            answers: vec![],
            now: Duration::ZERO,
            shown: Duration::ZERO,
            scroll: 0,
            below: 0,
            mark: None,
            quit: false,
        }
    }

    pub fn done(&self) -> bool {
        self.quit || self.answers.len() >= self.list.len()
    }

    pub fn tick(&mut self, dt: Duration) {
        self.now += dt;
    }

    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
    }

    pub(crate) fn theme(&self) -> Theme {
        self.theme
    }

    /// Keys count from a moment after the question appeared, so that none meant for the last one answers this one.
    pub fn armed(&self) -> bool {
        self.now >= self.shown + ms(400)
    }

    /// Yes, no and later, marked by an arrow or a number and given by enter. No letter agrees to anything.
    pub fn on_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let answer = match key.code {
            KeyCode::Char('c' | 'd') if ctrl => {
                self.quit = true;
                return;
            }
            KeyCode::Up | KeyCode::PageUp if self.scroll > 0 && self.mark.is_none() => {
                self.scroll = self.scroll.saturating_sub(4);
                return;
            }
            KeyCode::Down | KeyCode::PageDown | KeyCode::Char(' ') if self.below > 0 => {
                self.scroll += self.below.min(4);
                return;
            }
            _ if !self.armed() || ctrl => return,
            KeyCode::Char(c @ '1'..='3') if self.below == 0 => {
                self.mark = Some(c as usize - '1' as usize);
                return;
            }
            KeyCode::Down | KeyCode::Tab if self.below == 0 => {
                self.mark = Some(self.mark.map_or(0, |m| (m + 1) % 3));
                return;
            }
            KeyCode::Up | KeyCode::BackTab if self.below == 0 => {
                self.mark = Some(self.mark.map_or(2, |m| (m + 2) % 3));
                return;
            }
            KeyCode::Enter => match self.mark {
                Some(0) => Some(true),
                Some(1) => Some(false),
                Some(_) => None,
                None => return,
            },
            KeyCode::Esc => None,
            KeyCode::Char(_) => {
                // Somebody writes something else.
                self.mark = None;
                return;
            }
            _ => return,
        };
        if !self.done() {
            self.answers.push(answer);
            (self.shown, self.scroll, self.mark) = (self.now, 0, None);
        }
    }

    pub fn draw(&mut self, frame: &mut Frame) {
        let all = frame.area();
        let t = self.theme;
        let buf = frame.buffer_mut();
        let Some(a) = self.list.get(self.answers.len()) else {
            return;
        };
        if all.width < 20 || all.height < 8 {
            put(
                buf,
                all,
                all.x,
                all.y,
                "A little more room, please",
                t.dim(),
            );
            return t.reduce(buf);
        }
        let w = (all.width as usize - 4).min(100);
        let n = self.list.len();
        let mut rows = vec![];
        let shown = |s: &str, style: Style| -> Vec<(char, Style)> {
            visible(s).into_iter().map(|(c, _)| (c, style)).collect()
        };
        let head = if n > 1 {
            format!("{} of {n}", self.answers.len() + 1)
        } else {
            "One question first".into()
        };
        rows.push(Row::text(head, t.faint()));
        rows.push(Row::default());
        rows.extend(wrap(
            &shown(&format!("{}?", a.title), t.strong()),
            w,
            "",
            "",
            t.strong(),
        ));
        rows.push(Row::default());
        for l in a.what.split('\n') {
            for part in chop(&shown(l, t.text()), w - 2) {
                let mut r = Row::new(spans(&part)).indent(2);
                r.fill = Some((t.fill, 0));
                rows.push(r);
            }
        }
        rows.push(Row::default());
        rows.extend(wrap(
            &shown(&format!("Written in {}", a.from), t.dim()),
            w,
            "",
            "  ",
            t.dim(),
        ));
        for f in &a.facts {
            rows.extend(wrap(&shown(f, t.dim()), w, "", "  ", t.dim()));
        }
        let red = Style::new().fg(t.gone);
        for f in &a.warnings {
            rows.extend(wrap(&shown(f, red), w, "", "  ", red));
        }
        let top = all.y + (all.height / 6).min(6);
        let room = (all.bottom().saturating_sub(top + 7) as usize).max(1);
        self.scroll = self.scroll.min(rows.len().saturating_sub(room));
        self.below = rows.len().saturating_sub(self.scroll + room);
        let mut y = top;
        for r in rows.iter().skip(self.scroll).take(room) {
            if let Some((c, _)) = r.fill {
                buf.set_style(
                    rect(all.x + 2, y, w as u16, 1).intersection(all),
                    Style::new().bg(c),
                );
            }
            let mut x = all.x + 2;
            for s in &r.spans {
                x = put(buf, all, x, y, &s.content, s.style);
            }
            y += 1;
        }
        y += 1;
        let armed = self.now >= self.shown + ms(400);
        let (choices, how): (&[&str], _) = if self.below > 0 {
            (&[], "space shows the rest   esc ask me later")
        } else {
            (
                &["Yes, now and in the future", "No", "Ask me later"],
                if self.mark.is_some() {
                    "↑ ↓ choose   enter answer   esc ask me later"
                } else {
                    "↑ ↓ or a number to choose   esc ask me later"
                },
            )
        };
        for (i, what) in choices.iter().enumerate() {
            let on = self.mark == Some(i);
            let (a, b) = if armed {
                (t.hot(), t.text())
            } else {
                (t.faint(), t.faint())
            };
            if on {
                put(buf, all, all.x, y, "▸", t.hot());
            }
            let x = put(buf, all, all.x + 2, y, &(i + 1).to_string(), a);
            put(buf, all, x + 2, y, what, if on { t.strong() } else { b });
            y += 1;
        }
        // Where every other question has its keys.
        put(
            buf,
            all,
            all.x + 2,
            (y + 1).min(all.bottom() - 1),
            how,
            t.faint(),
        );
        t.reduce(buf);
    }
}
