//! Pictures and PDFs: found in what the user types and in files the model reads, stored by content beside the session,
//! and given to the model in a form that it can use.

use crate::text::{cut_middle, head};
use crate::tools::Cx;
use crate::{Engine, extra::Sees, lock};
use anyhow::{Context, anyhow, bail, ensure};
use rw_core::*;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PDF: &str = "application/pdf";
const ENDINGS: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "pdf"];
const MAX_FILE: u64 = 64 << 20;
/// Files attached to one message.
const MAX_FILES: usize = 20;
/// A longer PDF is given as text, since each page costs as much as a picture.
const MAX_PAGES: usize = 20;
const MAX_PDF: usize = 10 << 20;
/// In a smaller context a PDF would leave no room for work.
const ROOM_FOR_PDF: usize = 100_000;
/// Reading a file must not hold up the user's other commands for long.
const PATIENCE: Duration = Duration::from_secs(20);

pub struct Store {
    dir: PathBuf,
    known: Mutex<HashMap<String, Arc<Doc>>>,
}

/// What is known about a stored file.
pub struct Doc {
    /// Where it is now, or None when it is gone.
    path: Option<PathBuf>,
    size: usize,
    /// The text of a PDF, a form feed after each page.
    text: Option<String>,
    encrypted: bool,
}

impl Doc {
    fn pages(&self) -> Option<usize> {
        let pages = self.text.as_ref()?.matches('\x0c').count();
        (pages > 0).then_some(pages)
    }

    /// None for a scan as well as when nothing could read it.
    fn words(&self) -> Option<&str> {
        self.text.as_deref().filter(|t| !t.trim().is_empty())
    }
}

/// The type by content, since names lie.
fn sniff(data: &[u8]) -> Option<&'static str> {
    match data {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        // Some have a few bytes of rubbish before it.
        _ if head_bytes(data, 1024).windows(5).any(|w| w == b"%PDF-") => Some(PDF),
        _ => None,
    }
}

fn head_bytes(data: &[u8], max: usize) -> &[u8] {
    &data[..data.len().min(max)]
}

pub fn has_ending(path: &str) -> bool {
    let end = Path::new(path).extension().and_then(|e| e.to_str());
    end.is_some_and(|e| ENDINGS.contains(&&*e.to_ascii_lowercase()))
}

/// The pictures and PDFs named with an @ in a text, each once.
pub fn mentions(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut before = ' ';
    for (at, c) in text.char_indices() {
        let starts = c == '@' && (before.is_whitespace() || "([{\"'`,;:".contains(before));
        before = c;
        if !starts {
            continue;
        }
        let rest = &text[at + 1..];
        let name = match rest.chars().next() {
            Some(q @ ('"' | '\'' | '`')) => rest[1..].split(q).next().unwrap_or("").to_string(),
            _ => word(rest),
        };
        if has_ending(&name) && !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

/// Pictures and PDFs that a text names by their whole path, as a terminal types it when a file is dropped on it: plain,
/// in quotes, with backslashes, or as an address that begins with file://. Whether they exist is not looked at.
pub fn dropped(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut before = ' ';
    // After a name that was found, go on behind it.
    let mut from = 0;
    for (at, c) in text.char_indices() {
        let starts = at >= from && before.is_whitespace();
        before = c;
        if !starts {
            continue;
        }
        let rest = &text[at..];
        let (name, len) = match c {
            '"' | '\'' => {
                let inside = rest[1..].split(c).next().unwrap_or("");
                (inside.to_string(), inside.len() + 2)
            }
            _ => (word(rest), 1),
        };
        let name = match name.strip_prefix("file://") {
            // With the name of this machine before the path, or without.
            Some(url) => match url.find('/') {
                Some(slash) => unescaped(&url[slash..]),
                None => continue,
            },
            None => name,
        };
        if (name.starts_with('/') || name.starts_with("~/")) && has_ending(&name) {
            from = at + len;
            if !out.contains(&name) {
                out.push(name);
            }
        }
    }
    out
}

/// `%20` and the like in an address.
fn unescaped(url: &str) -> String {
    let mut out = vec![];
    let mut bytes = url.bytes();
    while let Some(b) = bytes.next() {
        let mut ahead = bytes.clone();
        let hex = (ahead.next(), ahead.next());
        let digit = |b: Option<u8>| char::from(b?).to_digit(16);
        match (b, digit(hex.0), digit(hex.1)) {
            (b'%', Some(a), Some(c)) => {
                out.push((a * 16 + c) as u8);
                bytes = ahead;
            }
            _ => out.push(b),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Up to the next space that has no backslash, without the punctuation of the sentence around it.
fn word(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.extend(chars.next()),
            c if c.is_whitespace() => break,
            c => out.push(c),
        }
    }
    while !has_ending(&out) && out.ends_with(|c: char| c.is_ascii_punctuation()) {
        out.pop();
    }
    out
}

/// Whether the end is there. A picture that is still being written, or whose copy broke off, would only make the server
/// refuse the request. Making pictures smaller is up to the provider, which knows what its server takes.
fn is_whole(data: &[u8], mime: &str) -> bool {
    let end = &data[data.len().saturating_sub(64 << 10)..];
    let has = |mark: &[u8]| end.windows(mark.len()).any(|w| w == mark);
    match mime {
        "image/png" => has(b"IEND"),
        "image/jpeg" => has(&[0xff, 0xd9]),
        "image/webp" => {
            let size: [u8; 4] = data[4..8].try_into().unwrap_or_default();
            data.len() >= u32::from_le_bytes(size) as usize + 8
        }
        _ => true,
    }
}

/// Beside the file first, so that a crash never leaves half of it under the final name.
fn put(path: &Path, data: &[u8]) -> std::io::Result<()> {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{n}.tmp"));
    let mut file = std::fs::File::create(&tmp)?;
    file.write_all(data)?;
    file.sync_data()?;
    std::fs::rename(&tmp, path)
}

impl Store {
    pub fn new(session: &Path) -> Self {
        let mut dir = std::path::absolute(session)
            .unwrap_or_else(|_| session.into())
            .into_os_string();
        dir.push(".media");
        Self {
            dir: dir.into(),
            known: Mutex::default(),
        }
    }

    fn keep(&self, name: &str, data: &[u8]) -> anyhow::Result<Media> {
        let mime =
            sniff(data).context("it is not a PNG, JPEG, GIF or WebP picture and not a PDF")?;
        ensure!(is_whole(data, mime), "it is damaged, its end is missing");
        let ending = mime.rsplit('/').next().unwrap_or_default();
        let hash = blake3::hash(data).to_hex();
        let path = self.dir.join(format!("{}.{ending}", &hash[..32]));
        if !path.is_file() {
            std::fs::create_dir_all(&self.dir)
                .and_then(|()| put(&path, data))
                .with_context(|| format!("cannot store it in {}", self.dir.display()))?;
        }
        Ok(Media {
            name: name.into(),
            mime: mime.into(),
            path,
        })
    }

    fn file_name(media: &Media) -> String {
        let name = media.path.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    }

    pub fn doc(&self, media: &Media) -> Arc<Doc> {
        let name = Self::file_name(media);
        if let Some(doc) = lock(&self.known).get(&name) {
            return doc.clone();
        }
        // The session may have moved since.
        let here = self.dir.join(&name);
        let path = [here, media.path.clone()].into_iter().find(|p| p.is_file());
        let pdf = path.as_ref().filter(|_| media.mime == PDF);
        let data = pdf.and_then(|p| std::fs::read(p).ok());
        let doc = Doc {
            size: data.as_ref().map_or(0, Vec::len),
            encrypted: data.is_some_and(|d| d.windows(8).any(|w| w == b"/Encrypt")),
            text: std::fs::read_to_string(self.dir.join(format!("{name}.txt"))).ok(),
            path,
        };
        let doc = Arc::new(doc);
        lock(&self.known).insert(name, doc.clone());
        doc
    }

    fn keep_text(&self, media: &Media, text: &str) {
        let name = Self::file_name(media);
        let _ = put(&self.dir.join(format!("{name}.txt")), text.as_bytes());
        lock(&self.known).remove(&name);
    }

    /// Whether the model gets the file itself.
    fn as_file(&self, media: &Media, sees: Sees, room: usize) -> bool {
        let doc = self.doc(media);
        if doc.path.is_none() {
            return false;
        }
        if media.mime != PDF {
            return sees.pictures.unwrap_or(true);
        }
        let short = doc.size <= MAX_PDF && doc.pages().is_none_or(|p| p <= MAX_PAGES);
        // When nobody knows, text is the safer choice.
        let sees = sees.pdfs.unwrap_or(doc.words().is_none());
        sees && short && !doc.encrypted && (room >= ROOM_FOR_PDF || doc.words().is_none())
    }

    /// Files as this model can use them: themselves, or words about what is in them or why not. Those go to the end of
    /// the message that the files belong to.
    pub fn present(
        &self,
        messages: Vec<Message>,
        sees: Sees,
        room: usize,
        max: usize,
    ) -> Vec<Message> {
        let mut out: Vec<Message> = vec![];
        for message in messages {
            let Message::Files { files } = message else {
                out.push(message);
                continue;
            };
            let (mut files, rest): (Vec<_>, Vec<_>) =
                files.into_iter().partition(|m| self.as_file(m, sees, room));
            for media in &rest {
                add_words(&mut out, &self.in_words(media, max));
            }
            for media in &mut files {
                if let Some(path) = &self.doc(media).path {
                    media.path = path.clone();
                }
            }
            if !files.is_empty() {
                out.push(Message::Files { files });
            }
        }
        out
    }

    fn in_words(&self, media: &Media, max: usize) -> String {
        let doc = self.doc(media);
        let name = &media.name;
        match (doc.words(), &doc.path) {
            (Some(text), _) => {
                let pages = doc.pages().unwrap_or(1);
                let mut out =
                    format!("[The text of {name}, {pages} pages. Pictures in it are missing.]\n");
                let text = text.replace('\x0c', "\n");
                let part = head(&text, max);
                out.push_str(part);
                if part.len() < text.len() {
                    let line = part.lines().count();
                    out.push_str(&format!(
                        "\n[Cut here. To go on, use `read` with path \"{name}\" and offset {line}.]"
                    ));
                }
                out
            }
            (None, None) => format!("[{name} was attached here, but the stored copy is gone.]"),
            (None, _) if media.mime == PDF => format!(
                "[{name} is attached but cannot be shown to you: it has no readable text{}. Say so to the user.]",
                if doc.text.is_none() {
                    ", or pdftotext (from poppler) is not installed"
                } else {
                    ", so its pages are probably scans"
                }
            ),
            (None, _) => format!(
                "[The picture {name} cannot be shown to you, because this model does not look at pictures. Say so, and do \
                 not guess what is in it.]"
            ),
        }
    }
}

/// Words that take the place of files, in the message they came with.
pub fn add_words(before: &mut Vec<Message>, words: &str) {
    match before.last_mut() {
        Some(Message::User { text } | Message::Tool { output: text, .. }) => {
            text.push_str("\n\n");
            text.push_str(words);
        }
        _ => before.push(Message::User { text: words.into() }),
    }
}

/// `~` as the user means it.
fn from_home(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), std::env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => path.into(),
    }
}

impl Engine {
    /// Stores the pictures and PDFs that `text` names. `typed` is the part that the user wrote by hand, and only that can
    /// name files outside the project. What could not be attached is told to the user, and the prompt goes on.
    pub async fn attach(&self, at: StepId, text: &str, typed: &str) -> Vec<Media> {
        let mut names = mentions(text);
        let paths = dropped(typed);
        let there = tokio::task::spawn_blocking(move || {
            // A path in a sentence may well lead to nothing.
            let real = paths.into_iter().filter(|p| from_home(p).is_file());
            real.collect::<Vec<_>>()
        });
        let there = there.await.unwrap_or_default();
        names.extend(
            there
                .iter()
                .filter(|p| !names.contains(p))
                .cloned()
                .collect::<Vec<_>>(),
        );
        if names.is_empty() || lock(&self.session).tree.get(at).is_none() {
            return vec![];
        }
        let mut problems = vec![];
        for name in names.split_off(names.len().min(MAX_FILES)) {
            problems.push(format!(
                "{name}: only {MAX_FILES} files fit into one message"
            ));
        }
        let mut found = vec![];
        let work = async {
            let layer = self.open_layer(at).await?;
            for name in &names {
                let outside = typed.contains(name.as_str())
                    || there.contains(name)
                    || mentions(typed).contains(name);
                match self.attach_one(layer, name, outside).await {
                    Ok(media) if found.contains(&media) => {}
                    Ok(media) => found.push(media),
                    Err(e) => problems.push(format!("{name}: {e:#}")),
                }
            }
            self.abandon(layer, None).await;
            anyhow::Ok(())
        };
        let done = tokio::select! {
            _ = self.stop.cancelled() => return vec![],
            done = tokio::time::timeout(PATIENCE, work) => done,
        };
        match done {
            Ok(Ok(())) => {}
            Ok(Err(e)) => problems.push(format!("{e:#}")),
            Err(_) => problems.push("reading the files took too long".into()),
        }
        if !problems.is_empty() {
            self.notice("Not attached", problems.join("\n"));
        }
        found
    }

    async fn attach_one(&self, layer: LayerId, name: &str, outside: bool) -> anyhow::Result<Media> {
        let project = &self.opts.project;
        let path = from_home(name);
        let inside = crate::tools::within(&path, project).unwrap_or(&path);
        let climbs = inside
            .components()
            .any(|c| c == std::path::Component::ParentDir);
        let data = if inside.is_absolute() || climbs {
            ensure!(outside, "it lies outside the project");
            let path = project.join(path);
            tokio::task::spawn_blocking(move || from_disk(&path)).await??
        } else {
            let inside = inside.to_string_lossy();
            self.files
                .read(layer, &inside)
                .await?
                .ok_or(anyhow!("there is no such file"))?
        };
        self.store(layer, name, data).await
    }

    /// Stores a file, and the text of a PDF with it, read in the sandbox in a layer that is thrown away.
    pub async fn store(&self, layer: LayerId, name: &str, data: Vec<u8>) -> anyhow::Result<Media> {
        ensure!(!data.is_empty(), "it is empty");
        let (store, given) = (self.media.clone(), name.to_string());
        let data = Arc::new(data);
        let bytes = data.clone();
        let kept = tokio::task::spawn_blocking(move || store.keep(&given, &bytes)).await??;
        if kept.mime == PDF
            && self.media.doc(&kept).text.is_none()
            && let Some(text) = self.pdf_text(layer, &data).await
        {
            self.media.keep_text(&kept, &text);
        }
        Ok(kept)
    }

    /// None when no tool on this machine can read it.
    async fn pdf_text(&self, layer: LayerId, data: &[u8]) -> Option<String> {
        const NAME: &str = ".rewind-reads-this";
        self.files
            .write(layer, &format!("{NAME}.pdf"), data)
            .await
            .ok()?;
        let cx = Cx {
            files: &*self.files,
            limits: &self.opts.limits,
            layer,
            hosts: &[],
            cancel: &self.stop,
        };
        let line = format!(
            "if command -v pdftotext >/dev/null; then pdftotext -q -layout -enc UTF-8 {NAME}.pdf {NAME}.txt; \
             else mutool draw -q -F txt -o {NAME}.txt {NAME}.pdf; fi"
        );
        let done = cx.exec(line, 15, false, |_| {}).await.ok()?;
        if done.code != Some(0) {
            return None;
        }
        let text = self
            .files
            .read(layer, &format!("{NAME}.txt"))
            .await
            .ok()??;
        Some(String::from_utf8_lossy(&text).into_owned())
    }
}

/// A pipe or device would hang.
fn from_disk(path: &Path) -> anyhow::Result<Vec<u8>> {
    let meta = match std::fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => bail!("there is no such file"),
        meta => meta?,
    };
    ensure!(meta.is_file(), "it is not a file");
    ensure!(meta.len() <= MAX_FILE, "it is larger than 64 MB");
    Ok(std::fs::read(path)?)
}

/// What the `read` tool answers for a picture or PDF.
pub enum Shown {
    /// The file comes after the results of this step.
    File(Media, String),
    /// Its text, to be shown in parts like any other.
    Text(String),
}

impl Engine {
    pub async fn look(
        &self,
        name: &str,
        media: Media,
        whole: bool,
        sees: Sees,
        room: usize,
    ) -> anyhow::Result<Shown> {
        let doc = self.media.doc(&media);
        if self.media.as_file(&media, sees, room) && (whole || doc.words().is_none()) {
            let about = match doc.pages() {
                Some(1) => format!("{name}, a PDF with one page, follows."),
                Some(n) => format!("{name}, a PDF with {n} pages, follows."),
                None => format!("{name} follows."),
            };
            return Ok(Shown::File(media, about));
        }
        if let Some(text) = doc.words() {
            return Ok(Shown::Text(text.replace('\x0c', "\n")));
        }
        bail!(cut_middle(self.media.in_words(&media, 0), 2000))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n and so on \0\0\0\0IEND\xae\x42\x60\x82";

    #[test]
    fn names_in_a_prompt() {
        let all = mentions(
            "@a.png, (@b/c.JPG) and \"@d.pdf\". See @\"my shot.webp\" or @my\\ other.gif! me@x.png @e.rs @a.png \
             @~/f.jpeg: @`g h.pdf`",
        );
        let want = [
            "a.png",
            "b/c.JPG",
            "d.pdf",
            "my shot.webp",
            "my other.gif",
            "~/f.jpeg",
            "g h.pdf",
        ];
        assert_eq!(all, want);
        for none in ["", "@", "@\"", "@\\", "@.", "a@b.png", "@png", "@é"] {
            assert!(mentions(none).is_empty(), "{none}");
        }
    }

    #[test]
    fn files_dropped_on_the_terminal() {
        for (said, want) in [
            ("look at /p/a b.png", vec![]),
            ("look at /p/a.png, please", vec!["/p/a.png"]),
            (
                "'/p/a b.png' and \"/p/c d.pdf\"",
                vec!["/p/a b.png", "/p/c d.pdf"],
            ),
            ("/p/a\\ b.png ~/x.jpg", vec!["/p/a b.png", "~/x.jpg"]),
            ("file:///p/a%20b%C3%A9.png", vec!["/p/a bé.png"]),
            ("file://box/p/a.png", vec!["/p/a.png"]),
            (
                "file://a.png p/a.png https://x.org/a.png @/p/a.png /p/a.rs % '",
                vec![],
            ),
        ] {
            assert_eq!(dropped(said), want, "{said}");
        }
        assert_eq!(unescaped("/a%2"), "/a%2");
    }

    #[test]
    fn only_whole_pictures_are_taken() {
        for (data, whole) in [
            (PNG.to_vec(), true),
            (PNG[..PNG.len() - 12].to_vec(), false),
            (b"\xff\xd8\xff rest \xff\xd9".to_vec(), true),
            (b"\xff\xd8\xff rest".to_vec(), false),
            (b"RIFF\x05\0\0\0WEBP.".to_vec(), true),
            (b"RIFF\x06\0\0\0WEBP.".to_vec(), false),
            (b"GIF89a".to_vec(), true),
        ] {
            assert_eq!(is_whole(&data, sniff(&data).unwrap()), whole, "{data:?}");
        }
        for no in [&b""[..], b"RIFF", b"RIFF\x06\0\0\0WAVE", b"text"] {
            assert_eq!(sniff(no), None);
        }
    }

    #[test]
    fn files_are_stored_once_and_found_after_a_move() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(&dir.path().join("a.jsonl"));
        let one = store.keep("x.png", PNG).unwrap();
        let two = store.keep("y.png", PNG).unwrap();
        assert_eq!((&one.path, one.name.as_str()), (&two.path, "x.png"));
        assert_eq!(
            std::fs::read_dir(dir.path().join("a.jsonl.media"))
                .unwrap()
                .count(),
            1
        );
        assert!(store.keep("z.png", b"hello").is_err());

        std::fs::rename(
            dir.path().join("a.jsonl.media"),
            dir.path().join("b.jsonl.media"),
        )
        .unwrap();
        let moved = Store::new(&dir.path().join("b.jsonl"));
        let files = Message::Files { files: vec![one] };
        let shown = moved.present(vec![files.clone()], Sees::default(), 0, 1000);
        let [Message::Files { files: f }] = &shown[..] else {
            panic!("{shown:?}")
        };
        assert!(f[0].path.is_file());
        // The old place is empty now.
        let gone = store_text(Store::new(&dir.path().join("a.jsonl")).present(
            vec![files.clone()],
            Sees::default(),
            0,
            1000,
        ));
        assert!(gone.contains("stored copy is gone"), "{gone}");
        let blind = Sees {
            pictures: Some(false),
            pdfs: Some(false),
        };
        assert!(
            store_text(moved.present(vec![files], blind, 0, 1000))
                .contains("does not look at pictures")
        );
    }

    fn store_text(m: Vec<Message>) -> String {
        match &m[..] {
            [Message::User { text }] => text.clone(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_pdf_is_a_file_or_text() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(&dir.path().join("a.jsonl"));
        let pdf = store.keep("x.pdf", b"%PDF-1.4 and so on").unwrap();
        let show = |sees, room| {
            store.present(
                vec![Message::Files {
                    files: vec![pdf.clone()],
                }],
                sees,
                room,
                60,
            )
        };
        let sees = |pdfs| Sees {
            pictures: Some(true),
            pdfs: Some(pdfs),
        };
        assert!(store_text(show(sees(false), 200_000)).contains("pdftotext"));
        assert!(matches!(
            show(Sees::default(), 200_000)[0],
            Message::Files { .. }
        ));

        store.keep_text(
            &pdf,
            &"one line\n"
                .repeat(20)
                .replace("line\none", "line\n\x0cone"),
        );
        assert!(matches!(
            show(sees(true), 200_000)[0],
            Message::Files { .. }
        ));
        for as_text in [
            show(sees(false), 200_000),
            show(Sees::default(), 200_000),
            show(sees(true), 8_000),
        ] {
            let text = store_text(as_text);
            assert!(
                text.starts_with("[The text of x.pdf, 19 pages") && text.contains("offset 12"),
                "{text}"
            );
        }
        // Too many pages to show as pictures.
        store.keep_text(&pdf, &"one line\n\x0c".repeat(30));
        assert!(store_text(show(sees(true), 200_000)).contains("30 pages"));
        store.keep_text(&pdf, "\x0c\x0c");
        assert!(store_text(show(sees(false), 200_000)).contains("probably scans"));
    }
}
