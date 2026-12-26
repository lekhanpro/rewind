//! Light markdown and code colouring. Input is already cleaned.

use crate::{
    clean::char_width,
    row::{Join, Row, Styled, chop, spans, styled, wrap},
    theme::Theme,
};
use ratatui::{
    style::{Modifier, Style},
    text::Span,
};

fn inline(s: &str, base: Style, t: &Theme) -> Styled {
    let mut out = vec![];
    let mut rest = s;
    let mut prev = ' ';
    'next: while let Some(c) = rest.chars().next() {
        for (mark, style) in [
            ("`", base.fg(t.warm)),
            ("**", base.add_modifier(Modifier::BOLD)),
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
            // Where it leads, unless the text says that already.
            let to = rest[mid + 2..mid + end].split(' ').next().unwrap_or("");
            let same = |s: &str| {
                s.trim_start_matches("https://")
                    .trim_start_matches("http://")
                    .trim_end_matches('/')
                    .to_string()
            };
            if !to.is_empty() && same(to) != same(&rest[1..mid]) {
                out.extend(styled(&format!(" ({to})"), t.faint()));
            }
            rest = &rest[mid + end + 1..];
            continue;
        }
        out.push((c, base));
        prev = c;
        rest = &rest[c.len_utf8()..];
    }
    out
}

pub fn render(text: &str, max: usize, t: &Theme) -> Vec<Row> {
    let base = t.text();
    let mark = t.faint();
    let mut out: Vec<Row> = vec![];
    let mut fence: Option<String> = None;
    let mut table: Vec<&str> = vec![];
    let blank = |out: &mut Vec<Row>| {
        if out.last().is_some_and(|l| !l.spans.is_empty()) {
            out.push(Row::default());
        }
    };
    let mut lines = text.trim_end().lines().peekable();
    while let Some(raw) = lines.next() {
        let body = raw.trim_start();
        if fence.is_none() && body.starts_with('|') {
            table.push(body);
            if !lines
                .peek()
                .is_some_and(|l| l.trim_start().starts_with('|'))
            {
                out.extend(grid(&std::mem::take(&mut table), max, t));
            }
            continue;
        }
        if let Some(lang) = body.strip_prefix("```") {
            fence = match fence {
                Some(_) => None,
                None => Some(lang.trim().to_string()),
            };
            continue;
        }
        if let Some(lang) = &fence {
            let line: Styled = code(raw, lang, t)
                .iter()
                .flat_map(|s| styled(&s.content, s.style))
                .collect();
            for (i, part) in chop(&line, max.saturating_sub(2)).into_iter().enumerate() {
                let mut row = Row::new(spans(&part)).indent(2);
                row.join = if i == 0 { Join::Line } else { Join::Glue };
                out.push(row);
            }
            continue;
        }
        let indent = " ".repeat((raw.len() - body.len()).min(8));
        let hashes = body.chars().take_while(|&c| c == '#').count();
        if body.is_empty() {
            blank(&mut out);
        } else if (1..=6).contains(&hashes) && body[hashes..].starts_with(' ') {
            blank(&mut out);
            out.extend(wrap(
                &inline(body[hashes..].trim(), t.strong(), t),
                max,
                "",
                "",
                mark,
            ));
        } else if body.len() >= 3 && body.chars().all(|c| c == '-') {
            out.push(Row::text("─".repeat(max.min(24)), Style::new().fg(t.rule)));
        } else if let Some(item) = ["- ", "* ", "+ "].iter().find_map(|m| body.strip_prefix(m)) {
            let (item, dot) = match (item.strip_prefix("[ ] "), item.strip_prefix("[x] ")) {
                (Some(i), _) => (i, "○ "),
                (_, Some(i)) => (i, "● "),
                _ => (item, "· "),
            };
            let (first, rest) = (format!("{indent}{dot}"), format!("{indent}  "));
            out.extend(wrap(&inline(item, base, t), max, &first, &rest, mark));
        } else if let Some(quote) = body.strip_prefix('>') {
            let style = t.dim().add_modifier(Modifier::ITALIC);
            out.extend(wrap(
                &inline(quote.trim_start(), style, t),
                max,
                "  ",
                "  ",
                mark,
            ));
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

/// A table as aligned columns under a quiet header. One that does not fit is wrapped as plain text.
fn grid(lines: &[&str], max: usize, t: &Theme) -> Vec<Row> {
    let cells = |l: &str| -> Vec<String> {
        let l = l.trim().trim_start_matches('|');
        l.strip_suffix('|')
            .unwrap_or(l)
            .split('|')
            .map(|c| c.trim().to_string())
            .collect()
    };
    let rule = |c: &[String]| {
        c.iter()
            .all(|c| !c.is_empty() && c.chars().all(|c| "-: ".contains(c)))
    };
    let all: Vec<Vec<String>> = lines.iter().map(|l| cells(l)).collect();
    let headed = all.get(1).is_some_and(|c| rule(c));
    let rows: Vec<Vec<Styled>> = all
        .iter()
        .filter(|c| !rule(c))
        .enumerate()
        .map(|(i, r)| {
            let base = if headed && i == 0 { t.dim() } else { t.text() };
            r.iter().map(|c| inline(c, base, t)).collect()
        })
        .collect();
    let wide = |c: &Styled| c.iter().map(|c| char_width(c.0)).sum::<usize>();
    let n = rows.iter().map(Vec::len).max().unwrap_or(0);
    let cols: Vec<usize> = (0..n)
        .map(|i| {
            rows.iter()
                .filter_map(|r| r.get(i))
                .map(wide)
                .max()
                .unwrap_or(0)
        })
        .collect();
    let total = cols.iter().sum::<usize>() + n.saturating_sub(1) * 3;
    if total > max {
        return lines
            .iter()
            .flat_map(|l| wrap(&styled(l, t.text()), max, "", "  ", t.text()))
            .collect();
    }
    let mut out = vec![];
    for (i, r) in rows.iter().enumerate() {
        let mut line: Styled = vec![];
        for (k, c) in r.iter().enumerate() {
            line.extend_from_slice(c);
            if k + 1 < r.len() {
                line.extend(styled(&" ".repeat(cols[k] - wide(c) + 3), t.text()));
            }
        }
        out.push(Row::new(spans(&line)));
        if headed && i == 0 {
            out.push(Row::text("─".repeat(total), Style::new().fg(t.rule)));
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
    let plain = t.text();
    let mut out = vec![];
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        let (len, style) = if (hash && c == '#') || (!hash && rest.starts_with("//")) {
            (rest.len(), t.faint().add_modifier(Modifier::ITALIC))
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
                Style::new().fg(t.warm),
            )
        } else if c.is_alphabetic() || c == '_' {
            let len = rest
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(rest.len());
            let known = len > 1 && WORDS.contains(&format!(" {} ", &rest[..len]));
            let style = if known {
                t.strong()
            } else if rest[len..].starts_with('(') {
                t.text()
            } else {
                plain
            };
            (len, style)
        } else if c.is_ascii_digit() {
            let len = rest
                .find(|c: char| !c.is_alphanumeric() && c != '.' && c != '_')
                .unwrap_or(rest.len());
            (len, Style::new().fg(t.warm))
        } else {
            (c.len_utf8(), if c == ' ' { plain } else { t.dim() })
        };
        out.push(Span::styled(rest[..len].to_string(), style));
        rest = &rest[len..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clean::width;
    use crate::theme::{Colors, Mode};

    fn plain(text: &str, max: usize) -> Vec<String> {
        let t = Theme::new(Mode::Dark, Colors::True);
        render(text, max, &t).iter().map(Row::plain).collect()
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
        assert_eq!(
            plain("see [docs](http://x.y) now", 40),
            ["see docs (http://x.y) now"]
        );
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

    #[test]
    fn tables_line_up() {
        assert_eq!(
            plain("| a | long |\n|---|---|\n| 日本 | `b` |", 40),
            ["a      long", "───────────", "日本   b"]
        );
        assert!(
            plain("| aaaaaa | bbbbbb |", 8)
                .iter()
                .all(|l| width(l) <= 8)
        );
    }
}
