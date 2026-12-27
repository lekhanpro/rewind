//! Puts values into a shell command so that they arrive as they are, whatever quotes stand around them. A value could
//! otherwise end the quotes, or be a command itself.

use std::ops::Range;

#[derive(Clone, Copy, PartialEq)]
enum In {
    Plain,
    /// Between backticks.
    Ticks,
    Single,
    /// `$'...'`
    Ansi,
    Double,
}

struct Heredoc {
    end: String,
    tabs: bool,
    /// Taken word for word.
    raw: bool,
}

/// Whether another program would read signs of the value as its own language, such as the `&` of `sed`, or a second shell a `$`. Not
/// where the value stands by itself, as in `V=... sh -c '... "$V"'`.
pub fn read_again(command: &str, places: &[(Range<usize>, String)]) -> bool {
    const READERS: [&str; 16] = [
        "sed", "awk", "gawk", "perl", "ruby", "python", "python3", "node", "php", "ssh", "sh",
        "bash", "zsh", "eval", "psql", "mysql",
    ];
    let words = |c: char| c.is_whitespace() || "'\"`;|&()".contains(c);
    let mut names = command
        .split(words)
        .map(|w| w.rsplit('/').next().unwrap_or(w));
    if !names.any(|w| READERS.contains(&w)) {
        return false;
    }
    let plain = |c: char| c.is_ascii_alphanumeric() || "_.+=:@%,-".contains(c);
    let alone = |at: &Range<usize>| {
        let before = command[..at.start]
            .rsplit(char::is_whitespace)
            .next()
            .unwrap_or("");
        let name = before.strip_suffix(['"', '\'']).unwrap_or(before);
        let after = command[at.end..].chars().next();
        let ends = after.is_none_or(|c| c.is_whitespace() || "'\";|&)".contains(c));
        let sets = name.strip_suffix('=').is_some_and(|n| {
            !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        });
        // Quotes that are open before this word belong to a program for somebody else.
        let open = |q: char| command[..at.start - before.len()].matches(q).count() % 2 == 1;
        ends && sets && !open('\'') && !open('"')
    };
    places
        .iter()
        .any(|(at, value)| !value.chars().all(plain) && !alone(at))
}

/// `places` are in order and do not overlap.
pub fn put(command: &str, places: &[(Range<usize>, String)]) -> String {
    let mut out = String::new();
    let mut places = places.iter().peekable();
    let mut state = vec![In::Plain];
    let mut waiting: Vec<Heredoc> = vec![];
    // The text of the first of `waiting` is being read.
    let mut inside = false;
    let mut at = 0;
    while at < command.len() {
        if let Some((place, value)) = places.next_if(|(p, _)| p.start == at) {
            let quoted = match waiting.first().filter(|_| inside) {
                Some(here) if here.raw => value.clone(),
                Some(_) => escaped(value, "\\$`"),
                None => quote(value, state.last().copied().unwrap_or(In::Plain)),
            };
            out.push_str(&quoted);
            at = place.end;
            continue;
        }
        let rest = &command[at..];
        let mut step = rest.chars().next().map_or(1, char::len_utf8);
        let now = state.last().copied().unwrap_or(In::Plain);
        if inside {
            let line = rest.lines().next().unwrap_or_default();
            let starts = at == 0 || command[..at].ends_with('\n');
            let here = &waiting[0];
            let line = if here.tabs {
                line.trim_start_matches('\t')
            } else {
                line
            };
            if starts && line == here.end {
                waiting.remove(0);
                inside = !waiting.is_empty();
                step = rest.find('\n').map_or(rest.len(), |i| i + inside as usize);
            }
            out.push_str(&rest[..step]);
            at += step;
            continue;
        }
        match (now, rest.as_bytes()[0]) {
            (In::Single, b'\'') | (In::Ansi, b'\'') | (In::Double, b'"') => drop(state.pop()),
            (In::Single, _) => {}
            // What is escaped does nothing.
            (_, b'\\') => step += rest[1..].chars().next().map_or(0, char::len_utf8),
            (In::Ansi, _) => {}
            (In::Ticks, b'`') => drop(state.pop()),
            (_, b'`') => state.push(In::Ticks),
            (_, b'$') if rest.starts_with("$(") => {
                state.push(In::Plain);
                step = 2;
            }
            (In::Double, _) => {}
            (_, b'$') if rest.starts_with("$'") => {
                state.push(In::Ansi);
                step = 2;
            }
            (_, b'\'') => state.push(In::Single),
            (_, b'"') => state.push(In::Double),
            (_, b'(') => state.push(In::Plain),
            (In::Plain, b')') if state.len() > 1 => drop(state.pop()),
            (_, b'#') if at == 0 || command[..at].ends_with([' ', '\t', '\n', ';']) => {
                // Up to a place, which is then put in as if nothing stood around it.
                let end = rest.find('\n').unwrap_or(rest.len());
                let next = places.peek().map_or(end, |(p, _)| p.start - at);
                step = end.min(next).max(1);
            }
            (_, b'<') if rest.starts_with("<<<") => step = 3,
            (_, b'<') if rest.starts_with("<<") => {
                let (here, length) = heredoc(&rest[2..]);
                waiting.extend(here);
                step = 2 + length;
            }
            (_, b'\n') => inside = !waiting.is_empty(),
            _ => {}
        }
        // Never over a place that comes in between.
        if let Some((place, _)) = places.peek() {
            step = step.min(place.start - at);
        }
        out.push_str(&rest[..step]);
        at += step;
    }
    out
}

/// What comes after `<<`: the word that ends it, and how much of the text says so.
fn heredoc(rest: &str) -> (Option<Heredoc>, usize) {
    let tabs = rest.starts_with('-');
    let mut length = tabs as usize;
    length += rest[length..].len() - rest[length..].trim_start_matches([' ', '\t']).len();
    let word = &rest[length..];
    let (end, raw, used) = match word.chars().next() {
        Some(q @ ('\'' | '"')) => match word[1..].split_once(q) {
            Some((end, _)) => (end.to_string(), true, end.len() + 2),
            None => return (None, length),
        },
        _ => {
            let used = word
                .find(|c: char| c.is_whitespace() || ";&|<>()".contains(c))
                .unwrap_or(word.len());
            let raw = word[..used].contains('\\');
            (word[..used].replace('\\', ""), raw, used)
        }
    };
    let here = (!end.is_empty()).then_some(Heredoc { end, tabs, raw });
    (here, length + used)
}

fn quote(value: &str, now: In) -> String {
    let fine = |c: char| c.is_ascii_alphanumeric() || "_./+=:@%,-".contains(c);
    if value.chars().all(fine) {
        return value.into();
    }
    match now {
        In::Plain | In::Ticks => format!("'{}'", value.replace('\'', r"'\''")),
        In::Single => value.replace('\'', r"'\''"),
        In::Ansi => escaped(value, "\\'"),
        In::Double => escaped(value, "\\\"$`"),
    }
}

fn escaped(value: &str, signs: &str) -> String {
    let mut out = String::new();
    for c in value.chars() {
        if signs.contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a real shell makes of it.
    fn run(command: &str, value: &str) -> String {
        let places: Vec<_> = command
            .match_indices("@@")
            .map(|(at, _)| (at..at + 2, value.to_string()))
            .collect();
        let command = put(command, &places);
        let out = std::process::Command::new("bash")
            .args(["-c", &command])
            .output()
            .unwrap();
        assert!(out.status.success(), "{command}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    #[test]
    fn values_arrive_as_they_are() {
        const P: &str = "printf '%s\\n'";
        for value in [
            "plain-1",
            "a'b\"c",
            "$HOME `id` $(id)",
            "back\\slash\\",
            "two  words;#&|",
            "don't",
        ] {
            for command in [
                format!("{P} @@"),
                format!("{P} '@@'"),
                format!("{P} \"@@\""),
                format!("X=@@ && {P} \"$X\""),
                format!("# don't mind\n{P} @@"),
                format!("{P} \"$({P} \"@@\")\""),
                format!("{P} \"$({P} @@)\""),
                format!("({P} '@@')"),
                "cat <<EOF\n@@\nEOF".into(),
                "cat <<'EOF' && true\n@@\nEOF\n".into(),
                "cat <<-EOF\n\t@@\n\tEOF\n: '".to_string() + "x'",
            ] {
                assert_eq!(run(&command, value), format!("{value}\n"), "{command}");
            }
        }
        // Two in one, with a heredoc before the second.
        let two = "cat <<'E'\nit's @@\nE\necho \"@@\"";
        assert_eq!(run(two, "$x"), "it's $x\n$x\n");
        assert_eq!(run("echo é '@@' # @@", "a b"), "é a b\n");
    }

    #[test]
    fn a_program_that_reads_the_value_again_is_noticed() {
        let again = |command: &str, value: &str| {
            let at = command.find("@@").unwrap();
            read_again(command, &[(at..at + 2, value.to_string())])
        };
        assert!(again("sed -i 's|^P=.*|P=@@|' .env", "ab&cd"));
        assert!(again("sh -c 'printf %s \"@@\" > out'", "p$w9"));
        assert!(again("ssh host \"echo @@\"", "a b"));
        // Nothing in it that means anything to anybody.
        assert!(!again("sed -i 's|^P=.*|P=@@|' .env", "abcd-12.3"));
        assert!(!again("V=@@ sh -c 'printf %s \"$V\" > out'", "p$w9&"));
        assert!(!again("V='@@' sh -c 'printf %s \"$V\"'", "p$w9&"));
        assert!(again("sh -c 'V=@@ run'", "p$w9&"));
        assert!(!again("printf %s @@ > out", "p$w9&"));
        assert!(!again("curl -u me:@@ https://x", "p$w9&"));
    }
}
