//! Reads the unified diffs that the layers write, and goes back from the new text of a file to the old one. That way
//! an editor can be shown both sides of a change of any age, whatever has become of the project since.

use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FilePatch {
    pub path: PathBuf,
    pub added: bool,
    pub deleted: bool,
    /// The file may be started as a program from now on.
    pub runs: bool,
    pub link: bool,
    pub binary: bool,
    hunks: Vec<Hunk>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Hunk {
    /// From 0, in the new file.
    at: usize,
    lines: Vec<(char, String)>,
}

pub fn parse(diff: &str) -> Vec<FilePatch> {
    let mut out: Vec<FilePatch> = vec![];
    let mut left = (0usize, 0usize);
    for line in diff.split_inclusive('\n') {
        // Within a hunk the count decides, since a removed line may look like a header.
        if left != (0, 0)
            && let Some(hunk) = out.last_mut().and_then(|f| f.hunks.last_mut())
        {
            let mark = line.chars().next().unwrap_or(' ');
            if mark == '\\' {
                no_newline(hunk);
                continue;
            }
            match mark {
                '-' => left.0 = left.0.saturating_sub(1),
                '+' => left.1 = left.1.saturating_sub(1),
                _ => left = (left.0.saturating_sub(1), left.1.saturating_sub(1)),
            }
            hunk.lines.push((mark, line.get(1..).unwrap_or("").into()));
            continue;
        }
        let bare = line.trim_end_matches('\n');
        if let Some(names) = bare.strip_prefix("diff --git ") {
            out.push(FilePatch {
                path: name(names),
                ..Default::default()
            });
            continue;
        }
        let Some(file) = out.last_mut() else { continue };
        let mode = ["new file mode ", "new mode "]
            .iter()
            .find_map(|p| bare.strip_prefix(p));
        if let Some(mode) = mode {
            file.link = mode == "120000";
            file.runs = !file.link && mode.bytes().rev().take(3).any(|b| b & 1 == 1);
            file.added = bare.starts_with("new file");
        } else if bare.starts_with("deleted file mode ") {
            file.deleted = true;
        } else if bare == "Binary file changed" {
            file.binary = true;
        } else if bare.starts_with('\\') {
            file.hunks.last_mut().into_iter().for_each(no_newline);
        } else if let Some((old, new)) = bare.strip_prefix("@@ -").and_then(ranges) {
            left = (old.1, new.1);
            file.hunks.push(Hunk {
                // An empty range names the line before it.
                at: if new.1 == 0 { new.0 } else { new.0 - 1 },
                lines: vec![],
            });
        }
    }
    out
}

fn no_newline(hunk: &mut Hunk) {
    if let Some((_, text)) = hunk.lines.last_mut() {
        text.pop();
    }
}

/// `1,3 +1,4 @@` as ((1, 3), (1, 4)).
fn ranges(text: &str) -> Option<((usize, usize), (usize, usize))> {
    let (old, rest) = text.split_once(" +")?;
    let (new, _) = rest.split_once(" @@")?;
    let range = |r: &str| match r.split_once(',') {
        Some((a, n)) => Some((a.parse().ok()?, n.parse().ok()?)),
        None => Some((r.parse().ok()?, 1)),
    };
    let new = range(new).filter(|(a, n)| *a > 0 || *n == 0)?;
    Some((range(old)?, new))
}

/// Both sides of `diff --git` name the same file, so the second half is it.
fn name(names: &str) -> PathBuf {
    if names.starts_with('"') {
        let half = names.get(names.len() / 2 + 1..).unwrap_or("");
        let text: String =
            serde_json::from_str(half).unwrap_or_else(|_| half.trim_matches('"').into());
        return text.strip_prefix("b/").unwrap_or(&text).into();
    }
    let half = names.get(names.len() / 2 + 1..).unwrap_or("");
    half.strip_prefix("b/").unwrap_or(half).into()
}

impl FilePatch {
    /// What the file was before. None when it does not fit `new`.
    pub fn undo(&self, new: &str) -> Option<String> {
        let lines: Vec<&str> = new.split_inclusive('\n').collect();
        let (mut out, mut at) = (String::new(), 0);
        for hunk in &self.hunks {
            out.extend(lines.get(at..hunk.at)?.iter().copied());
            at = hunk.at;
            for (mark, text) in &hunk.lines {
                if *mark != '-' {
                    if lines.get(at) != Some(&text.as_str()) {
                        return None;
                    }
                    at += 1;
                }
                if *mark != '+' {
                    out.push_str(text);
                }
            }
        }
        out.extend(lines.get(at..)?.iter().copied());
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -2,3 +2,3 @@\n two\n-- old\n+new\n four\n\
        diff --git a/run b/run\nnew file mode 100755\n--- /dev/null\n+++ b/run\n@@ -0,0 +1 @@\n+hi\n\\ No newline at end of file\n\
        diff --git a/gone b/gone\ndeleted file mode 100644\n--- a/gone\n+++ /dev/null\n@@ -1 +0,0 @@\n-bye\n\
        diff --git a/pic b/pic\nBinary file changed\n";

    #[test]
    fn reads_what_the_layers_write() {
        let files = parse(DIFF);
        let names: Vec<_> = files.iter().map(|f| f.path.to_str().unwrap()).collect();
        assert_eq!(names, ["a.txt", "run", "gone", "pic"]);
        assert_eq!(
            files[0].undo("one\ntwo\nnew\nfour\nfive").unwrap(),
            "one\ntwo\n- old\nfour\nfive"
        );
        assert!(files[0].undo("something else\n").is_none());
        assert!(files[1].runs && files[1].added && !files[1].link);
        assert_eq!(files[1].undo("hi").unwrap(), "");
        assert!(files[2].deleted);
        assert_eq!(files[2].undo("").unwrap(), "bye\n");
        assert!(files[3].binary);
        assert!(parse("").is_empty() && parse("junk\n@@ -x +y @@\n").is_empty());
    }

    #[test]
    fn odd_names() {
        let of = |s: &str| parse(s)[0].path.to_string_lossy().into_owned();
        assert_eq!(of("diff --git a/a b/c.txt b/a b/c.txt\n"), "a b/c.txt");
        assert_eq!(of("diff --git \"a/x\\\"y\" \"b/x\\\"y\"\n"), "x\"y");
        assert!(parse("diff --git a/l b/l\nnew file mode 120000\n")[0].link);
    }
}
