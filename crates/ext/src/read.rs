//! Reading files that may be hostile: links that leave the project, pipes and devices, huge files, and characters
//! that a terminal or a person would not see for what they are.

use rustix::fs::OFlags;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// Entries looked at in one folder. The rest are ignored, in no particular order.
const MAX_ENTRIES: usize = 2_000;

pub(crate) struct Text {
    pub text: String,
    /// The file had more than was asked for.
    pub cut: bool,
}

/// Opens a regular file without ever blocking. With `within`, which must be canonical, the file that was really
/// opened has to lie below it, whatever links led there.
pub(crate) fn open(path: &Path, within: Option<&Path>) -> Result<Option<File>, String> {
    let fail = |why: &str| Err(format!("{} was ignored: {why}", show(path)));
    // Looking first keeps us from opening a device, which can have effects.
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() => {}
        Ok(_) => return fail("not a regular file"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !path.is_symlink() => {
            return Ok(None);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotADirectory => return Ok(None),
        Err(e) => return fail(&e.to_string()),
    }
    let flags = OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits() as i32)
        .open(path)
    {
        Ok(f) => f,
        Err(e) => return fail(&e.to_string()),
    };
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return fail("not a regular file");
    }
    if let Some(root) = within {
        let real = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()));
        if !real.is_ok_and(|r| r.starts_with(root)) {
            return fail("it is a link that leaves the project");
        }
    }
    Ok(Some(file))
}

/// At most `max` bytes of a text file, with invisible characters removed and line ends made plain.
pub(crate) fn text(path: &Path, within: Option<&Path>, max: usize) -> Result<Option<Text>, String> {
    let Some(file) = open(path, within)? else {
        return Ok(None);
    };
    let mut data = vec![];
    file.take(max as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|e| format!("{} was ignored: {e}", show(path)))?;
    if data.contains(&0) {
        return Err(format!("{} was ignored: it is not text", show(path)));
    }
    let cut = data.len() > max;
    data.truncate(max);
    if cut {
        // Not in the middle of a character.
        while data.last().is_some_and(|b| b & 0xC0 == 0x80) {
            data.pop();
        }
        if data.last().is_some_and(|b| *b >= 0xC0) {
            data.pop();
        }
    }
    Ok(Some(Text {
        text: clean(&String::from_utf8_lossy(&data)),
        cut,
    }))
}

/// Names in a folder, sorted, without hidden ones. Empty when it is missing, not a folder, or leaves `within`.
pub(crate) fn list(dir: &Path, within: Option<&Path>) -> Vec<PathBuf> {
    let inside = |root: &Path| dir.canonicalize().is_ok_and(|d| d.starts_with(root));
    if !within.is_none_or(inside) {
        return vec![];
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return vec![];
    };
    let mut out: Vec<PathBuf> = entries
        .take(MAX_ENTRIES)
        .flatten()
        .filter(|e| !e.file_name().as_encoded_bytes().starts_with(b"."))
        .map(|e| e.path())
        .collect();
    out.sort();
    out
}

/// Files below `dir` that `keep` accepts, at most `max`, with links to folders followed once.
pub(crate) fn walk(
    dir: &Path,
    within: Option<&Path>,
    depth: usize,
    max: usize,
    keep: &dyn Fn(&Path) -> bool,
) -> Vec<PathBuf> {
    let mut out = vec![];
    let mut seen = std::collections::HashSet::new();
    let mut looked = 0;
    let mut todo = vec![(dir.to_path_buf(), 0)];
    while let Some((dir, level)) = todo.pop() {
        let Ok(real) = dir.canonicalize() else {
            continue;
        };
        if !seen.insert(real) {
            continue;
        }
        let mut below = vec![];
        for path in list(&dir, within) {
            looked += 1;
            if out.len() >= max || looked > MAX_ENTRIES {
                return out;
            }
            if path.is_dir() {
                if level < depth {
                    below.push((path, level + 1));
                }
            } else if keep(&path) {
                out.push(path);
            }
        }
        todo.extend(below.into_iter().rev());
    }
    out
}

/// Characters that hide text from a person who reviews it, or reorder it.
fn hidden(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
}

/// For text of several lines: no escape sequences, no hidden characters, `\n` line ends.
pub(crate) fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' if chars.peek() == Some(&'\n') => {}
            '\r' => out.push('\n'),
            '\n' | '\t' => out.push(c),
            c if c.is_control() || hidden(c) => {}
            c => out.push(c),
        }
    }
    out
}

/// One line of at most `max` characters, safe to print.
pub(crate) fn line(text: &str, max: usize) -> String {
    let text = clean(text);
    let mut out = String::new();
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        if out.len() > max * 4 {
            break;
        }
    }
    head(&out, max)
}

pub(crate) fn head(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        None => text.into(),
        Some(_) => {
            let keep: String = text.chars().take(max.saturating_sub(3)).collect();
            format!("{}...", keep.trim_end())
        }
    }
}

pub(crate) fn show(path: &Path) -> String {
    line(&path.to_string_lossy(), 300)
}

/// Replaces `path` in one move, so that a crash or a second process never sees half of it.
pub(crate) fn replace(path: &Path, data: &str) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(data.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// Held while a file of ours is read, changed and written back.
pub(crate) fn lock(path: &Path) -> anyhow::Result<File> {
    use anyhow::Context;
    use std::os::unix::fs::DirBuilderExt;
    let dir = path.parent().context("no folder")?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .with_context(|| format!("cannot create {}", show(dir)))?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(path.with_extension("lock"))?;
    file.lock()?;
    Ok(file)
}
