//! Light markdown and code colouring. Input is already cleaned.

use crate::{
    clean::{char_width, width},
    row::{Row, Styled, folded, styled, wrap},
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
            ("~~", base.add_modifier(Modifier::CROSSED_OUT)),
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
            let rows = folded(&line, max.saturating_sub(2));
            out.extend(rows.into_iter().map(|r| r.indent(2)));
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

/// Text that is still coming in, as it will look once its last line is complete: marks that wait for their other half are
/// taken as closed, and what could still become something else is left out. So nothing moves when the rest arrives.
pub fn settled(text: &str) -> String {
    let start = text.rfind('\n').map_or(0, |i| i + 1);
    let (whole, last) = text.split_at(start);
    let body = last.trim_start();
    let fenced = |t: &str| {
        t.lines()
            .filter(|l| l.trim_start().starts_with("```"))
            .count()
            % 2
            == 1
    };
    // The widths of a table depend on whole rows.
    let row = body.starts_with('|') && !fenced(whole);
    let number = body.trim_end_matches('.');
    let mark = !body.is_empty()
        && (body.chars().all(|c| "-*+#>`~_| =:[]".contains(c))
            || !number.is_empty() && number.chars().all(|c| c.is_ascii_digit()));
    if row || mark {
        return whole.trim_end().into();
    }
    if fenced(whole) {
        return text.into();
    }
    let mut out = String::from(last);
    // A link shows its name until it is known where it leads.
    if let Some(mid) = out.rfind("](")
        && !out[mid..].contains(')')
        && let Some(from) = out[..mid].rfind('[')
    {
        out = format!("{}{}", &out[..from], &out[from + 1..mid]);
    }
    let mut open: Vec<&str> = vec![];
    let mut at = 0;
    let mut prev = ' ';
    while let Some(c) = out[at..].chars().next() {
        let rest = &out[at..];
        let code = open.last() == Some(&"`");
        let found = ["`", "**", "~~", "*"]
            .into_iter()
            .find(|m| rest.starts_with(m) && (!code || *m == "`"));
        let Some(m) = found else {
            prev = c;
            at += c.len_utf8();
            continue;
        };
        let next = rest[m.len()..].chars().next();
        match open.last() {
            Some(o) if *o == m => drop(open.pop()),
            // 2 * 3 is none.
            _ if next == Some(' ') || m != "`" && prev.is_alphanumeric() => {}
            _ => open.push(m),
        }
        prev = 'x';
        at += m.len();
    }
    while let Some(m) = open.pop() {
        match out.strip_suffix(m) {
            // Nothing stands in it yet.
            Some(rest) => out.truncate(rest.len()),
            None => {
                out.truncate(out.trim_end().len());
                out += m;
            }
        }
    }
    format!("{whole}{out}")
}

#[cfg(test)]
#[test]
fn what_is_still_coming_looks_as_it_will() {
    for (text, want) in [
        ("The **once per li", "The **once per li**"),
        ("The **", "The "),
        ("It calls `Cart.", "It calls `Cart.`"),
        ("**a `b", "**a `b`**"),
        ("2 * 3", "2 * 3"),
        ("see [the notes](https://ex", "see the notes"),
        ("done\n-", "done"),
        ("done\n12.", "done"),
        ("| a | b |\n|---|---|\n| 1 | tw", "| a | b |\n|---|---|"),
        ("```\na * b `", "```\na * b `"),
        ("**all** of it", "**all** of it"),
    ] {
        assert_eq!(settled(text), want);
    }
}

/// A table as aligned columns under a quiet header. Where it is too wide, the widest columns give way and wrap; with too many of them,
/// each row becomes a small list.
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
    // 0 left, 1 centre, 2 right.
    let side = |k: usize| {
        let mark = all.get(1).filter(|_| headed).and_then(|r| r.get(k));
        mark.map_or(0, |m| match (m.starts_with(':'), m.ends_with(':')) {
            (true, true) => 1,
            (false, true) => 2,
            _ => 0,
        })
    };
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
    let mut cols: Vec<usize> = (0..n)
        .map(|i| {
            rows.iter()
                .filter_map(|r| r.get(i))
                .map(wide)
                .max()
                .unwrap_or(0)
        })
        .collect();
    let gaps = n.saturating_sub(1) * 3;
    let sum = |c: &[usize]| c.iter().sum::<usize>() + gaps;
    const LEAST: usize = 8;
    while sum(&cols) > max {
        let Some(widest) = (0..n).max_by_key(|&k| cols[k]).filter(|&k| cols[k] > LEAST) else {
            return listed(&rows, headed, max, t);
        };
        cols[widest] -= 1;
    }
    let total = sum(&cols);
    let mut out = vec![];
    for (i, r) in rows.iter().enumerate() {
        let cells: Vec<Vec<Row>> = r
            .iter()
            .enumerate()
            .map(|(k, c)| wrap(c, cols[k].max(2), "", "", t.text()))
            .collect();
        let high = cells.iter().map(Vec::len).max().unwrap_or(0);
        for y in 0..high {
            let mut line: Vec<Span<'static>> = vec![];
            for (k, c) in cells.iter().enumerate() {
                let part = c.get(y).map(|r| r.spans.clone()).unwrap_or_default();
                let used: usize = part.iter().map(|s| width(&s.content)).sum();
                let left = cols[k].saturating_sub(used);
                let before = [0, left / 2, left][side(k)];
                line.push(Span::raw(" ".repeat(before)));
                line.extend(part);
                if k + 1 < cells.len() {
                    line.push(Span::raw(" ".repeat(left - before + 3)));
                }
            }
            line.retain(|s| !s.content.is_empty());
            out.push(Row::new(line));
        }
        if headed && i == 0 {
            out.push(Row::text("─".repeat(total), Style::new().fg(t.rule)));
        } else if high > 1 && i + 1 < rows.len() {
            out.push(Row::default());
        }
    }
    out
}

/// A table with too many columns: a small list for each of its rows.
fn listed(rows: &[Vec<Styled>], headed: bool, max: usize, t: &Theme) -> Vec<Row> {
    let (head, body) = match rows.split_first() {
        Some((head, body)) if headed => (Some(head), body),
        _ => (None, rows),
    };
    let mut out = vec![];
    for (i, r) in body.iter().enumerate() {
        if i > 0 {
            out.push(Row::default());
        }
        for (k, c) in r.iter().enumerate().filter(|c| !c.1.is_empty()) {
            let mut line = head.and_then(|h| h.get(k)).cloned().unwrap_or_default();
            if !line.is_empty() {
                line.extend(styled("  ", t.dim()));
            }
            line.extend_from_slice(c);
            out.extend(wrap(&line, max, "", "  ", t.text()));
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

#[cfg(test)]
mod wide {
    use super::*;
    use crate::{Colors, Mode};

    #[test]
    fn a_table_that_does_not_fit_stays_a_table() {
        let t = Theme::new(Mode::Dark, Colors::True);
        let text = "| File | What it does | Lines |\n|:--|:--|--:|\n| `a.py` | Checks both of them with prices of whole cents | 120 |\n| b.py | Prints | 7 |";
        let rows: Vec<String> = render(text, 40, &t).iter().map(Row::plain).collect();
        assert!(rows.iter().all(|r| width(r) <= 40), "{rows:#?}");
        assert!(
            !rows.iter().any(|r| r.contains('|') || r.contains('`')),
            "{rows:#?}"
        );
        // Numbers stand at the right.
        assert!(
            rows.last().unwrap().trim_end().ends_with("    7"),
            "{rows:#?}"
        );
        let many = format!(
            "|{}\n|{}\n|{}",
            " head |".repeat(12),
            "--|".repeat(12),
            " cell |".repeat(12)
        );
        let rows: Vec<String> = render(&many, 40, &t).iter().map(Row::plain).collect();
        assert_eq!(rows.len(), 12);
        assert_eq!(rows[0], "head  cell");
    }

    #[test]
    fn long_code_breaks_after_a_word_and_copies_whole() {
        let t = Theme::new(Mode::Dark, Colors::True);
        let code = "    total = price * quantity if quantity > minimum else 0";
        let rows = render(&format!("```py\n{code}\n```"), 40, &t);
        assert!(rows.len() > 1 && rows.iter().all(|r| r.width() <= 40));
        let whole: String = rows
            .iter()
            .map(|r| r.plain().chars().skip(r.lead as usize).collect::<String>())
            .collect();
        assert_eq!(whole, code);
        assert!(rows[0].plain().ends_with(' '), "{:?}", rows[0].plain());
    }
}
