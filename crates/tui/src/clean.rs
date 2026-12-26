//! Text from models, tools and files is untrusted: it may hold escape sequences that would drive the terminal.
//! Everything shown passes through here first.

use unicode_width::UnicodeWidthChar;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum State {
    #[default]
    Text,
    Escape,
    Csi,
    /// OSC, DCS, APC, PM and SOS: everything up to BEL or ST.
    Payload,
    PayloadEscape,
}

/// Keeps its place between chunks, so a sequence split across two of them is still removed.
#[derive(Clone, Debug, Default)]
pub struct Cleaner {
    state: State,
    returned: bool,
}

impl Cleaner {
    pub fn push(&mut self, chunk: &str, out: &mut String) {
        for c in chunk.chars() {
            self.state = match (self.state, c) {
                (State::Text, '\x1b') => State::Escape,
                (State::Text, '\u{9b}') => State::Csi,
                (State::Text, '\u{90}' | '\u{98}' | '\u{9d}'..='\u{9f}') => State::Payload,
                (State::Text, _) => {
                    self.text(c, out);
                    State::Text
                }
                (State::Escape, '[') => State::Csi,
                (State::Escape, ']' | 'P' | 'X' | '^' | '_') => State::Payload,
                (State::Escape, ' '..='/' | '\x1b') => State::Escape,
                (State::Escape, _) => State::Text,
                (State::Csi, '\x1b') => State::Escape,
                // A line break inside a sequence means it was never one. Do not eat the rest of the output.
                (State::Csi, '\n') => {
                    self.text(c, out);
                    State::Text
                }
                (State::Csi, '@'..='~') => State::Text,
                (State::Csi, _) => State::Csi,
                (State::Payload, '\x07' | '\u{9c}') => State::Text,
                (State::Payload, '\x1b') => State::PayloadEscape,
                (State::Payload, _) => State::Payload,
                (State::PayloadEscape, '\\') => State::Text,
                (State::PayloadEscape, '\x1b') => State::PayloadEscape,
                (State::PayloadEscape, _) => State::Payload,
            };
        }
    }

    fn text(&mut self, c: char, out: &mut String) {
        // A lone carriage return rewrites its line, as progress bars do.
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

/// Controls, direction overrides, joiners and variation selectors. The last two make terminals disagree about
/// width, which breaks columns.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e0fff}')
}

pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    Cleaner::default().push(text, &mut out);
    out
}

/// Clean, and on a single line.
pub fn one_line(text: &str) -> String {
    clean(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// File content as it really is: whatever [`clean`] would drop becomes a name instead, marked true, so that a
/// reviewer sees every byte. Tabs are marked too, since they look like spaces.
pub fn visible(text: &str) -> Vec<(char, Seen)> {
    let mut out = Vec::with_capacity(text.len());
    let mut col = 0;
    for c in text.chars() {
        if c == '\t' {
            out.push(('→', Seen::Tab));
            col += 1;
            while col % 4 != 0 {
                out.push((' ', Seen::Tab));
                col += 1;
            }
        } else if hidden(c) {
            let name = match c {
                '\x1b' => "ESC".into(),
                '\r' => "CR".into(),
                '\n' => "LF".into(),
                '\0' => "NUL".into(),
                '\x07' => "BEL".into(),
                '\x08' => "BS".into(),
                '\x7f' => "DEL".into(),
                c => format!("U+{:04X}", c as u32),
            };
            for c in format!("<{name}>").chars() {
                out.push((c, Seen::Control));
                col += 1;
            }
        } else {
            col += char_width(c);
            out.push((c, Seen::Plain));
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    Plain,
    Tab,
    Control,
}

/// [`visible`] as plain text, for names in a sentence.
pub fn visible_name(text: &str) -> String {
    visible(text).into_iter().map(|c| c.0).collect()
}

pub fn char_width(c: char) -> usize {
    c.width().unwrap_or(0)
}

pub fn width(s: &str) -> usize {
    s.chars().map(char_width).sum()
}

/// Cut to `max` columns, ending in an ellipsis if anything was lost.
pub fn fit(s: &str, max: usize) -> String {
    if width(s) <= max {
        return s.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        if used + char_width(c) + 1 > max {
            break;
        }
        used += char_width(c);
        out.push(c);
    }
    if max > 0 {
        out.truncate(out.trim_end().len());
        out.push('…');
    }
    out
}

/// The same, but between two words where there are some.
pub fn fit_words(s: &str, max: usize) -> String {
    let cut = fit(s, max);
    if cut == s {
        return cut;
    }
    let kept = cut.trim_end_matches('…');
    let inside = s[kept.len()..].chars().next().is_some_and(|c| c != ' ');
    match kept.rfind(' ').filter(|&i| inside && i > kept.len() / 2) {
        Some(i) => format!("{}…", kept[..i].trim_end_matches([' ', ',', ':'])),
        None => cut,
    }
}

/// As much of a message as fits into `max` columns with its sentences whole: what comes last matters least.
pub fn whole(text: &str, max: usize) -> Option<&str> {
    let mut text = text;
    while width(text) > max {
        let quoted = |i: usize| text[..i].matches('"').count() % 2 == 1;
        let end = [". ", ", ", "; "]
            .iter()
            .filter_map(|s| text.rmatch_indices(s).map(|m| m.0).find(|&i| !quoted(i)))
            .max()?;
        text = &text[..end];
    }
    Some(text)
}

#[cfg(test)]
#[test]
fn a_cut_falls_between_words() {
    assert_eq!(
        fit_words("Rate limit reached for tiny", 27),
        "Rate limit reached for tiny"
    );
    assert_eq!(
        fit_words("Rate limit reached for tiny", 25),
        "Rate limit reached for…"
    );
    assert_eq!(
        fit_words("Rate limit reached for tiny", 24),
        "Rate limit reached for…"
    );
    assert_eq!(fit_words("Averylongnamewithoutspaces", 10), "Averylong…");
}

#[cfg(test)]
#[test]
fn a_message_gets_shorter_by_whole_sentences() {
    let text = "No /x. / lists all, enter again sends it as text";
    assert_eq!(whole(text, 60), Some(text));
    assert_eq!(whole(text, 40), Some("No /x. / lists all"));
    assert_eq!(whole(text, 10), Some("No /x"));
    assert_eq!(whole(text, 4), None);
    // Not in the middle of a name.
    assert_eq!(whole("Now called \"eggs, milk\"", 18), None);
}

/// A path cut from the front, a whole folder at a time.
pub fn fit_path(path: &str, max: usize) -> String {
    if width(path) <= max {
        return path.to_string();
    }
    let from = path
        .match_indices('/')
        .map(|(i, _)| i)
        .find(|&i| width(&path[i..]) < max);
    match from {
        // One folder alone is a name, not a path.
        Some(i) if path[i + 1..].contains('/') => format!("…{}", &path[i..]),
        _ => fit_end(path.rsplit('/').next().unwrap_or(path), max),
    }
}

/// Cut from the front, for paths, whose end says the most.
pub fn fit_end(s: &str, max: usize) -> String {
    if width(s) <= max {
        return s.to_string();
    }
    let mut used = 1;
    let mut from = s.len();
    for (i, c) in s.char_indices().rev() {
        if used + char_width(c) > max {
            break;
        }
        used += char_width(c);
        from = i;
    }
    if max == 0 {
        String::new()
    } else {
        format!("…{}", &s[from..])
    }
}
