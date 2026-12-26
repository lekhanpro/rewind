//! Putting what the user typed after a command into its text.

/// Files written for other tools keep that tool's meaning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Style {
    /// `$0` is the first argument, and a missing one stays as written.
    Claude,
    /// `$1` is the first argument, a missing one is empty, and the highest number takes the rest of the line.
    /// OpenCode, Codex and our own files.
    Plain,
}

/// A hostile file could repeat a long argument many times.
const MAX_OUT: usize = 400_000;

/// Words as a shell would split them, with where each one starts. A quote that is never closed runs to the end.
fn words(text: &str) -> Vec<(usize, String)> {
    let mut out: Vec<(usize, String)> = vec![];
    let mut open = false;
    let mut quote = None;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if quote.is_none() && c.is_whitespace() {
            open = false;
            continue;
        }
        if !open {
            out.push((i, String::new()));
            open = true;
        }
        let word = &mut out.last_mut().expect("just added").1;
        match (quote, c) {
            (Some(q), c) if q == c => quote = None,
            // An apostrophe inside a word, as in "don't", is only a letter.
            (None, '"') => quote = Some(c),
            (None, '\'') if word.is_empty() => quote = Some(c),
            (None | Some('"'), '\\') if chars.peek().is_some_and(|n| matches!(n.1, '"' | '\\')) => {
                word.push(chars.next().expect("just seen").1);
            }
            _ => word.push(c),
        }
    }
    out
}

/// Gets a line for the shell, and gives what goes in its place. None leaves it to the model to run it.
pub(crate) type Shell<'a> = &'a mut dyn FnMut(&str) -> Option<String>;

struct Fill<'a> {
    raw: &'a str,
    words: Vec<(usize, String)>,
    names: &'a [String],
    vars: &'a [(&'a str, String)],
    style: Style,
    highest: usize,
    used: bool,
    shell: Shell<'a>,
    /// Nothing is put in.
    bare: bool,
}

/// The lines for the shell, as written.
pub(crate) fn shell_lines(body: &str) -> Vec<String> {
    let mut out = vec![];
    let mut keep = |line: &str| {
        out.push(line.to_string());
        None
    };
    let mut f = Fill {
        raw: "",
        words: vec![],
        names: &[],
        vars: &[],
        style: Style::Claude,
        highest: 0,
        used: false,
        shell: &mut keep,
        bare: true,
    };
    f.run(body, &mut String::new(), true);
    out
}

pub(crate) fn fill(
    body: &str,
    raw: &str,
    names: &[String],
    vars: &[(&str, String)],
    style: Style,
    shell: Shell,
) -> String {
    let raw = raw.trim();
    let mut f = Fill {
        raw,
        words: words(raw),
        names,
        vars,
        style,
        highest: 0,
        used: false,
        shell,
        bare: false,
    };
    if style == Style::Plain {
        let marks = body.match_indices('$');
        f.highest = marks
            .filter_map(|(i, _)| number(&body[i + 1..]).map(|n| n.0))
            .filter(|n| *n <= 9)
            .max()
            .unwrap_or(0);
    }
    let mut out = String::new();
    f.run(body, &mut out, true);
    if out.len() > MAX_OUT {
        let mut end = MAX_OUT;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
        out.push_str("\n[The rest was cut.]");
    } else if !f.used && !raw.is_empty() {
        let label = match style {
            Style::Claude => "ARGUMENTS: ",
            Style::Plain => "",
        };
        out = format!("{}\n\n{label}{raw}", out.trim_end());
    }
    out
}

impl Fill<'_> {
    fn run(&mut self, text: &str, out: &mut String, commands: bool) {
        let mut rest = text;
        while let Some(at) = rest.find(['$', '\\', '!', '`']) {
            if out.len() > MAX_OUT {
                return;
            }
            out.push_str(&rest[..at]);
            let before = text[..text.len() - rest.len() + at].chars().next_back();
            rest = &rest[at..];
            if let Some(after) = rest.strip_prefix('\\') {
                if let Some(more) = after.strip_prefix('\\') {
                    out.push_str("\\\\");
                    rest = more;
                } else if after.starts_with('$') && self.mark(after).is_some() {
                    out.push('$');
                    rest = &after[1..];
                } else {
                    out.push('\\');
                    rest = after;
                }
            } else if rest.starts_with('$') {
                match self.mark(rest) {
                    Some((len, value)) => {
                        self.used |= !rest.starts_with("${");
                        out.push_str(&value);
                        rest = &rest[len..];
                    }
                    None => {
                        out.push('$');
                        rest = &rest[1..];
                    }
                }
            } else if let Some(after) = rest.strip_prefix("```!").filter(|_| commands) {
                // The block without its end, if it has one.
                let block = after.split_once("\n```");
                let ran = block.filter(|(b, _)| !b.trim().is_empty());
                let ran = ran.and_then(|(block, left)| {
                    let mut lines = String::new();
                    self.run(block, &mut lines, false);
                    Some(((self.shell)(lines.trim())?, left))
                });
                match ran {
                    Some((output, left)) => {
                        out.push_str(&output);
                        rest = left;
                    }
                    None => {
                        out.push_str("Run this and use its output:\n```sh");
                        rest = after;
                    }
                }
            } else if let Some((line, after)) = rest
                .strip_prefix("!`")
                .filter(|_| commands && before.is_none_or(char::is_whitespace))
                .and_then(|r| r.split_once('`'))
                .filter(|(l, _)| !l.is_empty() && !l.contains('\n'))
            {
                let mut filled = String::new();
                self.run(line, &mut filled, false);
                match (self.shell)(&filled) {
                    Some(output) => out.push_str(&output),
                    None => out.push_str(&format!("(run `{filled}` and use its output)")),
                }
                rest = after;
            } else {
                out.push_str(&rest[..1]);
                rest = &rest[1..];
            }
        }
        out.push_str(rest);
    }

    /// What starts here, if it is one of ours: its length and what goes there.
    fn mark(&self, text: &str) -> Option<(usize, String)> {
        if self.bare {
            return None;
        }
        let after = &text[1..];
        if let Some(inner) = after.strip_prefix('{') {
            let name = &inner[..inner.find('}')?];
            let (_, value) = self.vars.iter().find(|v| v.0 == name)?;
            return Some((name.len() + 3, value.clone()));
        }
        let ends = |t: &str| !t.starts_with(|c: char| c.is_alphanumeric() || c == '_');
        if let Some(rest) = after.strip_prefix("ARGUMENTS") {
            let index = rest
                .strip_prefix('[')
                .and_then(number)
                .filter(|(_, len)| rest[1 + len..].starts_with(']'));
            if let Some((n, len)) = index {
                let whole = 10 + len + 2;
                let value = self.words.get(n).map(|w| w.1.clone());
                return Some((whole, value.unwrap_or_else(|| text[..whole].into())));
            }
            return ends(rest).then(|| (10, self.raw.into()));
        }
        if let Some((n, len)) = number(after) {
            let literal = text[..1 + len].to_string();
            let value = match self.style {
                Style::Claude => self.words.get(n).map_or(literal, |w| w.1.clone()),
                // Prices and the like.
                Style::Plain if n == 0 || n > 9 => return None,
                Style::Plain if n == self.highest && self.words.len() > n => {
                    self.raw[self.words[n - 1].0..].into()
                }
                Style::Plain => self.words.get(n - 1).map_or(String::new(), |w| w.1.clone()),
            };
            return Some((1 + len, value));
        }
        let (i, name) = (self.names.iter().enumerate())
            .filter(|(_, n)| after.strip_prefix(n.as_str()).is_some_and(ends))
            .max_by_key(|(_, n)| n.len())?;
        let value = self.words.get(i).map_or(String::new(), |w| w.1.clone());
        Some((1 + name.len(), value))
    }
}

fn number(text: &str) -> Option<(usize, usize)> {
    let len = text.bytes().take_while(u8::is_ascii_digit).count();
    (1..=3)
        .contains(&len)
        .then(|| (text[..len].parse().unwrap_or(0), len))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claude(body: &str, raw: &str) -> String {
        let names = ["from".to_string(), "fromage".to_string()];
        let vars = [("DIR", "/d".into())];
        fill(body, raw, &names, &vars, Style::Claude, &mut |_| None)
    }
    fn plain(body: &str, raw: &str) -> String {
        fill(body, raw, &[], &[], Style::Plain, &mut |_| None)
    }

    #[test]
    fn claude_style() {
        assert_eq!(claude("a $0 b $1 c $2", "\"x y\" z"), "a x y b z c $2");
        assert_eq!(claude("[$ARGUMENTS]", " a  'b' "), "[a  'b']");
        assert_eq!(claude("$ARGUMENTS[1] $ARGUMENTS[x]", "a b"), "b a b[x]");
        assert_eq!(
            claude("$from/$fromage/$fro $ARGUMENTSX", "a b"),
            "a/b/$fro $ARGUMENTSX"
        );
        assert_eq!(
            claude(r"\$1.00 \\$0 \$x \$from", "a"),
            r"$1.00 \\a \$x $from"
        );
        assert_eq!(claude("do it", "now"), "do it\n\nARGUMENTS: now");
        assert_eq!(claude("${DIR}/x ${NO}", ""), "/d/x ${NO}");
        // Values are not read again.
        assert_eq!(claude("$0", "'$1 !`x`' b"), "$1 !`x`");
    }

    #[test]
    fn plain_style() {
        assert_eq!(plain("fix $1 then $2", "a b c d"), "fix a then b c d");
        assert_eq!(plain("[$1][$2]", "a"), "[a][]");
        assert_eq!(plain("costs $100 and $0", ""), "costs $100 and $0");
        assert_eq!(plain("do it\n", "don't stop"), "do it\n\ndon't stop");
        assert_eq!(plain("$2", "a \"b c"), "b c");
    }

    #[test]
    fn commands_are_left_to_the_model() {
        assert_eq!(
            claude("see !`git log $0`.", "x"),
            "see (run `git log x` and use its output)."
        );
        assert_eq!(claude("K=!`x` !`` !`a\nb`", ""), "K=!`x` !`` !`a\nb`");
        assert_eq!(
            claude("```!\nls\n```", ""),
            "Run this and use its output:\n```sh\nls\n```"
        );
    }

    #[test]
    fn outputs_take_the_place_of_commands() {
        let body = "On !`git log $0`:\n```!\nls $0\npwd\n```\nK=!`no` !`skip`";
        assert_eq!(shell_lines(body), ["git log $0", "ls $0\npwd", "skip"]);
        let mut seen = vec![];
        let mut shell = |line: &str| {
            seen.push(line.to_string());
            (line != "skip").then(|| "$0 !`x`".into())
        };
        let out = fill(body, "a", &[], &[], Style::Claude, &mut shell);
        // What a command prints is not read again.
        assert_eq!(
            out,
            "On $0 !`x`:\n$0 !`x`\nK=!`no` (run `skip` and use its output)"
        );
        assert_eq!(seen, ["git log a", "ls a\npwd", "skip"]);
        assert_eq!(shell_lines("```!\nls"), [""; 0]);
    }

    #[test]
    fn hostile_text_stays_small_and_does_not_panic() {
        let out = claude(&"$ARGUMENTS".repeat(6_000), &"é".repeat(30_000));
        assert!(out.len() < MAX_OUT + 100);
        let bits = [
            "$",
            "\\",
            "!",
            "`",
            "1",
            "ARGUMENTS",
            "[",
            "]",
            "{",
            "}",
            "é",
            " ",
            "from",
            "\n",
            "DIR",
            "\"",
            "'",
        ];
        let mut seed = 3u64;
        let mut random = |n| {
            let mut t = String::new();
            for _ in 0..n {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                t.push_str(bits[(seed >> 33) as usize % bits.len()]);
            }
            t
        };
        for _ in 0..20_000 {
            let (body, raw) = (random(14), random(6));
            claude(&body, &raw);
            plain(&body, &raw);
        }
    }
}
