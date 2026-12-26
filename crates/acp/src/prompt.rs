//! Makes the text of a prompt from what the editor sends.

use crate::rpc::Fault;
use crate::text::{block, code, file_uri, head, inside};
use crate::wire::Block;
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use std::fs::DirBuilder;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// Longer attachments are cut; the agent can read the rest itself.
const MAX_ATTACHED: usize = 100_000;
/// What a model can look at, and the ending the engine knows it by.
const PICTURES: [(&str, &str); 5] = [
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/webp", "webp"),
    ("image/gif", "gif"),
    ("application/pdf", "pdf"),
];
/// The start of the name of the folder for pictures.
const FOLDER: &str = "rewind-attached-";

/// A prompt as the engine takes it.
#[derive(Debug, Default)]
pub struct Text {
    pub text: String,
    /// Pictures that the text names. The engine keeps copies of its own once the turn has begun.
    #[allow(dead_code, reason = "keeps the files in place")]
    pictures: Pictures,
}

/// A folder that goes when this is dropped.
#[derive(Debug, Default)]
struct Pictures {
    folder: Option<PathBuf>,
    list: Vec<PathBuf>,
}

impl Drop for Pictures {
    fn drop(&mut self) {
        if let Some(folder) = &self.folder {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
}

impl Pictures {
    /// Returns the name to use in the text.
    fn add(&mut self, mime: &str, data: &str) -> Result<String, Fault> {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let Some((_, ending)) = PICTURES.iter().find(|p| p.0 == mime) else {
            return Err(Fault::params(format!(
                "Attachments of the type {mime:?} cannot be used in a prompt."
            )));
        };
        let data = BASE64_STANDARD.decode(data);
        let data =
            data.map_err(|_| Fault::params("Invalid params: an attachment is not valid base64"))?;
        let failed =
            |e: std::io::Error| Fault::from(anyhow::anyhow!("Cannot store an attachment: {e}"));
        let folder = match &self.folder {
            Some(folder) => folder.clone(),
            None => {
                let n = NEXT.fetch_add(1, Ordering::Relaxed);
                let folder =
                    std::env::temp_dir().join(format!("{FOLDER}{}-{n}", std::process::id()));
                // Only for this user. Fails if somebody has made it before.
                DirBuilder::new()
                    .mode(0o700)
                    .create(&folder)
                    .map_err(failed)?;
                self.folder.insert(folder).clone()
            }
        };
        let name = format!("picture-{}.{ending}", self.list.len() + 1);
        std::fs::write(folder.join(&name), data).map_err(failed)?;
        self.list.push(folder.join(&name));
        Ok(name)
    }
}

/// The text of the prompt, with the names of files where they were mentioned, and at the end their contents and the
/// pictures.
pub fn text(project: &Path, blocks: Vec<Block>) -> Result<Text, Fault> {
    let (mut out, mut after) = (String::new(), String::new());
    let mut pictures = Pictures::default();
    let is_picture = |b: &&Block| match b {
        Block::Image { .. } => true,
        Block::Resource { resource } => resource.text.is_none(),
        _ => false,
    };
    let several = blocks.iter().filter(is_picture).count() > 1;
    let mut attach = |out: &mut String, mime: &str, data: &str| {
        let name = pictures.add(mime, data)?;
        // So that "the first one" and "this" still say which.
        if several {
            word(out, &format!("[{name}]"));
        }
        Ok::<_, Fault>(())
    };
    for b in blocks {
        match b {
            Block::Text { text } => out.push_str(&text),
            Block::Image { data, mime_type } => attach(&mut out, &mime_type, &data)?,
            Block::Audio {} => return Err(Fault::params("Sound cannot be used in a prompt.")),
            Block::ResourceLink { uri, name } => word(&mut out, &mention(&uri, &name, project)),
            Block::Resource { resource: r } => match (r.text, r.blob) {
                (Some(text), _) => {
                    let name = mention(&r.uri, "", project);
                    word(&mut out, &name);
                    let text = block(&head(&text, MAX_ATTACHED), "");
                    after.push_str(&format!(
                        "\n\n{name} as it is in the user's editor:\n\n{text}"
                    ));
                }
                (None, Some(data)) => attach(&mut out, &r.mime_type.unwrap_or_default(), &data)?,
                (None, None) => {
                    return Err(Fault::params(
                        "Invalid params: a resource holds neither text nor blob",
                    ));
                }
            },
        }
    }
    let mut text = out.trim().to_string() + &after;
    if !pictures.list.is_empty() {
        let list: Vec<_> = pictures
            .list
            .iter()
            .map(|p| format!("@\"{}\"", p.display()))
            .collect();
        text = format!("{text}\n\n{}", list.join(" "));
    }
    let text = text.trim().to_string();
    if text.is_empty() {
        return Err(Fault::params("The prompt is empty."));
    }
    Ok(Text { text, pictures })
}

/// `text` as the user wrote it, without the names of pictures that were put in here.
pub fn as_typed(text: &str) -> String {
    let own = |word: &str| {
        let path = word.strip_prefix("@\"").and_then(|w| w.strip_suffix('"'));
        path.is_some_and(|p| p.contains(&format!("/{FOLDER}")))
    };
    let Some((before, last)) = text.rsplit_once("\n\n").or(Some(("", text))) else {
        return text.into();
    };
    match last.split(' ').all(own) {
        true => before.into(),
        false => text.into(),
    }
}

/// Adds something that is not part of the sentence around it, with a space on each side.
fn word(out: &mut String, text: &str) {
    if !out.is_empty() && !out.ends_with(char::is_whitespace) {
        out.push(' ');
    }
    out.push_str(text);
    out.push(' ');
}

/// How to name an address to the model: files by their path in the project, with the lines where they are given.
fn mention(uri: &str, name: &str, project: &Path) -> String {
    let Some((path, part)) = file_uri(uri) else {
        return match name {
            "" => code(uri),
            _ => format!("{} ({})", code(name), code(uri)),
        };
    };
    let path = path.to_string_lossy();
    let short = inside(&path, project).filter(|p| !p.as_os_str().is_empty());
    let path = short.map_or(path.to_string(), |p| p.to_string_lossy().into_owned());
    let ending = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    if ending == "jpeg" || PICTURES.iter().any(|p| p.1 == ending) {
        // With this the engine shows the file itself to the model.
        let quote = if path.contains('"') { '\'' } else { '"' };
        return format!("@{quote}{path}{quote}");
    }
    let path = code(&path);
    let Some(part) = part.and_then(|p| p.strip_prefix('L')) else {
        return path;
    };
    // `10:20` in Zed, `10-L20` elsewhere.
    let lines: Vec<&str> = part
        .split([':', '-'])
        .map(|n| n.trim_start_matches('L'))
        .collect();
    match &lines[..] {
        l if l
            .iter()
            .any(|n| n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit())) =>
        {
            path
        }
        [a] => format!("{path} line {a}"),
        [a, b] if a == b => format!("{path} line {a}"),
        [a, b] => format!("{path} lines {a} to {b}"),
        _ => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn of(blocks: Value) -> Result<Text, Fault> {
        text(Path::new("/p"), serde_json::from_value(blocks).unwrap())
    }

    #[test]
    fn files_are_named_where_they_are_mentioned() {
        let got = of(json!([
            {"type": "text", "text": "Compare "},
            {"type": "resource_link", "uri": "file:///p/src/a%20b.rs", "name": "a b.rs"},
            {"type": "text", "text": "with"},
            {"type": "resource", "resource": {"uri": "file:///p/c.md?symbol=x#L3:4", "text": "```\nx"}},
            {"type": "resource_link", "uri": "file:///p/shot.PNG", "name": "shot.PNG"},
            {"type": "resource_link", "uri": "https://example.com/x", "name": "the page"},
        ]));
        let want = "Compare `src/a b.rs` with `c.md` lines 3 to 4 @\"shot.PNG\" `the page` (`https://example.com/x`)\n\n\
            `c.md` lines 3 to 4 as it is in the user's editor:\n\n````\n```\nx\n````";
        assert_eq!(got.unwrap().text, want);
    }

    #[test]
    fn a_command_stays_at_the_start() {
        let got = of(
            json!([{"type": "text", "text": "/plan it"}, {"type": "resource_link", "uri": "file:///q/x", "name": "x"}]),
        );
        assert_eq!(got.unwrap().text, "/plan it `/q/x`");
    }

    #[test]
    fn pictures_are_there_as_long_as_the_prompt() {
        let picture = json!({"type": "image", "data": "AAAA", "mimeType": "image/png"});
        let words = json!({"type": "text", "text": "What is this?"});
        let got = of(json!([picture, words])).unwrap();
        let file = got.pictures.list[0].clone();
        assert_eq!(
            got.text,
            format!("What is this?\n\n@\"{}\"", file.display())
        );
        assert_eq!(
            (
                as_typed(&got.text).as_str(),
                std::fs::read(&file).unwrap().len()
            ),
            ("What is this?", 3)
        );
        drop(got);
        assert!(!file.parent().unwrap().exists());

        let pdf = json!({"type": "resource", "resource": {"uri": "x:y", "blob": "AAAA", "mimeType": "application/pdf"}});
        let got = of(json!([picture, words, pdf])).unwrap();
        assert!(
            got.text
                .starts_with("[picture-1.png] What is this? [picture-2.pdf]\n\n@"),
            "{}",
            got.text
        );
        assert_eq!(
            as_typed(&got.text),
            "[picture-1.png] What is this? [picture-2.pdf]"
        );
        assert_eq!(as_typed(&of(json!([picture])).unwrap().text), "");
        for same in ["a", "a\n\nb", "see\n\n@\"/x/y.png\"", ""] {
            assert_eq!(as_typed(same), same);
        }
    }

    #[test]
    fn what_cannot_be_used_is_refused() {
        for bad in [
            json!([{"type": "image", "data": "?", "mimeType": "image/png"}]),
            json!([{"type": "image", "data": "AAAA", "mimeType": "image/tiff"}]),
            json!([{"type": "audio", "data": "AAAA", "mimeType": "audio/wav"}]),
            json!([{"type": "text", "text": " \n"}]),
            json!([{"type": "resource", "resource": {"uri": "x:y"}}]),
            json!([]),
        ] {
            assert_eq!(
                of(bad.clone()).unwrap_err().code,
                crate::rpc::PARAMS,
                "{bad}"
            );
        }
    }
}
