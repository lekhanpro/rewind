//! Light markdown and code colouring. Input is already cleaned.

use crate::{
    clean::{char_width, fit, width},
    theme::Theme,
};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};

type Styled = Vec<(char, Style)>;

fn styled(s: &str, style: Style) -> Styled {
    s.chars().map(|c| (c, style)).collect()
}

fn line(chars: &[(char, Style)]) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = vec![];
    for &(c, style) in chars {
        match spans.last_mut() {
            Some(s) if s.style == style => s.content.to_mut().push(c),
            _ => spans.push(Span::styled(c.to_string(), style)),
        }
    }
    Line::from(spans)
}

/// Break at spaces, or inside a word that is longer than a whole row.
fn wrap(text: &Styled, max: usize, first: &str, rest: &str, lead: Style) -> Vec<Line<'static>> {
    let mut out = vec![];
    let mut from = 0;
    while from < text.len() || out.is_empty() {
        let prefix = if out.is_empty() { first } else { rest };
        let room = max.saturating_sub(width(prefix)).max(2);
        let (mut used, mut to, mut space) = (0, from, None);
        while to < text.len() && used + char_width(text[to].0) <= room {
            used += char_width(text[to].0);
            if text[to].0 == ' ' {
                space = Some(to);
            }
            to += 1;
        }
        let mut next = to;
        if to < text.len() {
            if text[to].0 == ' ' {
                next = to + 1;
            } else if let Some(s) = space.filter(|&s| s > from) {
                (to, next) = (s, s + 1);
            }
            next = next.max(from + 1);
        }
        let mut row = styled(prefix, lead);
        row.extend_from_slice(&text[from..to.max(from)]);
        out.push(line(&row));
        from = next;
    }
    out
}

pub fn wrap_plain(s: &str, max: usize, style: Style) -> Vec<Line<'static>> {
    s.lines()
        .flat_map(|l| wrap(&styled(l, style), max, "", "", style))
        .collect()
}

fn inline(s: &str, base: Style, t: &Theme) -> Styled {
    let mut out = vec![];
    let mut rest = s;
    let mut prev = ' ';
    'next: while let Some(c) = rest.chars().next() {
        for (mark, style) in [
            ("`", base.fg(t.sand)),
            ("**", base.fg(t.bone).add_modifier(Modifier::BOLD)),
            ("*", base.add_modifier(Modifier::ITALIC)),
            ("_", base.add_modifier(Modifier::ITALIC)),
        ] {
            let Some(body) = rest.strip_prefix(mark) else {
                continue;
            };
            // snake_case and 2 * 3 are not emphasis.
            if (mark != "`" && prev.is_alphanumeric()) || body.starts_with(' ') {
                break;
            }
            if let Some(end) = body
                .find(mark)
                .filter(|&e| e > 0 && !body[..e].ends_with(' '))
            {
                if mark == "`" {
                    out.extend(styled(&body[..end], style));
                } else {
                    out.extend(inline(&body[..end], style, t));
                }
                rest = &body[end + mark.len()..];
                prev = 'x';
                continue 'next;
            }
        }
        if c == '['
            && let Some(mid) = rest.find("](")
            && let Some(end) = rest[mid..].find(')')
            && !rest[1..mid].contains('[')
        {
            out.extend(styled(
                &rest[1..mid],
                base.add_modifier(Modifier::UNDERLINED),
            ));
            rest = &rest[mid + end + 1..];
            continue;
        }
        out.push((c, base));
        prev = c;
        rest = &rest[c.len_utf8()..];
    }
    out
}

pub fn render(text: &str, max: usize, t: &Theme) -> Vec<Line<'static>> {
    let base = Style::new().fg(t.soft);
    let mark = Style::new().fg(t.faint);
    let mut out: Vec<Line> = vec![];
    let mut fence: Option<String> = None;
    for raw in text.trim_end().lines() {
        let body = raw.trim_start();
        if let Some(lang) = body.strip_prefix("```") {
            fence = match fence {
                Some(_) => None,
                None => Some(lang.trim().to_string()),
            };
            continue;
        }
        if let Some(lang) = &fence {
            let back = Style::new().bg(t.raised);
            let mut row = vec![Span::styled("  ", back)];
            let shown = fit(raw, max.saturating_sub(4));
            row.extend(
                code(&shown, lang, t)
                    .into_iter()
                    .map(|s| s.patch_style(back)),
            );
            row.push(Span::styled(
                " ".repeat(max.saturating_sub(2 + width(&shown))),
                back,
            ));
            out.push(Line::from(row));
            continue;
        }
        let indent = " ".repeat((raw.len() - body.len()).min(8));
        let hashes = body.chars().take_while(|&c| c == '#').count();
        if body.is_empty() {
            if out.last().is_some_and(|l| !l.spans.is_empty()) {
                out.push(Line::default());
            }
        } else if (1..=6).contains(&hashes) && body[hashes..].starts_with(' ') {
            if out.last().is_some_and(|l| !l.spans.is_empty()) {
                out.push(Line::default());
            }
            let style = Style::new().fg(t.bone).add_modifier(Modifier::BOLD);
            out.extend(wrap(
                &inline(body[hashes..].trim(), style, t),
                max,
                "",
                "",
                mark,
            ));
        } else if body.len() >= 3 && body.chars().all(|c| c == '-') {
            out.push(Line::styled("─".repeat(max), Style::new().fg(t.rule)));
        } else if let Some(item) = ["- ", "* ", "+ "].iter().find_map(|m| body.strip_prefix(m)) {
            let (item, dot) = match (item.strip_prefix("[ ] "), item.strip_prefix("[x] ")) {
                (Some(i), _) => (i, "○ "),
                (_, Some(i)) => (i, "● "),
                _ => (item, "· "),
            };
            out.extend(wrap(
                &inline(item, base, t),
                max,
                &format!("{indent}{dot}"),
                &format!("{indent}  "),
                mark,
            ));
        } else if let Some(quote) = body.strip_prefix('>') {
            let style = Style::new().fg(t.dim);
            out.extend(wrap(
                &inline(quote.trim_start(), style, t),
                max,
                "│ ",
                "│ ",
                Style::new().fg(t.rule),
            ));
        } else if body.starts_with('|') {
            out.push(Line::styled(fit(raw, max), base));
        } else {
            let digits = body.chars().take_while(char::is_ascii_digit).count();
            if (1..=3).contains(&digits) && body[digits..].starts_with(". ") {
                let first = format!("{indent}{}", &body[..digits + 2]);
                let rest = " ".repeat(first.len());
                out.extend(wrap(
                    &inline(&body[digits + 2..], base, t),
                    max,
                    &first,
                    &rest,
                    mark,
                ));
            } else {
                out.extend(wrap(&inline(body, base, t), max, &indent, &indent, base));
            }
        }
    }
    out
}

const WORDS: &str = " as async await break case catch class const continue crate def default defer do done echo elif \
else enum except export extends false fi final finally fn for from func function go if impl import in interface is \
lambda let loop match mod move mut new nil none None not null or package pass pub raise return select self Self \
static struct super switch then this throw trait true True False try type unsafe use var where while with yield ";

/// Four tones only: words of the language, strings, comments and the rest.
pub fn code(s: &str, lang: &str, t: &Theme) -> Vec<Span<'static>> {
    let hash = matches!(
        lang,
        "py" | "python" | "sh" | "bash" | "shell" | "toml" | "yaml" | "yml" | "rb" | "ruby"
    );
    let plain = Style::new().fg(t.soft);
    let mut out = vec![];
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        let (len, style) = if (hash && c == '#') || (!hash && rest.starts_with("//")) {
            (
                rest.len(),
                Style::new().fg(t.faint).add_modifier(Modifier::ITALIC),
            )
        } else if c == '"'
            || c == '`'
            || (c == '\'' && rest[1..].chars().skip(1).take(40).any(|c| c == '\''))
        {
            let mut escaped = false;
            let end = rest[1..].char_indices().find(|&(_, x)| {
                let hit = x == c && !escaped;
                escaped = x == '\\' && !escaped;
                hit
            });
            (
                end.map_or(rest.len(), |(i, _)| i + 2),
                Style::new().fg(t.sand),
            )
        } else if c.is_alphabetic() || c == '_' {
            let len = rest
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(rest.len());
            let known = len > 1 && WORDS.contains(&format!(" {} ", &rest[..len]));
            let style = if known {
                Style::new().fg(t.dim).add_modifier(Modifier::BOLD)
            } else if rest[len..].starts_with('(') {
                Style::new().fg(t.bone)
            } else {
                plain
            };
            (len, style)
        } else if c.is_ascii_digit() {
            let len = rest
                .find(|c: char| !c.is_alphanumeric() && c != '.' && c != '_')
                .unwrap_or(rest.len());
            (len, Style::new().fg(t.sand))
        } else {
            (
                c.len_utf8(),
                if c == ' ' {
                    plain
                } else {
                    Style::new().fg(t.dim)
                },
            )
        };
        out.push(Span::styled(rest[..len].to_string(), style));
        rest = &rest[len..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Colors, Mode};

    fn plain(text: &str, max: usize) -> Vec<String> {
        let t = Theme::new(Mode::Dark, Colors::True);
        render(text, max, &t)
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn marks_go_and_words_stay() {
        assert_eq!(
            plain(
                "## Plan\nUse **bold** and `code` in snake_case_name, 2 * 3 * 4.",
                80
            ),
            ["Plan", "Use bold and code in snake_case_name, 2 * 3 * 4."]
        );
        assert_eq!(
            plain("- one two three\n- b", 9),
            ["· one two", "  three", "· b"]
        );
        assert_eq!(plain("see [docs](http://x.y) now", 40), ["see docs now"]);
    }

    #[test]
    fn never_wider_than_asked() {
        let text = "日本語の長い文章です、とても長い。\n\nabcdefghijklmnopqrstuvwxyz\n```rust\nlet s = \"日本語日本語日本語\"; // x\n```\n1. 一二三四五六七八九十";
        for max in 6..40 {
            for l in plain(text, max) {
                assert!(width(&l) <= max, "{max}: {l:?}");
            }
        }
    }

    #[test]
    fn unfinished_marks_are_kept() {
        for s in [
            "**bo", "`x", "[a](b", "```", "'", "\"", "*", "日`", "[[a](b)",
        ] {
            plain(s, 20);
            code(s, "rust", &Theme::new(Mode::Dark, Colors::True));
        }
        assert_eq!(plain("a **bo", 20), ["a **bo"]);
    }
}
