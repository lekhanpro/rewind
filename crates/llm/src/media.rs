//! Pictures and documents of a conversation, made ready to send.
//!
//! A file must never make a conversation unusable. What the user has just attached has to go through, or there is an
//! error that says why. Everything older, and everything a tool has read, turns into a note when it cannot be sent.

use crate::{Config, host, model_info, picture};
use anyhow::bail;
use base64::{Engine, engine::general_purpose::STANDARD};
use rw_core::{Media, Message};
use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

/// Larger than any server takes.
const LARGEST_FILE: u64 = 100 << 20;
/// Encoded files to keep in memory, in bytes.
const KEEP: usize = 256 << 20;

/// A file in base64.
#[derive(Debug, PartialEq)]
pub(crate) enum Encoded {
    Picture { mime: &'static str, data: String },
    Pdf(String),
}

impl Encoded {
    fn size(&self) -> usize {
        match self {
            Self::Picture { data, .. } | Self::Pdf(data) => data.len(),
        }
    }

    pub fn is_pdf(&self) -> bool {
        matches!(self, Self::Pdf(_))
    }

    pub fn url(&self) -> String {
        match self {
            Self::Picture { mime, data } => format!("data:{mime};base64,{data}"),
            Self::Pdf(data) => format!("data:application/pdf;base64,{data}"),
        }
    }
}

/// The file, or why it is not shown.
type File = Result<Arc<Encoded>, String>;

pub(crate) struct Attached {
    pub name: String,
    path: PathBuf,
    pub file: File,
}

/// What can go into one request.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Room {
    pub pictures: bool,
    pub pdfs: bool,
    pub count: usize,
    /// In base64.
    pub bytes: usize,
}

impl Room {
    /// As the public docs have it (checked December 2026), or careful where they say nothing.
    pub fn of(config: &Config) -> Self {
        const MB: usize = 1_000_000;
        let host = host(config);
        let (count, bytes) = match host.as_str() {
            "api.anthropic.com" => (100, 100 * MB),
            "api.openai.com" => (500, 60 * MB),
            "generativelanguage.googleapis.com" => (500, 18 * MB),
            "api.deepseek.com" => (500, 40 * MB),
            "api.groq.com" => (3, 18 * MB),
            _ => (100, 18 * MB),
        };
        let info = model_info(config);
        Self {
            pictures: info.pictures != Some(false),
            // OpenRouter turns them into text for models that cannot read them.
            pdfs: info.pdfs != Some(false) || host == "openrouter.ai",
            count,
            bytes,
        }
    }
}

/// The files of one request, by the message they belong to.
#[derive(Default)]
pub(crate) struct Files(HashMap<usize, Vec<Attached>>);

impl Files {
    /// The files that go with message `i`. For `Message::Files` itself there are only any if nothing comes before it
    /// that could carry them.
    pub fn of(&self, i: usize) -> &[Attached] {
        self.0.get(&i).map_or(&[], Vec::as_slice)
    }

    fn sent(&self) -> impl Iterator<Item = &Attached> {
        self.0.values().flatten().filter(|a| a.file.is_ok())
    }

    /// Whether there are pictures, and PDFs.
    pub fn kinds(&self) -> (bool, bool) {
        let is_pdf = |a: &Attached| a.file.as_ref().is_ok_and(|f| f.is_pdf());
        (self.sent().any(|a| !is_pdf(a)), self.sent().any(is_pdf))
    }

    /// The paths of those that joined the conversation last.
    fn newest(&self) -> Vec<PathBuf> {
        let shown = |(_, all): &(&usize, &Vec<Attached>)| all.iter().any(|a| a.file.is_ok());
        let last = self.0.iter().filter(shown).max_by_key(|(i, _)| **i);
        let all = last.into_iter().flat_map(|(_, all)| all);
        all.map(|a| a.path.clone()).collect()
    }
}

/// Splits the files of a message into notes on what is missing, and the rest.
pub(crate) fn split(files: &[Attached]) -> (Vec<String>, Vec<(&str, &Encoded)>) {
    let (mut notes, mut shown) = (vec![], vec![]);
    for a in files {
        match &a.file {
            Ok(file) => shown.push((a.name.as_str(), &**file)),
            Err(why) => notes.push(format!("[{} is not shown here: {why}]", a.name)),
        }
    }
    (notes, shown)
}

/// Text with notes above it.
pub(crate) fn noted(notes: &[String], text: &str) -> String {
    let mut all: Vec<&str> = notes.iter().map(String::as_str).collect();
    if !text.trim().is_empty() || all.is_empty() {
        all.push(text);
    }
    all.join("\n")
}

/// The files that one server has been sent so far.
#[derive(Default)]
pub(crate) struct Shelf {
    /// The stored copies never change, so each is only read and encoded once.
    ready: Mutex<HashMap<PathBuf, Arc<Encoded>>>,
    /// Those that the server did not like, with what it said.
    refused: Mutex<HashMap<PathBuf, String>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shelf {
    pub async fn attach(
        &self,
        messages: &[Message],
        room: Room,
        model: &str,
    ) -> anyhow::Result<Files> {
        let mut files = Files::default();
        if !messages.iter().any(|m| matches!(m, Message::Files { .. })) {
            return Ok(files);
        }
        let last = messages
            .iter()
            .rposition(|m| !matches!(m, Message::Files { .. }));
        let (mut found, mut all) = (vec![], vec![]);
        let mut owner = None;
        for (i, message) in messages.iter().enumerate() {
            match message {
                Message::User { .. } | Message::Tool { .. } => owner = Some(i),
                Message::Assistant { .. } => owner = None,
                Message::Files { files } => {
                    let owner = *owner.get_or_insert(i);
                    let by_tool = matches!(messages[owner], Message::Tool { .. });
                    let new = !by_tool && last.is_none_or(|l| i > l);
                    for media in files {
                        all.push(self.load(media, room, model).await);
                        found.push((owner, new, media));
                    }
                }
            }
        }
        fit(&mut all, room);
        for ((owner, new, media), file) in found.into_iter().zip(all) {
            let name = one_line(&media.name);
            if let (true, Err(why)) = (new, &file) {
                bail!("{name} cannot be sent: {why}");
            }
            files.0.entry(owner).or_default().push(Attached {
                name,
                path: media.path.clone(),
                file,
            });
        }
        Ok(files)
    }

    async fn load(&self, media: &Media, room: Room, model: &str) -> File {
        if let Some(why) = lock(&self.refused).get(&media.path) {
            return Err(why.clone());
        }
        let known = lock(&self.ready).get(&media.path).cloned();
        let file = match known {
            Some(file) => file,
            None => {
                let path = media.path.clone();
                let encoded = tokio::task::spawn_blocking(move || encode(&path)).await;
                let file = Arc::new(encoded.map_err(|_| "it could not be read".to_string())??);
                let mut ready = lock(&self.ready);
                if ready.values().map(|f| f.size()).sum::<usize>() + file.size() > KEEP {
                    ready.clear();
                }
                ready.insert(media.path.clone(), file.clone());
                file
            }
        };
        match file.is_pdf() {
            true if !room.pdfs => Err(format!(
                "{model} cannot read PDFs from this server; a command such as pdftotext can turn it into text"
            )),
            false if !room.pictures => Err(format!("{model} cannot look at pictures")),
            _ => Ok(file),
        }
    }

    /// The server did not like one of these files, and does not say which. So it was the last one to come, since the
    /// others went through before. If that did not help, it is any of them. False when there is nothing left to blame.
    pub fn blame(&self, files: &Files, said: &str, again: bool) -> bool {
        let blamed = match again {
            true => files.sent().map(|a| a.path.clone()).collect(),
            false => files.newest(),
        };
        let mut refused = lock(&self.refused);
        for path in &blamed {
            refused.insert(path.clone(), format!("the server refused it ({said})"));
        }
        !blamed.is_empty()
    }
}

/// Leaves out the oldest files when there are too many for one request. A server's cache only helps while the start of
/// a conversation stays the same, so this does not drop one with every new one, but half of them now and then.
fn fit(files: &mut [File], room: Room) {
    for file in files.iter_mut() {
        if let Some(size) = file
            .as_ref()
            .ok()
            .map(|f| f.size())
            .filter(|s| *s > room.bytes)
        {
            *file = Err(format!(
                "it is too large for this server ({} MB, and {} MB is the most)",
                size.div_ceil(1_000_000),
                room.bytes / 1_000_000
            ));
        }
    }
    let sizes: Vec<_> = files
        .iter()
        .enumerate()
        .filter_map(|(i, f)| Some((i, f.as_ref().ok()?.size())))
        .collect();
    let (mut first, mut bytes) = (0, 0);
    for (n, (_, size)) in sizes.iter().enumerate() {
        bytes += size;
        if bytes > room.bytes || n + 1 - first > room.count {
            while first < n && (bytes > room.bytes / 2 || n + 1 - first > room.count.div_ceil(2)) {
                bytes -= sizes[first].1;
                first += 1;
            }
        }
    }
    for (i, _) in &sizes[..first] {
        files[*i] = Err(if sizes.len() > room.count {
            format!(
                "this server takes at most {} files at a time, and newer ones came after it",
                room.count
            )
        } else {
            "all files together were too large, and newer ones came after it".into()
        });
    }
}

fn one_line(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(200)
        .collect();
    match name.trim() {
        "" => "file".into(),
        name => name.into(),
    }
}

fn encode(path: &Path) -> Result<Encoded, String> {
    let gone = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => "the stored copy is gone".to_string(),
        _ => format!("the stored copy cannot be read: {e}"),
    };
    let mut bytes = vec![];
    let file = std::fs::File::open(path).map_err(gone)?;
    file.take(LARGEST_FILE + 1)
        .read_to_end(&mut bytes)
        .map_err(gone)?;
    if bytes.len() as u64 > LARGEST_FILE {
        return Err(format!("it is larger than {} MB", LARGEST_FILE >> 20));
    }
    if let Some(format) = picture::format(&bytes) {
        let (mime, bytes) = picture::prepare(&bytes, format)?;
        return Ok(Encoded::Picture {
            mime,
            data: STANDARD.encode(bytes),
        });
    }
    // Some programs write a few bytes before the start.
    let start = &bytes[..bytes.len().min(1024)];
    if start.windows(5).any(|w| w == b"%PDF-") {
        return Ok(Encoded::Pdf(STANDARD.encode(bytes)));
    }
    Err("it is not a PNG, JPEG, WebP or GIF picture and not a PDF".into())
}

/// What a refusal says about the files in a request.
#[derive(Debug, PartialEq)]
pub(crate) enum Complaint {
    /// The model cannot take pictures, or PDFs, at all.
    NoPictures,
    NoPdfs,
    AtMost(u32),
    /// Something is wrong with one of them.
    Bad,
}

/// `pictures` and `pdfs` tell what was in the request.
pub(crate) fn complaint(message: &str, (pictures, pdfs): (bool, bool)) -> Option<Complaint> {
    if !pictures && !pdfs {
        return None;
    }
    let m = message.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| m.contains(w));
    let says_pdf = has(&[
        "pdf",
        "document",
        "`file`",
        "'file'",
        "\"file\"",
        "input_file",
    ]);
    let says_picture = has(&[
        "image",
        "picture",
        "vision",
        "multimodal",
        "multi-modal",
        "modalit",
        "mmproj",
    ]);
    // Servers for text alone stumble over a list where they want a string.
    let text_only = has(&[
        "expected a string",
        "must be a string",
        "valid string",
        "expected string",
        "invalid message format",
    ]);
    if !says_pdf && !says_picture && !text_only && !has(&["media", "base64"]) {
        return None;
    }
    if let Some(n) = at_most(&m) {
        return Some(Complaint::AtMost(n));
    }
    let about_this_one = has(&[
        "format",
        "media type",
        "media_type",
        "mime",
        "size",
        "large",
        "dimension",
        "resolution",
        "corrupt",
        "process",
        "decode",
        "password",
        "encrypt",
        "pages",
    ]);
    let cannot = text_only
        || !about_this_one
            && has(&[
                "support",
                "unknown variant",
                "not enabled",
                "not allowed",
                "cannot read",
                "not a ",
            ]);
    Some(match cannot {
        false => Complaint::Bad,
        true if pdfs && (says_pdf || !pictures) => Complaint::NoPdfs,
        true => Complaint::NoPictures,
    })
}

/// "At most 1 image(s) may be provided in one request.", as vLLM has it.
fn at_most(message: &str) -> Option<u32> {
    let (_, rest) = message
        .split_once("at most ")
        .or_else(|| message.split_once("maximum of "))?;
    let (number, rest) = rest.split_once(' ')?;
    rest.starts_with("image")
        .then(|| number.parse().ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(tempfile::TempDir);

    impl Folder {
        fn file(&self, name: &str, bytes: &[u8]) -> Media {
            let path = self.0.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            Media {
                name: name.into(),
                // Wrong on purpose.
                mime: "image/gif".into(),
                path,
            }
        }
        fn picture(&self, name: &str) -> Media {
            self.file(name, &picture::plain_png(8, 8))
        }
    }

    fn folder() -> Folder {
        Folder(tempfile::tempdir().unwrap())
    }

    const ROOM: Room = Room {
        pictures: true,
        pdfs: true,
        count: 100,
        bytes: 1 << 20,
    };

    fn user() -> Message {
        Message::User { text: "hi".into() }
    }
    fn reply() -> Message {
        Message::Assistant {
            text: "ok".into(),
            calls: vec![],
            opaque: None,
        }
    }
    fn result() -> Message {
        Message::Tool {
            call_id: "a".into(),
            output: String::new(),
            ok: true,
        }
    }
    fn files(files: &[&Media]) -> Message {
        Message::Files {
            files: files.iter().map(|m| (*m).clone()).collect(),
        }
    }

    async fn notes(shelf: &Shelf, messages: &[Message], room: Room) -> Result<Vec<String>, String> {
        let files = shelf.attach(messages, room, "m").await;
        let files = files.map_err(|e| e.to_string())?;
        let all = (0..messages.len()).flat_map(|i| split(files.of(i)).0);
        Ok(all.collect())
    }

    #[tokio::test]
    async fn files_find_their_message() {
        let dir = folder();
        let (a, b, c) = (
            dir.picture("a.png"),
            dir.file("b.pdf", b"\n%PDF-1.7 x"),
            dir.picture("c.png"),
        );
        let talk = [
            files(&[&a]),
            user(),
            files(&[&a]),
            files(&[&b]),
            reply(),
            result(),
            result(),
            files(&[&c]),
        ];
        let got = Shelf::default().attach(&talk, ROOM, "m").await.unwrap();
        let names = |i| {
            let all = got.of(i).iter().map(|f| f.name.clone());
            all.collect::<Vec<_>>().join(" ")
        };
        assert_eq!(
            [0, 1, 2, 5, 6, 7].map(names),
            ["a.png", "a.png b.pdf", "", "", "c.png", ""]
        );
        let (_, shown) = split(got.of(1));
        assert!(shown[0].1.url().starts_with("data:image/png;base64,iVBOR"));
        assert_eq!(
            shown[1].1.url(),
            "data:application/pdf;base64,CiVQREYtMS43IHg="
        );
        assert_eq!(got.kinds(), (true, true));
    }

    #[tokio::test]
    async fn only_new_files_of_the_user_are_an_error() {
        let dir = folder();
        let bad = dir.file("bad\n.txt", b"hello");
        let mut gone = dir.picture("gone.png");
        gone.path.push("nowhere");
        let shelf = Shelf::default();
        for (media, why) in [
            (&bad, "bad .txt cannot be sent: it is not a PNG"),
            (&gone, "gone.png cannot be sent"),
        ] {
            let error = notes(&shelf, &[user(), files(&[media])], ROOM)
                .await
                .unwrap_err();
            assert!(error.starts_with(why), "{error}");
            for talk in [
                vec![user(), files(&[media]), reply(), user()],
                vec![user(), files(&[media]), user()],
                vec![user(), reply(), result(), files(&[media])],
            ] {
                assert_eq!(notes(&shelf, &talk, ROOM).await.unwrap().len(), 1);
            }
        }
        let blind = Room {
            pictures: false,
            ..ROOM
        };
        let picture = dir.picture("a.png");
        let error = notes(&shelf, &[user(), files(&[&picture])], blind)
            .await
            .unwrap_err();
        assert_eq!(error, "a.png cannot be sent: m cannot look at pictures");
    }

    #[tokio::test]
    async fn old_files_make_room_in_large_steps() {
        let dir = folder();
        let all: Vec<_> = (0..12).map(|i| dir.picture(&format!("{i}.png"))).collect();
        let shelf = Shelf::default();
        let room = Room { count: 4, ..ROOM };
        let mut talk = vec![];
        let mut missing = vec![];
        for media in &all {
            talk.extend([user(), files(&[media])]);
            missing.push(notes(&shelf, &talk, room).await.unwrap().len());
            talk.push(reply());
        }
        assert_eq!(missing, [0, 0, 0, 0, 3, 3, 3, 6, 6, 6, 9, 9]);
        // The user must know when some of the new ones would be missing.
        let many: Vec<&Media> = all[..5].iter().collect();
        let error = notes(&shelf, &[user(), files(&many)], room)
            .await
            .unwrap_err();
        assert!(error.contains("at most 4 files"), "{error}");
        let small = Room { bytes: 20, ..ROOM };
        let error = notes(&shelf, &[user(), files(&many)], small)
            .await
            .unwrap_err();
        assert!(error.contains("too large"), "{error}");
        let one = Room { count: 1, ..ROOM };
        let talk = [
            user(),
            files(&many[..1]),
            reply(),
            user(),
            files(&many[1..2]),
        ];
        assert_eq!(notes(&shelf, &talk, one).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn blames_the_newest_first() {
        let dir = folder();
        let (a, b) = (dir.picture("a.png"), dir.picture("b.png"));
        let talk = [user(), files(&[&a]), reply(), result(), files(&[&b])];
        let shelf = Shelf::default();
        for (left, more, again) in [(1, true, false), (2, true, true), (2, false, true)] {
            let now = shelf.attach(&talk, ROOM, "m").await.unwrap();
            assert_eq!(shelf.blame(&now, "Could not process image", again), more);
            let notes = notes(&shelf, &talk, ROOM).await.unwrap();
            assert_eq!(notes.len(), left);
            assert!(notes[0].contains("the server refused it (Could not process image)"));
        }
    }

    #[test]
    fn understands_refusals() {
        use Complaint::*;
        let (picture, pdf, both) = ((true, false), (false, true), (true, true));
        for (message, sent, want) in [
            (
                "404: No endpoints found that support image input",
                picture,
                Some(NoPictures),
            ),
            (
                "unknown variant `image_url`, expected `text`",
                picture,
                Some(NoPictures),
            ),
            (
                "unknown variant `file`, expected `text` or `image_url`",
                both,
                Some(NoPdfs),
            ),
            (
                "image input is not supported - hint: you may need to provide the mmproj",
                picture,
                Some(NoPictures),
            ),
            (
                "llama3 is not a multimodal model",
                picture,
                Some(NoPictures),
            ),
            ("Input should be a valid string", picture, Some(NoPictures)),
            ("invalid message format", pdf, Some(NoPdfs)),
            (
                "At most 1 image(s) may be provided in one request.",
                picture,
                Some(AtMost(1)),
            ),
            (
                "messages.0.content.1: Could not process image",
                picture,
                Some(Bad),
            ),
            (
                "Unsupported image format. Supported formats: png",
                picture,
                Some(Bad),
            ),
            ("image exceeds 5 MB maximum", picture, Some(Bad)),
            ("The PDF specified is password protected.", pdf, Some(Bad)),
            ("max_tokens is not supported", picture, None),
            (
                "this model does not support image input",
                (false, false),
                None,
            ),
        ] {
            assert_eq!(complaint(message, sent), want, "{message}");
        }
    }
}
