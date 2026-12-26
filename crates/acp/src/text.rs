//! Small things about text.

use std::path::{Component, Path, PathBuf};

/// Without escape sequences and control characters. A lone carriage return starts its line again, as progress bars do.
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut returned = false;
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.next() {
                Some('[') => {
                    while chars
                        .next_if(|c| !('@'..='~').contains(c) && *c != '\n')
                        .is_some()
                    {}
                }
                // A title or a link, up to BEL or ESC \.
                Some(']' | 'P' | '_' | '^' | 'X') => {
                    while chars
                        .next_if(|c| !matches!(c, '\x07' | '\x1b' | '\n'))
                        .is_some()
                    {}
                    chars.next_if_eq(&'\x1b');
                }
                Some('(' | ')' | '*' | '+' | '#' | '%') => {}
                _ => continue,
            }
            chars.next_if(|c| *c != '\n');
            continue;
        }
        if std::mem::take(&mut returned) && c != '\n' && c != '\r' {
            out.truncate(out.rfind('\n').map_or(0, |i| i + 1));
        }
        match c {
            '\r' => returned = true,
            '\n' | '\t' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Clean, on one line, and no longer than `max` characters.
pub fn one_line(text: &str, max: usize) -> String {
    let text = clean(text);
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match text.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", text[..i].trim_end()),
        None => text,
    }
}

/// A Markdown block that shows `text` as it is, whatever it holds.
pub fn block(text: &str, language: &str) -> String {
    let mut fence = 3;
    for line in text.lines() {
        let ticks = line.trim_start().chars().take_while(|c| *c == '`').count();
        fence = fence.max(ticks + 1);
    }
    let fence = "`".repeat(fence);
    format!(
        "{fence}{language}\n{}\n{fence}",
        text.trim_end_matches('\n')
    )
}

/// `text` as code within a line.
pub fn code(text: &str) -> String {
    let text = one_line(text, 300);
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let ticks = "`".repeat(longest + 1);
    match longest {
        0 => format!("`{text}`"),
        _ => format!("{ticks} {text} {ticks}"),
    }
}

/// The beginning, at most about `max` bytes, and how much is missing.
pub fn head(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.into();
    }
    let end = (0..=max)
        .rev()
        .find(|i| text.is_char_boundary(*i))
        .unwrap_or(0);
    format!("{}\n[{} more bytes]", &text[..end], text.len() - end)
}

/// The end, at most about `max` bytes, beginning with a whole line where there is one.
pub fn tail(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let from = (text.len() - max..)
        .find(|i| text.is_char_boundary(*i))
        .unwrap_or(0);
    let rest = &text[from..];
    rest.split_once('\n')
        .map_or(rest, |(_, r)| if r.is_empty() { rest } else { r })
}

pub fn files(n: usize) -> String {
    match n {
        1 => "1 file".into(),
        n => format!("{n} files"),
    }
}

/// Such as 2026-12-25T19:15:00Z.
pub fn iso(ms: u64) -> String {
    // Days to date, from "chrono-Compatible Low-Level Date Algorithms" by Howard Hinnant.
    let secs = ms / 1000;
    let (days, s) = (secs / 86400 + 719_468, secs % 86400);
    let era = days / 146_097;
    let doe = days % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}Z")
}

/// The path of a `file://` address on this machine, and what follows a `#`.
pub fn file_uri(uri: &str) -> Option<(PathBuf, Option<&str>)> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    if !rest.starts_with('/') {
        return None;
    }
    let (rest, part) = match rest.split_once('#') {
        Some((r, p)) => (r, Some(p)),
        None => (rest, None),
    };
    let rest = rest.split_once('?').map_or(rest, |(r, _)| r);
    let bytes = rest.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%').then(|| rest.get(i + 1..i + 3)).flatten();
        match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(b) => (out.push(b), i += 3),
            None => (out.push(bytes[i]), i += 1),
        };
    }
    Some((String::from_utf8(out).ok()?.into(), part))
}

/// The path relative to the project, as the tools of the engine take it. None when it leads out of it.
pub fn inside(path: &str, project: &Path) -> Option<PathBuf> {
    let given = Path::new(path);
    let mut out = PathBuf::new();
    let mut rest = given.strip_prefix(project).unwrap_or(given);
    // The editor may know the project by a link, and the model by its real place.
    let real = rest
        .is_absolute()
        .then(|| project.canonicalize().ok())
        .flatten();
    if let Some(r) = real.and_then(|real| given.strip_prefix(real).ok()) {
        rest = r;
    }
    for part in rest.components() {
        match part {
            Component::CurDir => {}
            Component::Normal(p) => out.push(p),
            Component::ParentDir if out.pop() => {}
            _ => return None,
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_of_commands_is_cleaned() {
        assert_eq!(
            clean("\x1b[1;31mred\x1b[0m \x1b]0;title\x07x\x1b]8;;u\x1b\\y\x1b(B.\n"),
            "red xy.\n"
        );
        assert_eq!(clean("a\n10%\r50%\r100%\nb\r\nc\x08"), "a\n100%\nb\nc");
        assert_eq!(clean("\x1b[31\nnext"), "\nnext");
        assert_eq!(clean("\x1b"), "");
        assert_eq!(one_line(" a\n  b\tc ", 9), "a b c");
        assert_eq!(one_line("abcdef", 3), "abc…");
    }

    #[test]
    fn blocks_hold_anything() {
        assert_eq!(block("a\n", "sh"), "```sh\na\n```");
        assert_eq!(block("x\n  ````\n", ""), "`````\nx\n  ````\n`````");
        assert_eq!(
            (code("a"), code("a`b``")),
            ("`a`".into(), "``` a`b`` ```".into())
        );
    }

    #[test]
    fn long_text_is_cut_at_whole_characters() {
        assert_eq!(head("äöü", 3), "ä\n[4 more bytes]");
        assert_eq!(tail("one\ntwo\nthree", 8), "three");
        assert_eq!(tail("äöü", 3), "ü");
        assert_eq!(tail("abc\n", 2), "c\n");
    }

    #[test]
    fn times() {
        assert_eq!(iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso(951_782_400_999), "2000-02-29T00:00:00Z");
        assert_eq!(iso(1_798_226_100_000), "2026-12-25T19:15:00Z");
    }

    #[test]
    fn addresses_of_files() {
        let at = |u| file_uri(u).map(|(p, f)| (p.to_string_lossy().into_owned(), f));
        assert_eq!(
            at("file:///a%20b/%C3%A4.rs?symbol=x#L10:20"),
            Some(("/a b/ä.rs".into(), Some("L10:20")))
        );
        assert_eq!(at("file://localhost/x%"), Some(("/x%".into(), None)));
        for other in ["https://x/y", "file://host/x", "zed:///agent", "/x"] {
            assert_eq!(at(other), None, "{other}");
        }
    }

    #[test]
    fn paths_inside() {
        let at = |p| inside(p, Path::new("/p")).map(|p| p.to_string_lossy().into_owned());
        assert_eq!(at("/p/a/../b.rs").as_deref(), Some("b.rs"));
        assert_eq!(at("./a//b").as_deref(), Some("a/b"));
        assert_eq!(
            (at("/q/a"), at("../a"), at("a/../../b")),
            (None, None, None)
        );

        let dir = tempfile::tempdir().unwrap();
        let (real, link) = (
            dir.path().canonicalize().unwrap().join("real"),
            dir.path().join("link"),
        );
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert_eq!(
            inside(real.join("a").to_str().unwrap(), &link),
            Some("a".into())
        );
    }
}
