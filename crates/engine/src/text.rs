//! Cutting text without breaking characters.

pub fn head(s: &str, max: usize) -> &str {
    let mut end = max.min(s.len());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub fn tail(s: &str, max: usize) -> &str {
    let mut start = s.len().saturating_sub(max);
    while !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

/// Keeps the start and the end, where commands say what they did and how it went.
pub fn cut_middle(s: String, max: usize) -> String {
    if s.len() <= max {
        return s;
    }
    let (a, b) = (head(&s, max / 2), tail(&s, max / 2));
    let gone = s.len() - a.len() - b.len();
    format!("{a}\n[... {gone} bytes cut ...]\n{b}")
}

/// 150000 as "150,000".
pub fn thousands(n: usize) -> String {
    let n = n.to_string();
    let mut out = String::new();
    for (i, c) in n.chars().enumerate() {
        if i > 0 && (n.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// One line without control characters, at most `max` characters.
pub fn one_line(s: &str, max: usize) -> String {
    let flat = s
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let mut out: String = flat.chars().take(max.saturating_sub(3)).collect();
    out.truncate(out.trim_end().len());
    out + "..."
}

/// The last lines that say something, whole and joined into one line of about `max` characters.
pub fn last_lines(s: &str, max: usize) -> String {
    let mut out: Vec<String> = vec![];
    let mut room = max;
    for line in plain(s).lines().rev() {
        // A progress bar draws over itself.
        let line = one_line(line.trim_end().rsplit('\r').next().unwrap_or(""), max);
        let len = line.chars().count();
        // Neither empty lines nor rulers.
        if !line.chars().any(char::is_alphanumeric) {
            continue;
        }
        if len > room {
            break;
        }
        room = room.saturating_sub(len + 3);
        out.push(line);
    }
    out.reverse();
    out.join(" | ")
}

/// Without the escape sequences for colours and the cursor.
pub fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
        } else if chars.next_if_eq(&'[').is_some() {
            chars.by_ref().find(|c| ('@'..='~').contains(c));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_on_character_boundaries() {
        assert_eq!(head("aé", 2), "a");
        assert_eq!(tail("éa", 2), "a");
        assert!(cut_middle("é".repeat(100), 21).contains("bytes cut"));
        assert_eq!(one_line("a\n\tb\x1b[31m  c", 60), "a b [31m c");
        assert_eq!(one_line("hello world", 9), "hello...");
    }

    #[test]
    fn last_lines_are_whole() {
        let s = "first line\n\nassert 1 == 2\n-------\n\x1b[31mFAILED\x1b[0m (1 failure)\n\n  \n";
        assert_eq!(
            last_lines(s, 100),
            "first line | assert 1 == 2 | FAILED (1 failure)"
        );
        assert_eq!(last_lines(s, 40), "assert 1 == 2 | FAILED (1 failure)");
        assert_eq!(last_lines("10%\r99%\r\nok\r\n", 40), "99% | ok");
        assert_eq!(last_lines(&"x".repeat(50), 10), "xxxxxxx...");
        assert_eq!(last_lines("\n \n", 10), "");
    }
}
