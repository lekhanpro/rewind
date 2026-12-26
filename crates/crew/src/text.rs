//! Text from models, tools and other programs is untrusted. It is cleaned once, when it comes in; what is kept can be
//! drawn as it is. Below that, measuring, cutting and wrapping.

use crate::theme::Theme;
use ratatui::{
    style::{Modifier, Style},
    text::Span,
};
use unicode_width::UnicodeWidthChar;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum At {
    #[default]
    Text,
    Escape,
    Csi,
    Payload,
    PayloadEscape,
}

/// Takes escape sequences and hidden characters out, also when one is split across two pieces.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Cleaner {
    at: At,
    returned: bool,
}

impl Cleaner {
    pub fn push(&mut self, piece: &str, out: &mut String) {
        for c in piece.chars() {
            self.at = match (self.at, c) {
                (At::Text | At::Csi, '\x1b') => At::Escape,
                (At::Text, '\u{9b}') => At::Csi,
                (At::Text, '\u{90}' | '\u{98}' | '\u{9d}'..='\u{9f}') => At::Payload,
                // A line break inside a sequence means it was none. Do not eat the rest.
                (At::Text, _) | (At::Csi, '\n') => {
                    self.text(c, out);
                    At::Text
                }
                (At::Escape, '[') => At::Csi,
                (At::Escape, ']' | 'P' | 'X' | '^' | '_') => At::Payload,
                (At::Escape, ' '..='/' | '\x1b') => At::Escape,
                (At::Escape, _) => At::Text,
                (At::Csi, '@'..='~') => At::Text,
                (At::Csi, _) => At::Csi,
                (At::Payload, '\x07' | '\u{9c}') | (At::PayloadEscape, '\\') => At::Text,
                (At::Payload | At::PayloadEscape, '\x1b') => At::PayloadEscape,
                (At::Payload | At::PayloadEscape, _) => At::Payload,
            };
        }
    }

    fn text(&mut self, c: char, out: &mut String) {
        // A lone carriage return writes its line again, as progress bars do.
        if std::mem::take(&mut self.returned) && c != '\n' && c != '\r' {
            out.truncate(out.rfind('\n').map_or(0, |i| i + 1));
        }
        match c {
            '\n' => out.push('\n'),
            '\r' => self.returned = true,
            '\t' => out.push_str("    "),
            c if hidden(c) => {}
            c => out.push(c),
        }
    }
}

/// Controls, changes of direction, and joiners, about whose width terminals disagree.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e0fff}')
}

pub(crate) fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    Cleaner::default().push(text, &mut out);
    out
}

pub(crate) fn one_line(text: &str) -> String {
    clean(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A command or address that the user is asked to allow: nothing in it may be hidden, so whatever [`clean`] would drop
/// is spelled out.
pub(crate) fn spelled(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' => out.push('\n'),
            '\t' => out.push_str("    "),
            c if hidden(c) => out.push_str(&format!("<U+{:04X}>", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub(crate) fn char_width(c: char) -> usize {
    c.width().unwrap_or(0)
}

pub(crate) fn width(s: &str) -> usize {
    s.chars().map(char_width).sum()
}

/// Cut to `max` columns, ending in an ellipsis if anything was lost.
pub(crate) fn fit(s: &str, max: usize) -> String {
    if width(s) <= max {
        return s.to_string();
    }
    let (mut out, mut used) = (String::new(), 0);
    for c in s.chars() {
        if used + char_width(c) + 1 > max {
            break;
        }
        used += char_width(c);
        out.push(c);
    }
    let kept = out.trim_end().len();
    out.truncate(kept);
    if max > 0 {
        out.push('…');
    }
    out
}

/// A path cut from the front, a whole folder at a time.
pub(crate) fn fit_path(path: &str, max: usize) -> String {
    if width(path) <= max {
        return path.to_string();
    }
    match path
        .match_indices('/')
        .map(|(i, _)| i)
        .find(|&i| width(&path[i..]) < max)
    {
        Some(i) => format!("…{}", &path[i..]),
        None => fit(path.rsplit('/').next().unwrap_or(path), max),
    }
}

pub(crate) type Line = Vec<Span<'static>>;

/// Break at spaces, or inside a word that is longer than a line. `first` and `rest` are the columns to leave free.
pub(crate) fn wrap(text: &[(char, Style)], max: usize, first: usize, rest: usize) -> Vec<Line> {
    let mut out: Vec<Line> = vec![];
    let mut from = 0;
    while from < text.len() || out.is_empty() {
        let lead = if out.is_empty() { first } else { rest };
        let room = max.saturating_sub(lead).max(2);
        let (mut used, mut to, mut space) = (0, from, None);
        while to < text.len() && used + char_width(text[to].0) <= room {
            used += char_width(text[to].0);
            if text[to].0 == ' ' {
                space = Some(to);
            }
            to += 1;
        }
        let mut next = to.max(from + 1).min(text.len().max(from + 1));
        if to < text.len() {
            if text[to].0 == ' ' {
                next = to + 1;
            } else if let Some(s) = space.filter(|&s| s > from) {
                (to, next) = (s, s + 1);
            }
        }
        let mut line: Line = vec![];
        if lead > 0 {
            line.push(Span::raw(" ".repeat(lead)));
        }
        for &(c, style) in &text[from..to] {
            match line.last_mut() {
                Some(s) if s.style == style => s.content.to_mut().push(c),
                _ => line.push(Span::styled(c.to_string(), style)),
            }
        }
        out.push(line);
        from = next;
    }
    out
}

pub(crate) fn wrap_plain(s: &str, max: usize, style: Style) -> Vec<Line> {
    s.lines()
        .flat_map(|l| {
            wrap(
                &l.chars().map(|c| (c, style)).collect::<Vec<_>>(),
                max,
                0,
                0,
            )
        })
        .collect()
}

/// The little markdown that agents write: headings, lists, bold, code. Everything else is shown as it stands.
pub(crate) fn markdown(text: &str, max: usize, t: &Theme) -> Vec<Line> {
    let mut out = vec![];
    let mut code = false;
    for line in text.trim_matches('\n').lines() {
        if line.trim_start().starts_with("```") {
            code = !code;
            continue;
        }
        if code {
            let all: Vec<_> = line.chars().map(|c| (c, t.dim())).collect();
            out.extend(wrap(&all, max, 2, 4));
            continue;
        }
        let bare = line.trim_start();
        let inside = line.len() - bare.len();
        let (rest, base, hang) = if let Some(h) = bare.strip_prefix('#') {
            (
                h.trim_start_matches('#').trim_start().to_string(),
                t.strong(),
                0,
            )
        } else if let Some(item) = bare.strip_prefix("- ").or(bare.strip_prefix("* ")) {
            (format!("- {item}"), t.text(), 2)
        } else {
            let digits = bare.chars().take_while(char::is_ascii_digit).count();
            let numbered = digits > 0 && bare[digits..].starts_with(". ");
            (
                bare.to_string(),
                t.text(),
                if numbered { digits + 2 } else { 0 },
            )
        };
        out.extend(wrap(&inline(&rest, base, t), max, inside, inside + hang));
    }
    out
}

fn inline(s: &str, base: Style, t: &Theme) -> Vec<(char, Style)> {
    let mut out = vec![];
    let (mut bold, mut code, mut slant) = (false, false, false);
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c == '`' && (code || s[i + 1..].contains('`')) {
            code = !code;
            continue;
        }
        if c == '*' && !code && s[i + 1..].starts_with('*') && (bold || s[i + 2..].contains("**")) {
            chars.next();
            bold = !bold;
            continue;
        }
        // One star right before a word, and another right after one.
        let next = s[i + c.len_utf8()..].chars().next();
        if c == '*' && !code {
            let opens =
                !slant && next.is_some_and(|n| n.is_alphanumeric()) && s[i + 1..].contains('*');
            if opens || slant && out.last().is_some_and(|l: &(char, Style)| l.0 != ' ') {
                slant = !slant;
                continue;
            }
        }
        let base = if slant {
            base.add_modifier(Modifier::ITALIC)
        } else {
            base
        };
        let style = match (code, bold) {
            (true, _) => base.fg(t.warm),
            (_, true) => base.add_modifier(Modifier::BOLD),
            _ => base,
        };
        out.push((c, style));
    }
    out
}

/// Break exactly at the edge, as code must be.
pub(crate) fn chop(s: &str, max: usize) -> Vec<String> {
    let (mut out, mut used) = (vec![String::new()], 0);
    for c in s.chars() {
        let w = char_width(c);
        if used + w > max.max(2) {
            out.push(String::new());
            used = 0;
        }
        used += w;
        if let Some(l) = out.last_mut() {
            l.push(c);
        }
    }
    out
}

/// "0:42", "12:07", "1:03:20".
pub(crate) fn clock(ms: u64) -> String {
    let s = ms / 1000;
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m {:02}s", s / 60, s % 60),
        _ => format!("{}h {:02}m", s / 3600, s / 60 % 60),
    }
}

/// "840", "18k", "1.2m".
pub(crate) fn short(n: u64) -> String {
    match n {
        0..1000 => n.to_string(),
        1000..9_950 => format!("{:.1}k", n as f64 / 1e3),
        9_950..999_500 => format!("{:.0}k", n as f64 / 1e3),
        _ => format!("{:.1}m", n as f64 / 1e6),
    }
}

pub(crate) fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// "cart, tax and refunds", "cart, tax and 4 more".
pub(crate) fn names(list: &[&str], most: usize) -> String {
    match list {
        [] => String::new(),
        [a] => a.to_string(),
        [head @ .., last] if list.len() <= most => format!("{} and {last}", head.join(", ")),
        _ => {
            let shown = most.saturating_sub(1).max(1);
            format!(
                "{} and {} more",
                list[..shown].join(", "),
                list.len() - shown
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_that_drives_the_terminal_gets_through() {
        assert_eq!(
            clean("a\x1b[31mred\x1b[0m\x1b]0;title\x07b\u{202e}c"),
            "aredbc"
        );
        let (mut c, mut out) = (Cleaner::default(), String::new());
        for piece in [
            "one\x1b",
            "[3",
            "1mtwo\x1b]52;c;",
            "secret",
            "\x1b",
            "\\three",
        ] {
            c.push(piece, &mut out);
        }
        assert_eq!(out, "onetwothree");
        assert_eq!(clean("10%\r50%\r\nnext"), "50%\nnext");
        assert_eq!(spelled("rm\u{202e} x\x1b[8m"), "rm<U+202E> x<U+001B>[8m");
    }

    #[test]
    fn text_is_cut_and_wrapped_by_columns() {
        assert_eq!(fit("reports and more", 8), "reports…");
        assert_eq!(fit("日本語です", 5), "日本…");
        assert_eq!(fit_path("src/reports/monthly.rs", 15), "…/monthly.rs");
        let plain = |l: &Line| l.iter().map(|s| s.content.as_ref()).collect::<String>();
        let lines: Vec<_> = wrap_plain("one two three four", 9, Style::new())
            .iter()
            .map(plain)
            .collect();
        assert_eq!(lines, ["one two", "three", "four"]);
        assert_eq!(wrap_plain("abcdefghij", 4, Style::new()).len(), 3);
        let t = Theme::dark();
        let lines: Vec<_> = markdown("## A `b`\n- one two three", 9, &t)
            .iter()
            .map(plain)
            .collect();
        assert_eq!(lines, ["A b", "- one two", "  three"]);
        let lines: Vec<_> = markdown("*at least* 2 * 3 * 4, **so** `a*b*c`", 60, &t)
            .iter()
            .map(plain)
            .collect();
        assert_eq!(lines, ["at least 2 * 3 * 4, so a*b*c"]);
        assert_eq!(chop("abcdefgh", 3), ["abc", "def", "gh"]);
    }

    #[test]
    fn numbers_read_well() {
        assert_eq!(
            (clock(42_000), clock(727_000), clock(3_800_000)),
            ("42s".into(), "12m 07s".into(), "1h 03m".into())
        );
        assert_eq!(
            (short(840), short(1_840), short(18_200), short(1_240_000)),
            ("840".into(), "1.8k".into(), "18k".into(), "1.2m".into())
        );
        assert_eq!(names(&["a", "b", "c"], 3), "a, b and c");
        assert_eq!(names(&["a", "b", "c", "d"], 3), "a, b and 2 more");
    }
}
