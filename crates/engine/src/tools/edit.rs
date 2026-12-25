use super::Edit;
use anyhow::{bail, ensure};
use std::collections::HashMap;

/// The new content and a line saying what was done.
pub fn apply(text: &str, a: &Edit) -> anyhow::Result<(String, String)> {
    ensure!(
        !a.old.is_empty(),
        "`old` is empty. Use `write` to create or replace a whole file."
    );
    ensure!(
        a.old != a.new,
        "`old` and `new` are the same, so there is nothing to change."
    );
    let (mut old, mut new) = (a.old.clone(), a.new.clone());
    if !text.contains(&old) && text.contains("\r\n") {
        // `read` does not show Windows line ends, so the model cannot know about them.
        let windows = |s: &str| s.replace("\r\n", "\n").replace('\n', "\r\n");
        (old, new) = (windows(&old), windows(&new));
    }
    let lines: Vec<usize> = text
        .match_indices(&old)
        .map(|(at, _)| text[..at].matches('\n').count() + 1)
        .collect();
    match lines.as_slice() {
        [] => bail!("`old` was not found in {}. {}", a.path, near(text, &a.old)),
        [line] => Ok((
            text.replacen(&old, &new, 1),
            format!("Edited {} at line {line}.", a.path),
        )),
        many if a.replace_all => Ok((
            text.replace(&old, &new),
            format!("Edited {} in {} places.", a.path, many.len()),
        )),
        many => {
            let shown: Vec<_> = many.iter().take(10).map(|l| l.to_string()).collect();
            bail!(
                "`old` occurs {} times in {} (lines {}{}). Add surrounding lines to make it unique, or set replace_all.",
                many.len(),
                a.path,
                shown.join(", "),
                if many.len() > 10 { ", ..." } else { "" }
            )
        }
    }
}

/// Describes the place in the file most like `old`.
fn near(text: &str, old: &str) -> String {
    const NONE: &str = "Nothing in the file looks like it; read the file again.";
    let file: Vec<&str> = text.lines().collect();
    let want: Vec<&str> = old.lines().collect();
    let Some(anchor) = want.iter().position(|l| !l.trim().is_empty()) else {
        return NONE.into();
    };
    // Compare the first real line everywhere, then the whole block only at the best few places.
    let grams = bigrams(want[anchor]);
    let mut places: Vec<(f32, usize)> = file
        .iter()
        .enumerate()
        .map(|(i, line)| (alike(&grams, &bigrams(line)), i))
        .filter(|(score, _)| *score > 0.5)
        .collect();
    places.sort_by(|a, b| b.0.total_cmp(&a.0));
    let block = |start: usize| -> f32 {
        let pairs = want.iter().zip(&file[start..]);
        pairs.map(|(w, f)| alike(&bigrams(w), &bigrams(f))).sum()
    };
    let best = places
        .iter()
        .take(50)
        .map(|(_, i)| i.saturating_sub(anchor))
        .map(|start| (block(start), start))
        .max_by(|a, b| a.0.total_cmp(&b.0));
    let Some((_, start)) = best else {
        return NONE.into();
    };
    let found = &file[start..(start + want.len()).min(file.len())];
    let same_but_space =
        found.len() == want.len() && found.iter().zip(&want).all(|(f, w)| f.trim() == w.trim());
    let hint = if same_but_space {
        "Only the whitespace differs."
    } else {
        "Copy the text exactly as it is in the file."
    };
    let shown: String = found
        .iter()
        .take(20)
        .enumerate()
        .map(|(i, l)| format!("{:>5}\t{}\n", start + i + 1, crate::text::head(l, 300)))
        .collect();
    format!("{hint} The closest place is:\n{shown}")
}

fn bigrams(line: &str) -> HashMap<(char, char), u32> {
    let chars: Vec<char> = line.trim().chars().take(400).collect();
    let mut out = HashMap::new();
    for pair in chars.windows(2) {
        *out.entry((pair[0], pair[1])).or_default() += 1;
    }
    out
}

/// Shared letter pairs, from 0 to 1.
fn alike(a: &HashMap<(char, char), u32>, b: &HashMap<(char, char), u32>) -> f32 {
    let total: u32 = a.values().chain(b.values()).sum();
    if total == 0 {
        return 0.0;
    }
    let shared: u32 = a.iter().map(|(k, n)| *n.min(b.get(k).unwrap_or(&0))).sum();
    2.0 * shared as f32 / total as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str, old: &str, new: &str, replace_all: bool) -> Result<String, String> {
        let args = Edit {
            path: "f".into(),
            old: old.into(),
            new: new.into(),
            replace_all,
        };
        apply(text, &args).map(|r| r.0).map_err(|e| e.to_string())
    }

    #[test]
    fn edits() {
        assert_eq!(run("a b c", "b", "x", false).unwrap(), "a x c");
        assert_eq!(run("a a", "a", "$1", true).unwrap(), "$1 $1");
        assert_eq!(
            run("one\r\ntwo\r\n", "one\ntwo", "1\n2", false).unwrap(),
            "1\r\n2\r\n"
        );
        assert!(
            run("a\nb\na\n", "a", "x", false)
                .unwrap_err()
                .contains("lines 1, 3")
        );
        assert!(run("a", "", "x", false).is_err());
    }

    #[test]
    fn near_misses_are_shown() {
        let file = "def add(a, b):\n    total = a + b\n    return total\n\nprint(1)\n";
        let e = run(file, "  total = a + b\n  return total", "x", false).unwrap_err();
        assert!(
            e.contains("whitespace") && e.contains("    2\t    total"),
            "{e}"
        );
        let e = run(file, "    total = a - b\n", "x", false).unwrap_err();
        assert!(e.contains("exactly") && e.contains("    2\t"), "{e}");
        let e = run(file, "zzzzzz", "x", false).unwrap_err();
        assert!(e.contains("Nothing in the file"), "{e}");
    }
}
