//! A unified diff, read into lines that know their numbers and their file.

use crate::clean::clean;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    File,
    Gap,
    Same,
    Added,
    Removed,
}

#[derive(Clone, Debug)]
pub struct DiffLine {
    pub mark: Mark,
    pub number: u32,
    pub text: String,
}

fn path(s: &str) -> &str {
    let s = s.split('\t').next().unwrap_or(s).trim().trim_matches('"');
    s.strip_prefix("a/").or(s.strip_prefix("b/")).unwrap_or(s)
}

pub fn parse(raw: &str) -> Vec<DiffLine> {
    let mut out: Vec<DiffLine> = vec![];
    let (mut old, mut new) = (0u32, 0u32);
    // Lines still owed by the current hunk. Inside one, "--- x" is a removed line and not a header.
    let (mut left_old, mut left_new) = (0u32, 0u32);
    let mut from = String::new();
    for l in raw.lines() {
        let mut push = |mark, number, text: &str| {
            out.push(DiffLine {
                mark,
                number,
                text: clean(text),
            })
        };
        if left_old > 0 || left_new > 0 {
            if let Some(t) = l.strip_prefix('+') {
                push(Mark::Added, new, t);
                (new, left_new) = (new.saturating_add(1), left_new.saturating_sub(1));
            } else if let Some(t) = l.strip_prefix('-') {
                push(Mark::Removed, old, t);
                (old, left_old) = (old.saturating_add(1), left_old.saturating_sub(1));
            } else if !l.starts_with('\\') {
                push(Mark::Same, new, l.strip_prefix(' ').unwrap_or(l));
                (old, new) = (old.saturating_add(1), new.saturating_add(1));
                (left_old, left_new) = (left_old.saturating_sub(1), left_new.saturating_sub(1));
            }
        } else if let Some(p) = l.strip_prefix("--- ") {
            from = path(p).to_string();
        } else if let Some(p) = l.strip_prefix("+++ ") {
            let p = path(p);
            push(Mark::File, 0, if p == "/dev/null" { &from } else { p });
        } else if l.starts_with("@@") {
            let mut nums = l
                .split([' ', ',', '-', '+'])
                .filter_map(|n| n.parse::<u32>().ok());
            let span = |s: &str| if s.contains(',') { None } else { Some(1) };
            let mut sides = l.split_whitespace().skip(1);
            old = nums.next().unwrap_or(1);
            left_old = sides
                .next()
                .and_then(span)
                .unwrap_or_else(|| nums.next().unwrap_or(0));
            new = nums.next().unwrap_or(1);
            left_new = sides
                .next()
                .and_then(span)
                .unwrap_or_else(|| nums.next().unwrap_or(0));
            let place = l.splitn(3, "@@").nth(2).unwrap_or("").trim();
            push(Mark::Gap, new, place);
        } else if l.starts_with("Binary files") {
            push(Mark::Gap, 0, "binary file");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_files() {
        let d = parse(
            "--- a/x.rs\n+++ b/x.rs\n@@ -3,3 +3,3 @@ fn a()\n same\n--- gone\n+++ new\n end\n--- a/y\n+++ /dev/null\n@@ -1 +0,0 @@\n-bye\n",
        );
        let got: Vec<_> = d
            .iter()
            .map(|l| (l.mark, l.number, l.text.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                (Mark::File, 0, "x.rs"),
                (Mark::Gap, 3, "fn a()"),
                (Mark::Same, 3, "same"),
                (Mark::Removed, 4, "-- gone"),
                (Mark::Added, 4, "++ new"),
                (Mark::Same, 5, "end"),
                (Mark::File, 0, "y"),
                (Mark::Gap, 0, ""),
                (Mark::Removed, 1, "bye"),
            ]
        );
    }

    #[test]
    fn junk_does_not_panic() {
        parse("@@\n@@ -x +y @@\n+a\n\\ No newline\n@@ -4294967295,2 +1 @@\n");
    }
}
