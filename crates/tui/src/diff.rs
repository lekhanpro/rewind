//! A unified diff, read into files and lines that know their numbers and which words changed. The text is kept as it
//! came: whoever shows it must spell out hidden characters.

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// A jump to another part of the file.
    Gap,
    Same,
    Added,
    Removed,
    /// Something about the line above, such as a missing line break at the end.
    Note,
}

#[derive(Clone, Debug)]
pub struct DiffLine {
    pub mark: Mark,
    pub number: u32,
    pub text: String,
    /// Bytes that differ from the line it replaces. Empty when all or nothing does.
    pub words: Vec<Range<usize>>,
}

#[derive(Clone, Debug, Default)]
pub struct DiffFile {
    pub path: String,
    pub lines: Vec<DiffLine>,
    pub binary: bool,
    /// Modes before and after, as git writes them. Empty where the file does not exist.
    pub modes: (String, String),
}

impl DiffFile {
    /// The file can be started as a program now and could not before.
    pub fn turns_executable(&self) -> bool {
        let runs =
            |m: &str| u32::from_str_radix(m, 8).is_ok_and(|m| m >> 12 == 0o10 && m & 0o111 != 0);
        runs(&self.modes.1) && !runs(&self.modes.0)
    }
    pub fn is_link(&self) -> bool {
        self.modes.1 == "120000"
    }
}

/// Undoes the quoting of names with special characters. Both Git's octal and Rust's \u{..} forms are left as they
/// are where they are not understood, which is still readable.
fn path(s: &str) -> String {
    let s = s.split('\t').next().unwrap_or(s).trim_end_matches('\r');
    let inner = s.strip_prefix('"').and_then(|s| s.strip_suffix('"'));
    let s = inner.unwrap_or(s);
    s.strip_prefix("a/")
        .or(s.strip_prefix("b/"))
        .unwrap_or(s)
        .to_string()
}

/// The second name of "diff --git a/x b/x". Both are the same there, so half the rest is one of them.
fn header(s: &str) -> String {
    path(s.get(s.len().div_ceil(2)..).unwrap_or(s))
}

pub fn parse(raw: &str) -> Vec<DiffFile> {
    let mut files: Vec<DiffFile> = vec![];
    let (mut old, mut new) = (0u32, 0u32);
    // Lines still owed by the current hunk. Inside one, "--- x" is a removed line and not a header.
    let (mut left_old, mut left_new) = (0u32, 0u32);
    let mut from = String::new();
    // Whether the current file came with a "diff --git" line, so "+++" does not start another one.
    let mut opened = false;
    // Not `lines()`: that would swallow a carriage return, and the reader must know about those.
    for l in raw.split('\n') {
        let in_hunk = left_old > 0 || left_new > 0;
        if !in_hunk {
            if let Some(names) = l.strip_prefix("diff --git ") {
                files.push(DiffFile {
                    path: header(names),
                    ..Default::default()
                });
                opened = true;
                continue;
            }
            if let Some(p) = l.strip_prefix("--- ") {
                from = path(p);
                continue;
            }
            if let Some(p) = l.strip_prefix("+++ ") {
                let p = path(p);
                let p = if p == "/dev/null" { from.clone() } else { p };
                if opened {
                    files.last_mut().expect("just opened").path = p;
                } else {
                    files.push(DiffFile {
                        path: p,
                        ..Default::default()
                    });
                }
                opened = false;
                continue;
            }
        }
        let Some(f) = files.last_mut() else { continue };
        let mut push = |mark, number, text: &str| {
            f.lines.push(DiffLine {
                mark,
                number,
                text: text.to_string(),
                words: vec![],
            })
        };
        if in_hunk && !l.starts_with('\\') {
            if let Some(t) = l.strip_prefix('+') {
                push(Mark::Added, new, t);
                (new, left_new) = (new.saturating_add(1), left_new.saturating_sub(1));
            } else if let Some(t) = l.strip_prefix('-') {
                push(Mark::Removed, old, t);
                (old, left_old) = (old.saturating_add(1), left_old.saturating_sub(1));
            } else {
                push(Mark::Same, new, l.strip_prefix(' ').unwrap_or(l));
                (old, new) = (old.saturating_add(1), new.saturating_add(1));
                (left_old, left_new) = (left_old.saturating_sub(1), left_new.saturating_sub(1));
            }
        } else if l.starts_with('\\') {
            push(Mark::Note, 0, "no line break at the end of the file");
        } else if l.starts_with("@@") {
            let mut sides = l.split_whitespace().skip(1).map(|s| {
                let mut n = s
                    .trim_start_matches(['-', '+'])
                    .split(',')
                    .map(|n| n.parse::<u32>().unwrap_or(0));
                (n.next().unwrap_or(1), n.next().unwrap_or(1))
            });
            (old, left_old) = sides.next().unwrap_or((1, 0));
            (new, left_new) = sides.next().unwrap_or((1, 0));
            let place = l.splitn(3, "@@").nth(2).unwrap_or("").trim();
            push(Mark::Gap, new, place);
        } else if l.starts_with("Binary file") {
            f.binary = true;
        } else if let Some(m) = l
            .strip_prefix("new file mode ")
            .or(l.strip_prefix("new mode "))
        {
            f.modes.1 = m.trim().into();
        } else if let Some(m) = l
            .strip_prefix("old mode ")
            .or(l.strip_prefix("deleted file mode "))
        {
            f.modes.0 = m.trim().into();
        }
    }
    files.iter_mut().for_each(|f| mark_words(&mut f.lines));
    files
}

/// Pairs each removed line with the added line in the same place and marks what differs between them.
fn mark_words(lines: &mut [DiffLine]) {
    let mut i = 0;
    while i < lines.len() {
        let run = |from: usize, mark| lines[from..].iter().take_while(|l| l.mark == mark).count();
        let gone = run(i, Mark::Removed);
        let came = run(i + gone, Mark::Added);
        for k in 0..gone.min(came).min(200) {
            let (a, b) = words(&lines[i + k].text, &lines[i + gone + k].text);
            lines[i + k].words = a;
            lines[i + gone + k].words = b;
        }
        i += (gone + came).max(1);
    }
}

fn tokens(s: &str) -> Vec<&str> {
    let kind = |c: char| match c {
        c if c.is_alphanumeric() || c == '_' => 0,
        c if c.is_whitespace() => 1,
        _ => 2,
    };
    let mut out = vec![];
    let mut from = 0;
    let mut last = None;
    for (i, c) in s.char_indices() {
        let k = kind(c);
        if last.is_some_and(|l| l != k || k == 2) {
            out.push(&s[from..i]);
            from = i;
        }
        last = Some(k);
    }
    if from < s.len() {
        out.push(&s[from..]);
    }
    out
}

type Ranges = Vec<Range<usize>>;

fn words(a: &str, b: &str) -> (Ranges, Ranges) {
    let (x, y) = (tokens(a), tokens(b));
    if x.is_empty() || y.is_empty() || x.len() * y.len() > 40_000 {
        return Default::default();
    }
    let w = y.len() + 1;
    let mut best = vec![0u16; (x.len() + 1) * w];
    for i in (0..x.len()).rev() {
        for j in (0..y.len()).rev() {
            best[i * w + j] = if x[i] == y[j] {
                best[(i + 1) * w + j + 1] + 1
            } else {
                best[(i + 1) * w + j].max(best[i * w + j + 1])
            };
        }
    }
    let (mut i, mut j, mut pa, mut pb, mut same) = (0, 0, 0, 0, 0);
    let (mut ra, mut rb): (Ranges, Ranges) = Default::default();
    let add = |r: &mut Ranges, from: usize, len: usize| match r.last_mut() {
        Some(l) if l.end == from => l.end += len,
        _ => r.push(from..from + len),
    };
    while i < x.len() || j < y.len() {
        if i < x.len() && j < y.len() && x[i] == y[j] {
            same += x[i].trim().len();
            pa += x[i].len();
            pb += y[j].len();
            (i, j) = (i + 1, j + 1);
        } else if j >= y.len() || (i < x.len() && best[(i + 1) * w + j] >= best[i * w + j + 1]) {
            add(&mut ra, pa, x[i].len());
            pa += x[i].len();
            i += 1;
        } else {
            add(&mut rb, pb, y[j].len());
            pb += y[j].len();
            j += 1;
        }
    }
    // Lines with little in common read better whole.
    if same * 5 < a.trim().len().max(b.trim().len()) * 2 {
        return Default::default();
    }
    (ra, rb)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_files() {
        let d = parse(
            "--- a/x.rs\n+++ b/x.rs\n@@ -3,3 +3,3 @@ fn a()\n same\n--- gone\n+++ new\n end\n--- a/y\n+++ /dev/null\n@@ -1 +0,0 @@\n-bye\n",
        );
        let of = |f: &DiffFile| -> Vec<_> {
            f.lines
                .iter()
                .map(|l| (l.mark, l.number, l.text.clone()))
                .collect()
        };
        assert_eq!((d[0].path.as_str(), d[1].path.as_str()), ("x.rs", "y"));
        assert_eq!(
            of(&d[0]),
            [
                (Mark::Gap, 3, "fn a()".into()),
                (Mark::Same, 3, "same".into()),
                (Mark::Removed, 4, "-- gone".into()),
                (Mark::Added, 4, "++ new".into()),
                (Mark::Same, 5, "end".into()),
            ]
        );
        assert_eq!(
            of(&d[1]),
            [(Mark::Gap, 0, "".into()), (Mark::Removed, 1, "bye".into())]
        );
    }

    #[test]
    fn modes_binaries_and_carriage_returns() {
        let d = parse(
            "diff --git a/run.sh b/run.sh\nold mode 100644\nnew mode 100755\ndiff --git a/my file b/my file\nnew file mode 100644\nBinary file changed\ndiff --git a/w b/w\n--- a/w\n+++ b/w\n@@ -1 +1 @@\n-a\n+a\r\n\\ No newline at end of file\n",
        );
        assert_eq!(d.len(), 3);
        assert!(d[0].turns_executable() && !d[1].turns_executable());
        assert!(d[1].binary && d[1].path == "my file");
        assert_eq!(d[2].lines[2].text, "a\r");
        assert_eq!(d[2].lines[3].mark, Mark::Note);
    }

    #[test]
    fn only_the_changed_word_is_marked() {
        let d = parse(
            "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-if quantity > minimum:\n+if quantity >= minimum:\n",
        );
        let l = &d[0].lines;
        assert!(l[1].words.is_empty());
        assert_eq!((l[2].words.len(), &l[2].words[0]), (1, &(13..14)));
        let d = parse("--- a/x\n+++ b/x\n@@ -1 +1 @@\n-one thing here\n+completely different\n");
        assert!(d[0].lines.iter().all(|l| l.words.is_empty()));
    }

    #[test]
    fn junk_does_not_panic() {
        parse("@@\n@@ -x +y @@\n+a\n\\ No newline\n@@ -4294967295,2 +1 @@\n");
        parse("diff --git \n+++ \n@@ -4294967295,2 +1 @@\n a\n b\n日本");
    }
}
