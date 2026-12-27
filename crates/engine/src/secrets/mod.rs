//! Keeps values that look like credentials from the company that runs the model. Before a request is sent, each is replaced
//! by a placeholder such as `HIDDEN_github_token_3f9a1c2e7b04`. When the model uses that in a file or a command, the real
//! value takes its place.
//!
//! - The session keeps what tools returned, as it did before, and the model's calls as the model wrote them. So every value
//!   is found again when a session is opened, and none is written anywhere for this.
//! - A placeholder is made from the value and a random number of the session, which is kept beside it. It is the same in
//!   every request, so the provider's cache stays valid, and tells nothing about the value.
//! - It is one plain word, so it can stand in quotes, addresses and patterns like any other.

mod find;
mod shell;

use crate::compact::Part;
use crate::lock;
use anyhow::{bail, ensure};
use find::Found;
use regex::Regex;
use rw_core::*;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::ops::Range;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

/// After a text in which something was hidden.
const ABOUT: &str = "[Words that begin with HIDDEN_ stand for secrets that you do not get to see. Use them whole and \
                     unchanged: in files you write and commands you run, the real value takes their place.]";
/// Texts whose secrets are known already, so that a long conversation is not searched again for every request.
const MAX_SEEN: usize = 20_000;
/// Shorter ones would also be found in words that have nothing to do with them.
const MIN_ECHO: usize = 6;

/// A placeholder, or what is left of one.
static PLACE: LazyLock<Regex> = LazyLock::new(|| {
    let kinds = find::KINDS.join("|");
    Regex::new(&format!(
        r"HIDDEN_(?:{kinds})_(?:([0-9a-f]{{12}})|[0-9a-f]{{1,11}}\b|\.\.\.|…)"
    ))
    .expect("a fixed expression")
});

#[derive(Clone)]
struct Hidden {
    value: String,
    kind: &'static str,
    cut: bool,
}

#[derive(Default)]
struct Known {
    /// What was put into calls, the longest first when taken out again.
    used: std::collections::BTreeSet<String>,
    /// By the last part of the placeholder.
    all: HashMap<String, Hidden>,
    /// Those that are hidden wherever they are, the longest first, with their placeholders.
    anywhere: Vec<(String, String)>,
    /// What was found in a text, by its hash.
    seen: HashMap<[u8; 32], Vec<Found>>,
    /// What the user has not been told of, by kind.
    news: BTreeMap<&'static str, usize>,
    told: bool,
    kept_salt: bool,
}

pub struct Secrets {
    salt: [u8; 32],
    file: PathBuf,
    /// Off, it still knows what the placeholders of earlier stand for.
    on: bool,
    /// Steps before this one are from an earlier time, when the user was told of what is in them.
    begins: StepId,
    known: Mutex<Known>,
}

fn salt() -> [u8; 32] {
    let mut out = [0; 32];
    let read = std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut out));
    if read.is_err() {
        // Seeded by the system for each process.
        use std::hash::{BuildHasher, RandomState};
        for part in out.chunks_mut(8) {
            part.copy_from_slice(&RandomState::new().hash_one(0).to_ne_bytes());
        }
    }
    out
}

/// The texts of a message that a provider gets to read.
fn texts(message: &mut Message, on: &mut dyn FnMut(&mut String, bool)) {
    fn leaves(value: &mut Value, on: &mut dyn FnMut(&mut String, bool)) {
        match value {
            Value::String(s) => on(s, false),
            Value::Array(a) => a.iter_mut().for_each(|v| leaves(v, on)),
            Value::Object(o) => o.values_mut().for_each(|v| leaves(v, on)),
            _ => {}
        }
    }
    match message {
        Message::User { text } | Message::Tool { output: text, .. } => on(text, true),
        // It can be a password that the model made up itself, or one from before this was turned on.
        Message::Assistant { text, calls, .. } => {
            on(text, false);
            calls.iter_mut().for_each(|c| leaves(&mut c.args, on));
        }
        Message::Files { .. } => {}
    }
}

impl crate::Engine {
    /// What a program said, without the values that it was given.
    pub fn unspoken(&self, text: String) -> String {
        match &self.secrets {
            Some(secrets) => secrets.without(text),
            None => text,
        }
    }

    /// A text for a model, without the secrets in it.
    pub fn hidden(&self, text: String) -> String {
        match &self.secrets {
            Some(secrets) => secrets.in_text(text),
            None => text,
        }
    }
}

impl Secrets {
    /// None when there is nothing to do.
    pub fn open(session: &Path, tree: &Tree, on: bool) -> Option<Self> {
        let mut file = session.as_os_str().to_owned();
        file.push(".salt");
        let file = PathBuf::from(file);
        let kept = std::fs::read(&file).ok();
        let kept: Option<[u8; 32]> = kept.and_then(|b| b.try_into().ok());
        if !on && kept.is_none() {
            return None;
        }
        Some(Self {
            salt: kept.unwrap_or_else(salt),
            file,
            on,
            known: Mutex::new(Known {
                kept_salt: kept.is_some(),
                ..Known::default()
            }),
            // One that was never looked through has everything still to tell.
            begins: kept.map_or(0, |_| tree.steps.len() as StepId),
        })
    }

    fn id(&self, value: &str) -> String {
        let hash = blake3::keyed_hash(&self.salt, value.as_bytes());
        hash.to_hex()[..12].to_string()
    }

    fn placeholder(id: &str, kind: &str) -> String {
        format!("HIDDEN_{kind}_{id}")
    }

    fn learn(&self, text: &str, tell: bool) {
        let mut known = lock(&self.known);
        self.look(&mut known, text, tell);
    }

    fn look(&self, known: &mut Known, text: &str, tell: bool) -> Vec<Found> {
        let hash = *blake3::hash(text.as_bytes()).as_bytes();
        if let Some(found) = known.seen.get(&hash) {
            return found.clone();
        }
        let all = find::find(text);
        for found in &all {
            self.keep(known, &text[found.at.clone()], found, tell);
        }
        if known.seen.len() >= MAX_SEEN {
            known.seen.clear();
        }
        known.seen.insert(hash, all.clone());
        all
    }

    fn keep(&self, known: &mut Known, value: &str, found: &Found, tell: bool) {
        let id = self.id(value);
        if let Some(old) = known.all.get_mut(&id) {
            // Shown whole somewhere else.
            old.cut &= found.cut;
            return;
        }
        if !std::mem::replace(&mut known.kept_salt, true) {
            // Without it, only the calls of earlier runs cannot be understood later on.
            let mut options = std::fs::File::options();
            let file = options.write(true).create(true).truncate(true).mode(0o600);
            let _ = file
                .open(&self.file)
                .and_then(|mut f| f.write_all(&self.salt));
        }
        if found.anywhere {
            let new = (value.to_string(), Self::placeholder(&id, found.kind));
            let at = known
                .anywhere
                .partition_point(|(v, _)| v.len() >= value.len());
            known.anywhere.insert(at, new);
        }
        if tell {
            *known.news.entry(found.kind).or_default() += 1;
        }
        let hidden = Hidden {
            value: value.into(),
            kind: found.kind,
            cut: found.cut,
        };
        known.all.insert(id, hidden);
    }

    /// The text with placeholders. None when there is nothing to hide.
    fn hide(&self, text: &str) -> Option<String> {
        let mut out = String::new();
        let mut last = 0;
        let mut known = lock(&self.known);
        for found in self.look(&mut known, text, true) {
            let id = self.id(&text[found.at.clone()]);
            let Some(hidden) = known.all.get(&id) else {
                continue;
            };
            out.push_str(&text[last..found.at.start]);
            out.push_str(&Self::placeholder(&id, hidden.kind));
            last = found.at.end;
        }
        out.push_str(&text[last..]);
        for (value, place) in &known.anywhere {
            if out.contains(value.as_str()) {
                out = out.replace(value.as_str(), place);
            }
        }
        (out != text).then_some(out)
    }

    /// Hides what looks like a secret in a text by itself.
    pub fn in_text(&self, text: String) -> String {
        match self.on.then(|| self.hide(&text)).flatten() {
            Some(hidden) => format!("{hidden}\n\n{ABOUT}"),
            None => text,
        }
    }

    /// The same for a summary.
    pub fn in_note(&self, text: String) -> String {
        let hidden = self.on.then(|| self.hide(&text)).flatten();
        hidden.unwrap_or(text)
    }

    /// The same for a conversation. All of it is searched first, so that a value is hidden from its first place on.
    pub fn in_parts(&self, parts: &mut [Part]) {
        let (old, new): (Vec<_>, Vec<_>) = parts.iter_mut().partition(|p| p.step < self.begins);
        for (parts, tell) in [(old, false), (new, true)] {
            for part in parts {
                for message in &mut part.messages {
                    texts(message, &mut |text, _| self.learn(text, tell));
                }
                part.said.iter().for_each(|text| self.learn(text, tell));
            }
        }
        if !self.on || lock(&self.known).all.is_empty() {
            return;
        }
        for part in parts {
            for message in &mut part.messages {
                texts(message, &mut |text, explain| {
                    if let Some(hidden) = self.hide(text) {
                        *text = hidden;
                        if explain {
                            text.push_str(&format!("\n{ABOUT}"));
                        }
                    }
                });
            }
            for text in &mut part.said {
                if let Some(hidden) = self.hide(text) {
                    *text = hidden;
                }
            }
        }
    }

    /// What was hidden since the last time, for the user. None when there is nothing to tell.
    pub fn news(&self) -> Option<String> {
        let mut known = lock(&self.known);
        let news = std::mem::take(&mut known.news);
        if news.is_empty() {
            return None;
        }
        let one = |(kind, n): (&str, usize)| {
            let kind = kind.replace('_', " ").replace("api", "API");
            match (n, kind.as_str()) {
                // Counted by line.
                (_, "private key") => "a private key".to_string(),
                (1, _) => {
                    let an = kind.starts_with(['a', 'A', 'o']) && !kind.starts_with("one");
                    format!("{} {kind}", if an { "an" } else { "a" })
                }
                (n, _) => format!("{n} {kind}s"),
            }
        };
        let mut text = news.into_iter().map(one).collect::<Vec<_>>().join(", ");
        text.push('.');
        if !std::mem::replace(&mut known.told, true) {
            text.push_str(
                " It gets a placeholder instead, and files and commands get the real value. hide_secrets in the config \
                 turns this off.",
            );
        }
        Some(text)
    }

    /// The call with the real values in it, and those values. An error when a placeholder is damaged or cannot be used here:
    /// better nothing than a file with half a key in it.
    pub fn put_back(&self, call: &ToolCall) -> anyhow::Result<(ToolCall, Vec<String>)> {
        let mut used = vec![];
        let mut call = call.clone();
        let mut has = false;
        let mut look =
            |text: &mut String, _| has |= text.contains("HIDDEN_") && PLACE.is_match(text);
        let mut message = Message::Assistant {
            text: String::new(),
            calls: vec![call.clone()],
            opaque: None,
        };
        texts(&mut message, &mut look);
        if !has {
            return Ok((call, used));
        }
        // Some servers send the arguments as text.
        if let Value::String(raw) = &call.args
            && let Ok(args @ Value::Object(_)) = serde_json::from_str(raw)
        {
            call.args = args;
        }
        match call.name.as_str() {
            "read" | "write" | "edit" | "bash" | "ls" | "grep" | "glob" | crate::programs::TOOL => {
            }
            // They reach nobody but the user and other agents here, who know the same placeholders.
            "todo" | "task" | "skill" | rw_flow::TOOL => return Ok((call, used)),
            other => bail!(
                "`{other}` gets no hidden values, because they would go elsewhere from there. Nothing was done. Leave the \
                 value out, or use a command, which gets the real one."
            ),
        }
        let Value::Object(args) = &mut call.args else {
            return Ok((call, used));
        };
        for (name, value) in args {
            let Value::String(text) = value else { continue };
            let places = self.places(text)?;
            used.extend(places.iter().map(|p| p.1.clone()));
            *text = match name.as_str() {
                "command" => {
                    ensure!(
                        !shell::read_again(text, &places),
                        "Nothing was done: the value has signs that a program in this command, such as sed or a second shell, \
                         would read as its own. Use the edit or write tool instead, or put it into a variable first: \
                         V=HIDDEN_... sh -c 'printf %s \"$V\"'."
                    );
                    shell::put(text, &places)
                }
                // The regular expression of `grep`.
                "pattern" if call.name == "grep" => put(text, &places, literal),
                _ => put(text, &places, str::to_string),
            };
        }
        used.sort();
        used.dedup();
        lock(&self.known).used.extend(used.iter().cloned());
        Ok((call, used))
    }

    fn places(&self, text: &str) -> anyhow::Result<Vec<(Range<usize>, String)>> {
        let known = lock(&self.known);
        let mut out = vec![];
        for c in PLACE.captures_iter(text) {
            let hidden = c.get(1).and_then(|id| known.all.get(id.as_str()));
            let at = c.get(0).map(|m| m.range()).unwrap_or_default();
            let Some(hidden) = hidden else {
                bail!(
                    "`{}` is not a placeholder that was shown to you, so nothing was done. Write them whole and unchanged. \
                     Look at the place again if you need to.",
                    &text[at]
                );
            };
            ensure!(
                !hidden.cut,
                "Only a part of the value behind `{}` was read, because the output was cut there. So nothing was done. \
                 Copy or change it with a command that does not need to show it.",
                &text[at]
            );
            out.push((at, hidden.value.clone()));
        }
        Ok(out)
    }

    /// The session for a guest, who sees the files as they are and could do nothing with a placeholder but write it into one.
    /// None when there are none.
    pub fn in_plain(&self, tree: &Tree) -> Option<Tree> {
        if lock(&self.known).all.is_empty() {
            return None;
        }
        let mut tree = tree.clone();
        let messages = tree.steps.iter_mut().flat_map(|s| &mut s.messages);
        for message in messages {
            texts(message, &mut |text, _| {
                if text.contains("HIDDEN_")
                    && let Ok(places) = self.places(text)
                {
                    // It may say them in its answer, which goes to the model.
                    let values = places.iter().map(|p| p.1.clone());
                    lock(&self.known).used.extend(values);
                    *text = put(text, &places, str::to_string);
                }
            });
        }
        Some(tree)
    }

    /// Takes the values that were put into a call out of what came back, also those that nobody would know for a secret
    /// there.
    /// Values of earlier calls as well: a list of programs shows their commands.
    pub fn without(&self, mut output: String) -> String {
        let known = lock(&self.known);
        for value in known.used.iter().filter(|v| v.len() >= MIN_ECHO) {
            let id = self.id(value);
            if output.contains(value.as_str())
                && let Some(hidden) = known.all.get(&id)
            {
                output = output.replace(value.as_str(), &Self::placeholder(&id, hidden.kind));
            }
        }
        output
    }
}

fn put(text: &str, places: &[(Range<usize>, String)], how: impl Fn(&str) -> String) -> String {
    let mut out = String::new();
    let mut last = 0;
    for (at, value) in places {
        out.push_str(&text[last..at.start]);
        out.push_str(&how(value));
        last = at.end;
    }
    out + &text[last..]
}

/// Only signs that every kind of regular expression can take an escape for.
fn literal(value: &str) -> String {
    let mut out = String::new();
    for c in value.chars() {
        if r"\.+*?()|[]{}^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn each_tool_gets_the_value_in_its_own_way() {
        let dir = tempfile::tempdir().unwrap();
        let session = dir.path().join("a.jsonl");
        let secrets = Secrets::open(&session, &Tree::default(), true).unwrap();
        let value = "a.b*c$9)'x";
        let hidden = secrets.in_text(format!("MY_PASSWORD={value}"));
        let at = hidden.find("HIDDEN_password_").unwrap();
        let place = &hidden[at..at + "HIDDEN_password_".len() + 12];
        for (tool, name, given, want) in [
            (
                "grep",
                "pattern",
                format!("^{place}$"),
                r"^a\.b\*c\$9\)'x$".to_string(),
            ),
            ("grep", "path", place.into(), value.into()),
            (
                "write",
                "content",
                format!("{place}{place}"),
                format!("{value}{value}"),
            ),
            (
                "bash",
                "command",
                format!("echo {place}"),
                r"echo 'a.b*c$9)'\''x'".into(),
            ),
            (
                "job",
                "command",
                format!("run \"{place}\""),
                r#"run "a.b*c\$9)'x""#.into(),
            ),
            ("task", "prompt", place.into(), place.into()),
        ] {
            let call = ToolCall {
                id: "1".into(),
                name: tool.into(),
                args: json!({name: given}),
            };
            let (call, used) = secrets.put_back(&call).unwrap();
            assert_eq!(call.args[name], want, "{tool}");
            assert_eq!(used.len(), (tool != "task") as usize);
        }
        // Another session has other words for it, so the two cannot be brought together.
        let other = Secrets::open(&dir.path().join("b.jsonl"), &Tree::default(), true).unwrap();
        assert!(
            !other
                .in_text(format!("MY_PASSWORD={value}"))
                .contains(place)
        );
    }
}
