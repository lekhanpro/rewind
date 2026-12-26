//! Pictures that come in by a paste, a drop on the window, or the clipboard.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::io::AsyncReadExt;

const ENDINGS: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "pdf"];
/// A longer paste is a log or a file, and what it names is not meant.
const LONGEST: usize = 1200;
const LARGEST: u64 = 64 << 20;

fn has_ending(name: &str) -> bool {
    let end = Path::new(name).extension().and_then(|e| e.to_str());
    end.is_some_and(|e| ENDINGS.contains(&&*e.to_ascii_lowercase()))
}

fn on_disk(name: &str) -> PathBuf {
    match (name.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => Path::new(&home).join(rest),
        _ => name.into(),
    }
}

/// The path behind `text` when that is a picture or a PDF which exists.
fn picture(text: &str) -> Option<String> {
    let name = match text.strip_prefix("file://") {
        // With the name of this machine before the path, or without.
        Some(url) => unescaped(&url[url.find('/')?..]),
        None => text.to_string(),
    };
    let whole = name.starts_with('/') || name.starts_with("~/");
    (whole && has_ending(&name) && !name.contains(char::is_control) && on_disk(&name).is_file())
        .then_some(name)
}

/// `%20` and the like in an address.
fn unescaped(url: &str) -> String {
    let (mut out, bytes) = (vec![], url.as_bytes());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok());
        match hex
            .and_then(|h| u8::from_str_radix(h, 16).ok())
            .filter(|_| bytes[i] == b'%')
        {
            Some(b) => {
                out.push(b);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The way a file is named in a prompt, so that it goes along with it.
pub fn mention(name: &str) -> String {
    let odd = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '\\');
    if !name.contains(odd) {
        format!("@{name}")
    } else if !name.contains(['"', '\\']) {
        format!("@\"{name}\"")
    } else {
        name.chars().fold("@".into(), |s, c| {
            if odd(c) {
                format!("{s}\\{c}")
            } else {
                format!("{s}{c}")
            }
        })
    }
}

/// One word as a terminal types a path: in quotes, or with backslashes. With its length in `text`.
fn word(text: &str) -> (String, usize) {
    if let Some(q @ ('"' | '\'')) = text.chars().next()
        && let Some(end) = text[1..].find(q)
    {
        return (text[1..=end].into(), end + 2);
    }
    let (mut out, mut len) = (String::new(), text.len());
    let mut chars = text.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' => out.extend(chars.next().map(|c| c.1)),
            c if c.is_whitespace() => {
                len = i;
                break;
            }
            c => out.push(c),
        }
    }
    // The full stop after it belongs to the sentence.
    while !has_ending(&out) && out.ends_with(|c: char| c.is_ascii_punctuation()) {
        out.pop();
        len -= 1;
    }
    (out, len)
}

/// Puts an `@` before every picture and PDF that a pasted text names by its whole path, so that it is attached and the
/// composer shows it. None when there is none. A bare path from the clipboard or a drop has all sorts of forms.
pub fn attach(text: &str) -> Option<(String, usize)> {
    if text.len() > LONGEST {
        return None;
    }
    if let Some(name) = picture(text.trim()) {
        return Some((mention(&name) + " ", 1));
    }
    let (mut out, mut found, mut at) = (String::new(), 0, 0);
    let mut before = ' ';
    while let Some(c) = text[at..].chars().next() {
        if before.is_whitespace() && !c.is_whitespace() {
            let (name, len) = word(&text[at..]);
            if let Some(name) = picture(&name) {
                out += &mention(&name);
                (found, at, before) = (found + 1, at + len, '@');
                continue;
            }
        }
        out.push(c);
        (at, before) = (at + c.len_utf8(), c);
    }
    if before == '@' {
        out.push(' ');
    }
    (found > 0).then_some((out, found))
}

/// What ctrl+v found.
#[derive(Clone, Debug, PartialEq)]
pub enum Clip {
    Text(String),
    Picture(PathBuf),
    /// Nothing to paste, and why.
    Not(String),
}

async fn ask(program: &str, args: &[&str]) -> Option<Vec<u8>> {
    let mut child = tokio::process::Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let (mut data, out) = (vec![], child.stdout.take()?);
    let read = async {
        out.take(LARGEST).read_to_end(&mut data).await.ok()?;
        child.wait().await.ok()?.success().then_some(())
    };
    // The program that owns the clipboard may have died.
    tokio::time::timeout(Duration::from_secs(3), read)
        .await
        .ok()??;
    Some(data)
}

/// Reads the clipboard of the desktop. A picture is written into `dir`, which only the user can read.
pub async fn read(dir: Option<PathBuf>) -> Clip {
    let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    let (wayland, x11) = (set("WAYLAND_DISPLAY"), set("DISPLAY"));
    if !wayland && !x11 {
        return Clip::Not(
            "The clipboard cannot be reached from here. Paste with your terminal's own key".into(),
        );
    }
    let list = async |tool: &str| match tool {
        "wl-paste" => ask(tool, &["--list-types"]).await,
        _ => ask(tool, &["-selection", "clipboard", "-o", "-t", "TARGETS"]).await,
    };
    let get = async |tool: &str, kind: &str| match tool {
        "wl-paste" => ask(tool, &["--no-newline", "--type", kind]).await,
        _ => ask(tool, &["-selection", "clipboard", "-o", "-t", kind]).await,
    };
    let tools: &[&str] = if wayland {
        &["wl-paste", "xclip"]
    } else {
        &["xclip"]
    };
    let mut any = false;
    for tool in tools {
        let Some(kinds) = list(tool).await else {
            any |= std::env::var_os("PATH")
                .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(tool).is_file()));
            continue;
        };
        let kinds = String::from_utf8_lossy(&kinds).into_owned();
        let has = |kind: &str| kinds.lines().any(|l| l.trim() == kind);
        for (kind, ending) in [
            ("image/png", "png"),
            ("image/jpeg", "jpg"),
            ("image/webp", "webp"),
            ("image/gif", "gif"),
        ] {
            if !has(kind) {
                continue;
            }
            let (Some(data), Some(dir)) = (get(tool, kind).await.filter(|d| !d.is_empty()), &dir)
            else {
                continue;
            };
            let made = (1..)
                .map(|n| dir.join(format!("picture-{n}.{ending}")))
                .find(|p| !p.exists());
            let Some(path) = made else { continue };
            return match tokio::fs::write(&path, data).await {
                Ok(()) => Clip::Picture(path),
                Err(e) => Clip::Not(format!("The picture cannot be kept: {e}")),
            };
        }
        for kind in [
            "text/uri-list",
            "text/plain;charset=utf-8",
            "UTF8_STRING",
            "text/plain",
        ] {
            if has(kind)
                && let Some(data) = get(tool, kind).await.filter(|d| !d.is_empty())
            {
                return Clip::Text(
                    String::from_utf8_lossy(&data)
                        .trim_end_matches(['\r', '\n'])
                        .into(),
                );
            }
        }
        any = true;
    }
    Clip::Not(match any {
        true => "There is no text and no picture on the clipboard".into(),
        false if wayland => "ctrl+v needs wl-paste, from the package wl-clipboard".into(),
        false => "ctrl+v needs xclip".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_picture_is_attached_in_every_form() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (
            dir.path().join("bug.png"),
            dir.path().join("my bug (1).PDF"),
        );
        for p in [&a, &b] {
            std::fs::write(p, "x").unwrap();
        }
        let (a, b) = (a.display().to_string(), b.display().to_string());
        let of = |t: &str| attach(t).map(|f| f.0);
        assert_eq!(of(&a), Some(format!("@{a} ")));
        assert_eq!(of(&format!("{b}\n")), Some(format!("@\"{b}\" ")));
        assert_eq!(
            of(&format!("look at '{b}', please")),
            Some(format!("look at @\"{b}\", please"))
        );
        let slashed = b
            .replace(' ', "\\ ")
            .replace('(', "\\(")
            .replace(')', "\\)");
        assert_eq!(
            of(&format!("{slashed} {a}.")),
            Some(format!("@\"{b}\" @{a}."))
        );
        let url = format!("file://{}", b.replace(' ', "%20"));
        assert_eq!(of(&url), Some(format!("@\"{b}\" ")));
        for other in [
            "see /no/such/file.png",
            "just text",
            "/etc/hosts",
            &format!("@{a}"),
            &format!("x{a}"),
        ] {
            assert_eq!(of(other), None, "{other}");
        }
        assert_eq!(mention("/a\"b c.png"), "@/a\\\"b\\ c.png");
    }
}
