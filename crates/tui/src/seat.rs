//! The terminal of a program that the agent runs, for as long as the user works it themselves. Every key goes to the
//! program, except the one that hands it back.

use crate::{
    app::{App, Page, ms},
    clean::{char_width, one_line, visible_name},
    draw::{put, rect},
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
    style::{Color, Modifier, Style},
};
use rw_core::{Command, Ink, Piece, Screen};

pub struct Seat {
    pub id: u32,
    name: String,
    screen: Option<Screen>,
    /// Lines and columns that the program was told of.
    size: (u16, u16),
}

/// What stands around the screen: a line above and one below, and a little air at the sides.
fn room(width: u16, height: u16) -> (u16, u16) {
    (
        height.saturating_sub(3).max(1),
        width.saturating_sub(4).max(1),
    )
}

/// As a terminal sends it. None for keys that no program knows.
fn sent(key: &KeyEvent) -> Option<String> {
    let has = |m| key.modifiers.contains(m);
    let (ctrl, alt) = (has(KeyModifiers::CONTROL), has(KeyModifiers::ALT));
    let shift = has(KeyModifiers::SHIFT);
    // One more than the sum of what is held, as xterm counts.
    let held = 1 + shift as u8 + 2 * alt as u8 + 4 * ctrl as u8;
    let arrow = |c: char| match held {
        1 => format!("\x1b[{c}"),
        n => format!("\x1b[1;{n}{c}"),
    };
    let tilde = |n: u8| match held {
        1 => format!("\x1b[{n}~"),
        m => format!("\x1b[{n};{m}~"),
    };
    let plain = match key.code {
        KeyCode::Up => return Some(arrow('A')),
        KeyCode::Down => return Some(arrow('B')),
        KeyCode::Right => return Some(arrow('C')),
        KeyCode::Left => return Some(arrow('D')),
        KeyCode::Home => return Some(arrow('H')),
        KeyCode::End => return Some(arrow('F')),
        KeyCode::Insert => return Some(tilde(2)),
        KeyCode::Delete => return Some(tilde(3)),
        KeyCode::PageUp => return Some(tilde(5)),
        KeyCode::PageDown => return Some(tilde(6)),
        KeyCode::F(n @ 1..=4) => return Some(format!("\x1bO{}", char::from(b'O' + n))),
        KeyCode::F(n @ 5..=12) => {
            return Some(tilde([15, 17, 18, 19, 20, 21, 23, 24][n as usize - 5]));
        }
        KeyCode::BackTab => return Some("\x1b[Z".into()),
        KeyCode::Enter => "\r".to_string(),
        KeyCode::Tab => "\t".into(),
        KeyCode::Esc => "\x1b".into(),
        KeyCode::Backspace if ctrl => "\x08".into(),
        KeyCode::Backspace => "\x7f".into(),
        KeyCode::Char(c) if ctrl => match c.to_ascii_lowercase() {
            c @ 'a'..='z' => char::from(c as u8 - b'a' + 1).into(),
            ' ' | '@' | '2' => "\0".into(),
            '[' | '3' => "\x1b".into(),
            '\\' | '4' => "\x1c".into(),
            '^' | '6' => "\x1e".into(),
            '_' | '-' | '/' | '7' => "\x1f".into(),
            _ => return None,
        },
        KeyCode::Char(c) => c.into(),
        _ => return None,
    };
    Some(match alt {
        true => format!("\x1b{plain}"),
        false => plain,
    })
}

impl App {
    pub(crate) fn sit_down(&mut self, id: u32, name: &str) {
        let size = room(self.hits.width, self.hits.height);
        self.open_page(Page::Terminal(Box::new(Seat {
            id,
            name: one_line(name),
            screen: None,
            size,
        })));
        let (rows, columns) = size;
        self.outbox.push(Command::TakeJob { id, rows, columns });
    }

    /// Whether keys go to the program. A question takes them first.
    pub(crate) fn sits(&self) -> bool {
        let page = matches!(self.page, Some(Page::Terminal(_)));
        page && self.asks.is_empty() && self.confirm.is_none() && !self.desk.open
    }

    /// Whatever takes the place of the page, the agent can go on.
    pub(crate) fn stand_up(&mut self) {
        if let Some(Page::Terminal(s)) = &self.page {
            self.outbox.push(Command::HandBackJob { id: s.id });
        }
    }

    pub(crate) fn screen_came(&mut self, id: u32, screen: Screen) {
        if let Some(Page::Terminal(s)) = &mut self.page
            && s.id == id
        {
            s.screen = Some(screen);
            self.touch();
        }
    }

    pub(crate) fn seat_key(&mut self, key: KeyEvent) {
        let Some(Page::Terminal(s)) = &self.page else {
            return;
        };
        let id = s.id;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        // Many terminals send the same for both.
        let back = ctrl && matches!(key.code, KeyCode::Char(']' | '5'));
        if back || self.seat_over(id).is_some() && key.code == KeyCode::Esc {
            return self.close_page();
        }
        if let Some(keys) = sent(&key) {
            self.outbox.push(Command::TypeJob { id, keys });
        }
    }

    pub(crate) fn seat_paste(&mut self, text: &str) {
        if let Some(Page::Terminal(s)) = &self.page {
            // What a program could take for a key of its own stays out. Lines end as with enter.
            let text = text.replace("\r\n", "\n").replace('\n', "\r");
            let keep = |c: &char| !c.is_control() || matches!(c, '\r' | '\t');
            let keys = text.chars().filter(keep).collect();
            self.outbox.push(Command::TypeJob { id: s.id, keys });
        }
    }

    /// Why the program is over.
    fn seat_over(&self, id: u32) -> Option<&str> {
        let job = self.jobs.iter().flatten().find(|j| j.id == id);
        match job {
            Some(j) => j.ended.as_deref(),
            None => Some("it is gone"),
        }
    }
}

fn color(ink: Ink) -> Color {
    match ink {
        Ink::Known(n) => Color::Indexed(n),
        Ink::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

fn style(p: &Piece, plain: Style) -> Style {
    let mut out = plain;
    if let Some(ink) = p.fg {
        out = out.fg(color(ink));
    }
    if let Some(ink) = p.bg {
        out = out.bg(color(ink));
    }
    for (on, modifier) in [
        (p.bold, Modifier::BOLD),
        (p.dim, Modifier::DIM),
        (p.italic, Modifier::ITALIC),
        (p.underline, Modifier::UNDERLINED),
        (p.inverse, Modifier::REVERSED),
    ] {
        if on {
            out = out.add_modifier(modifier);
        }
    }
    out
}

pub(crate) fn draw(app: &mut App, buf: &mut Buffer, all: Rect) -> Option<Position> {
    let t = app.theme;
    let size = room(all.width, all.height);
    let Some(Page::Terminal(s)) = &mut app.page else {
        return None;
    };
    let id = s.id;
    if s.size != size {
        s.size = size;
        let (rows, columns) = size;
        app.outbox.push(Command::TakeJob { id, rows, columns });
        // So that somebody comes to take it.
        app.moving(ms(60));
    }
    let over = app.seat_over(id).map(one_line);
    let Some(Page::Terminal(s)) = &app.page else {
        return None;
    };
    let x = put(buf, all, all.x + 2, all.y, &s.name, t.strong());
    let what = match &over {
        Some(why) => format!("has ended: {why}"),
        None => "you type here, and the agent waits".into(),
    };
    put(buf, all, x + 2, all.y, &what, t.dim());
    let area = rect(all.x + 2, all.y + 1, size.1, size.0);
    let mut cursor = None;
    match &s.screen {
        Some(screen) => {
            for (y, row) in screen.rows.iter().take(size.0 as usize).enumerate() {
                let mut x = area.x;
                for p in row {
                    // Each at its own place, even if something in front of it is drawn wider than the program thought.
                    let wide: usize = p.text.chars().map(char_width).sum();
                    put(
                        buf,
                        area,
                        x,
                        area.y + y as u16,
                        &visible_name(&p.text),
                        style(p, t.text()),
                    );
                    x = x.saturating_add(wide as u16);
                }
            }
            let at = screen.cursor.filter(|_| over.is_none());
            cursor = at.map(|(y, x)| Position::new(area.x + x, area.y + y));
        }
        None => {
            put(buf, area, area.x, area.y, "Asking what it shows", t.dim());
        }
    }
    let foot = rect(all.x + 2, all.bottom() - 1, all.width - 4, 1);
    let keys: &[(&str, &str)] = match over {
        Some(_) => &[("esc", "back")],
        None => &[("ctrl+]", "hand it back to the agent")],
    };
    crate::draw::hints(&t, buf, foot, keys);
    cursor.filter(|c| area.contains(*c))
}
