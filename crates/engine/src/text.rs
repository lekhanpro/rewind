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
}
