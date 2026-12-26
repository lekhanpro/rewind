//! `rewind sessions --from claude` and `--from codex`: what other agents talked about in this project, taken over as text.
//! Only runs when the user names the agent. Reads their transcripts, and no other file of theirs.
//!
//! Claude Code, by its documentation of the .claude directory and the source of its Agent SDK (`_internal/sessions.py`):
//!   <~/.claude or CLAUDE_CONFIG_DIR>/projects/<path with - for all but letters and digits>/<uuid>.jsonl
//! Codex, by its source (`codex-rs/rollout`, `codex-rs/protocol`):
//!   <~/.codex or CODEX_HOME>/sessions/<year>/<month>/<day>/rollout-<time>-<uuid>.jsonl, and flat in archived_sessions/

use crate::{age, config, place::Store, setup, tidy};
use anyhow::{Context, Result, ensure};
use rw_engine::Said;
use rw_tui::clean;
use serde_json::Value;
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

/// How many the list shows, newest first.
const SHOWN: usize = 30;
/// Folder names of Claude Code are cut there, with a hash behind.
const LONGEST: usize = 200;

#[derive(Clone, Copy, PartialEq)]
pub enum Agent {
    Claude,
    Codex,
}

/// A conversation as far as it is taken over.
#[derive(Debug, Default)]
struct Talk {
    /// The name the user gave it there.
    name: Option<String>,
    said: Vec<Said>,
}

impl Talk {
    fn title(&self) -> String {
        let first = self.said.iter().find(|s| s.by_user);
        let first = first.and_then(|s| s.text.lines().find(|l| !l.trim().is_empty()));
        let title = self.name.as_deref().or(first).unwrap_or_default();
        clean(title.trim()).chars().take(60).collect()
    }

    fn count(&self, by_user: bool) -> usize {
        self.said.iter().filter(|s| s.by_user == by_user).count()
    }
}

struct Found {
    id: String,
    file: PathBuf,
    at: SystemTime,
}

impl Agent {
    /// Only these two words. A folder of that name can be written as ./claude.
    pub fn named(word: &Path) -> Option<Self> {
        match word.to_str()? {
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
        }
    }

    fn word(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    fn home(self) -> Result<PathBuf> {
        let (var, usual) = match self {
            Self::Claude => ("CLAUDE_CONFIG_DIR", ".claude"),
            Self::Codex => ("CODEX_HOME", ".codex"),
        };
        match std::env::var_os(var).filter(|v| !v.is_empty()) {
            Some(dir) => Ok(dir.into()),
            None => Ok(config::home()?.join(usual)),
        }
    }

    /// Its conversations about this project, newest first, and how many files are packed so that they cannot be read.
    fn find(self, home: &Path, project: &[PathBuf]) -> (Vec<Found>, usize) {
        let mut packed = 0;
        let mut found: Vec<Found> = match self {
            Self::Claude => claude_files(home, project),
            Self::Codex => {
                let mut files = vec![];
                walk(&home.join("sessions"), 3, &mut files);
                walk(&home.join("archived_sessions"), 0, &mut files);
                files.retain(|f| name_of(f).starts_with("rollout-"));
                packed = files
                    .iter()
                    .filter(|f| name_of(f).ends_with(".jsonl.zst"))
                    .count();
                files.retain(|f| name_of(f).ends_with(".jsonl"));
                files
            }
        }
        .into_iter()
        .filter_map(|file| {
            let (id, cwd) = match self {
                Self::Claude => claude_about(&file)?,
                Self::Codex => codex_about(&file)?,
            };
            let here = project.contains(&cwd)
                || cwd.canonicalize().is_ok_and(|real| project.contains(&real));
            let at = file.metadata().and_then(|m| m.modified()).ok()?;
            here.then_some(Found { id, file, at })
        })
        .collect();
        found.sort_by(|a, b| (b.at, &b.id).cmp(&(a.at, &a.id)));
        (found, packed)
    }

    fn read(self, file: &Path) -> Result<Talk> {
        let lines = lines(file)?;
        Ok(match self {
            Self::Claude => claude_talk(lines),
            Self::Codex => codex_talk(lines),
        })
    }
}

/// Lists them, or takes over the one whose number begins with `id`. `asked` is the project in the words of the user.
pub fn arrive(
    store: &Store,
    project: &Path,
    asked: Option<&Path>,
    agent: Agent,
    id: Option<&str>,
) -> Result<()> {
    let home = setup(agent.home())?;
    let mut here = vec![crate::place::spelled(asked, project), project.to_path_buf()];
    here.dedup();
    let (found, packed) = agent.find(&home, &here);
    match id {
        Some(id) => setup(import(store, project, agent, &found, id)),
        None => list(agent, &found, packed, project),
    }
}

fn list(agent: Agent, found: &[Found], packed: usize, project: &Path) -> Result<()> {
    let mut out = std::io::stdout().lock();
    let mut any = false;
    for f in found.iter().take(SHOWN) {
        let Ok(talk) = agent.read(&f.file) else {
            continue;
        };
        if talk.said.is_empty() {
            continue;
        }
        any = true;
        let age = age(f.at.elapsed().unwrap_or_default());
        let prompts = match talk.count(true) {
            1 => " 1 prompt ".to_string(),
            n => format!("{n:>2} prompts"),
        };
        writeln!(out, "{:<36}  {age:>9}  {prompts}  {}", f.id, talk.title())?;
    }
    if found.len() > SHOWN {
        writeln!(out, "and {} older ones", found.len() - SHOWN)?;
    }
    if packed > 0 {
        let s = if packed == 1 { " is" } else { "s are" };
        writeln!(
            out,
            "{packed} older file{s} packed (.zst) and cannot be read here."
        )?;
    }
    let (name, word) = (agent.name(), agent.word());
    if any {
        writeln!(
            out,
            "\nGo on from one with: rewind sessions --from {word} --import <id>\nIts prompts and answers come along as text."
        )?;
    } else {
        let project = clean(&project.display().to_string());
        writeln!(out, "There are no conversations of {name} about {project}.")?;
    }
    Ok(())
}

fn import(store: &Store, project: &Path, agent: Agent, found: &[Found], id: &str) -> Result<()> {
    let (name, word) = (agent.name(), agent.word());
    let mut fit = found
        .iter()
        .filter(|f| !id.is_empty() && f.id.starts_with(id));
    let one = fit.next().with_context(|| {
        format!(
            "{name} has no conversation \"{id}\" about this project; `rewind sessions --from {word}` lists them"
        )
    })?;
    ensure!(
        fit.next().is_none() || one.id == id,
        "more than one begins with \"{id}\". Write more of its number"
    );
    let talk = agent.read(&one.file)?;
    ensure!(
        !talk.said.is_empty(),
        "nothing was said in that conversation"
    );
    let note = format!(
        "[Rewind: this conversation began in {name}. Only what was said came along, without calls of tools and their \
         results. The files may have changed since, so read them again before you rely on them.]"
    );
    let session = store.create(project)?;
    if let Err(e) = rw_engine::begin_with(&session.steps(), &talk.said, &note) {
        // Nobody else can have begun to use it.
        let _ = rw_layers::remove_folder(&session.dir);
        return Err(e);
    }
    if let Some(title) = &talk.name {
        store.rename(&session.id, title)?;
    }
    let (prompts, answers) = (talk.count(true), talk.count(false));
    let many = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
    println!(
        "Took over \"{}\" from {name}: {} and {}, {}.\nGo on with it: rewind --session {}",
        talk.title(),
        many(prompts, "prompt"),
        many(answers, "answer"),
        tidy::bytes(crate::place::size(&session.dir)),
        session.id
    );
    Ok(())
}

fn name_of(file: &Path) -> &str {
    file.file_name().and_then(|n| n.to_str()).unwrap_or("")
}

/// Plain files in `dir` and so many levels of folders below it. Links are left alone.
fn walk(dir: &Path, levels: usize, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        match entry.file_type() {
            Ok(t) if t.is_file() => out.push(entry.path()),
            Ok(t) if t.is_dir() && levels > 0 => walk(&entry.path(), levels - 1, out),
            _ => {}
        }
    }
}

/// The lines that are JSON objects. One that is damaged or still being written is left out.
fn lines(file: &Path) -> Result<impl Iterator<Item = Value>> {
    let shown = || format!("cannot read {}", file.display());
    let mut reader = BufReader::new(File::open(file).with_context(shown)?);
    let mut line = vec![];
    Ok(std::iter::from_fn(move || {
        loop {
            line.clear();
            if reader.read_until(b'\n', &mut line).ok()? == 0 {
                return None;
            }
            if let Ok(value @ Value::Object(_)) = serde_json::from_slice(&line) {
                return Some(value);
            }
        }
    }))
}

fn millis(entry: &Value) -> u64 {
    let at = entry["timestamp"].as_str();
    let at = at.and_then(|t| t.parse::<jiff::Timestamp>().ok());
    at.map_or(0, |t| t.as_millisecond().max(0) as u64)
}

/// All parts of a message that are text, whatever this one calls them.
fn texts(content: &Value, kinds: &[&str]) -> String {
    if let Some(text) = content.as_str() {
        return text.into();
    }
    let parts = content.as_array().into_iter().flatten();
    let parts = parts.filter(|p| p["type"].as_str().is_some_and(|t| kinds.contains(&t)));
    let parts: Vec<_> = parts.filter_map(|p| p["text"].as_str()).collect();
    parts.join("\n\n")
}

/// Without these elements, which programs add to what somebody says.
fn without(mut text: String, tags: &[&str]) -> String {
    for tag in tags {
        let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
        while let Some(from) = text.find(&open) {
            let to = text[from..].find(&close);
            let to = to.map_or(text.len(), |n| from + n + close.len());
            text.replace_range(from..to, "");
        }
    }
    text.trim().into()
}

/// Puts what somebody said in several pieces together.
fn joined(all: Vec<Said>) -> Vec<Said> {
    let mut out: Vec<Said> = vec![];
    for one in all {
        match out.last_mut() {
            // An answer without a question belongs to something that did not come along.
            None if !one.by_user => {}
            Some(last) if !last.by_user && !one.by_user => {
                last.text += "\n\n";
                last.text += &one.text;
            }
            _ => out.push(one),
        }
    }
    out
}

// ---------------------------------------------------------------- Claude Code

/// How it names the folder for a project.
fn folder_name(project: &Path) -> String {
    let path = project.to_string_lossy();
    // It counts in UTF-16.
    let dash = |c: char| match c.is_ascii_alphanumeric() {
        true => c.to_string(),
        false => "-".repeat(c.len_utf16()),
    };
    path.chars().map(dash).collect()
}

fn claude_files(home: &Path, project: &[PathBuf]) -> Vec<PathBuf> {
    let projects = home.join("projects");
    let mut files = vec![];
    for name in project.iter().map(|p| folder_name(p)) {
        if name.len() <= LONGEST {
            walk(&projects.join(name), 0, &mut files);
            continue;
        }
        let start = format!("{}-", &name[..LONGEST]);
        for entry in fs::read_dir(&projects).into_iter().flatten().flatten() {
            if entry.file_name().to_string_lossy().starts_with(&start) {
                walk(&entry.path(), 0, &mut files);
            }
        }
    }
    // Others beside them hold older versions, or are no conversations.
    files.retain(|f| name_of(f).strip_suffix(".jsonl").is_some_and(is_uuid));
    files.sort();
    files.dedup();
    files
}

fn is_uuid(name: &str) -> bool {
    let groups: Vec<_> = name.split('-').map(str::len).collect();
    let hex = |c: char| c == '-' || c.is_ascii_hexdigit();
    groups == [8, 4, 4, 4, 12] && name.chars().all(hex)
}

/// Its number, and the folder it began in. Different folders can have the same name there.
fn claude_about(file: &Path) -> Option<(String, PathBuf)> {
    let id = name_of(file).strip_suffix(".jsonl")?;
    let cwd = lines(file)
        .ok()?
        .find_map(|l| Some(l["cwd"].as_str()?.to_string()));
    Some((id.into(), cwd?.into()))
}

/// What the user typed, without what the program put around it. Empty when nothing is left.
fn claude_prompt(text: String) -> String {
    let inner = |tag: &str| {
        let from = text.split_once(&format!("<{tag}>"))?.1;
        Some(from.split_once(&format!("</{tag}>"))?.0.trim().to_string())
    };
    if let Some(name) = inner("command-name") {
        let args = inner("command-args").unwrap_or_default();
        return format!("{name} {args}").trim().into();
    }
    const ADDED: [&str; 14] = [
        "system-reminder",
        "local-command-caveat",
        "local-command-stdout",
        "local-command-stderr",
        "session-start-hook",
        "user-prompt-submit-hook",
        "task-notification",
        "ide_opened_file",
        "ide_selection",
        "ide_diagnostics",
        "bash-stdout",
        "bash-stderr",
        "tick",
        "goal",
    ];
    let text = without(text, &ADDED);
    if text.starts_with("[Request interrupted by user") {
        return String::new();
    }
    text
}

/// The entries form a tree, as people go back in it. What counts is the way to the newest one.
fn claude_talk(lines: impl Iterator<Item = Value>) -> Talk {
    let mut talk = Talk::default();
    let mut all: Vec<Value> = vec![];
    for line in lines {
        if let Some(name) = line["customTitle"].as_str() {
            talk.name = Some(name.trim().into()).filter(|n: &String| !n.is_empty());
        }
        if line["uuid"].is_string() {
            all.push(line);
        }
    }
    let yes = |e: &Value, key: &str| e[key] == true;
    let speaks = |e: &Value| {
        matches!(e["type"].as_str(), Some("user" | "assistant"))
            && !yes(e, "isSidechain")
            && !yes(e, "isMeta")
            && !e["teamName"].is_string()
    };
    let places: HashMap<&str, usize> = all
        .iter()
        .enumerate()
        .filter_map(|(n, e)| Some((e["uuid"].as_str()?, n)))
        .collect();
    let mut way = vec![];
    let mut seen = vec![false; all.len()];
    let mut at = all.iter().rposition(speaks);
    // Whether the older part is there, or only a summary of it.
    let mut whole = true;
    while let Some(n) = at.filter(|n| !std::mem::replace(&mut seen[*n], true)) {
        way.push(n);
        let to = |key: &str| all[n][key].as_str();
        at = to("parentUuid").and_then(|p| places.get(p).copied());
        if at.is_none()
            && let Some(before) = to("logicalParentUuid")
        {
            at = places.get(before).copied();
            whole &= at.is_some();
        }
    }
    let mut said = vec![];
    for entry in way.into_iter().rev().map(|n| &all[n]) {
        let summary = yes(entry, "isCompactSummary") && whole;
        if !speaks(entry) || summary || yes(entry, "isApiErrorMessage") {
            continue;
        }
        let by_user = entry["type"] == "user";
        let text = texts(&entry["message"]["content"], &["text"]);
        let text = match by_user {
            true => claude_prompt(text),
            false => text.trim().into(),
        };
        if !text.is_empty() {
            let at = millis(entry);
            said.push(Said { by_user, text, at });
        }
    }
    // Commands such as /clear are for the program. Those that somebody answered are prompts.
    let answered = |n: usize| said.get(n + 1).is_some_and(|s: &Said| !s.by_user);
    let keep: Vec<bool> = (0..said.len())
        .map(|n| !said[n].by_user || !said[n].text.starts_with('/') || answered(n))
        .collect();
    let mut keep = keep.into_iter();
    said.retain(|_| keep.next().unwrap_or(true));
    talk.said = joined(said);
    talk
}

// ---------------------------------------------------------------- Codex

/// Its number and folder. None for the work of its helpers, and for very old files, which do not name a folder.
fn codex_about(file: &Path) -> Option<(String, PathBuf)> {
    let first = lines(file).ok()?.next()?;
    let about = &first["payload"];
    let helper = about["source"].is_object() && !about["source"]["custom"].is_string()
        || about["parent_thread_id"].is_string();
    if first["type"] != "session_meta" || helper {
        return None;
    }
    Some((about["id"].as_str()?.into(), about["cwd"].as_str()?.into()))
}

enum Heard {
    /// As an event for the interface, which has exactly what the user typed.
    Typed(Said),
    /// As a message to the model, some of which the program adds.
    Sent(Said),
    Answer(Said),
    /// An answer as an event. Older versions kept nothing else.
    Shown(Said),
    /// So many prompts were taken back, with all that came after.
    Back(usize),
}

/// The IDE puts what is open there before what the user typed.
fn codex_prompt(text: &str) -> String {
    let typed = text.split_once("## My request for Codex:");
    typed.map_or(text, |t| t.1).trim().into()
}

fn codex_talk(lines: impl Iterator<Item = Value>) -> Talk {
    let mut heard = vec![];
    for line in lines {
        let (at, p) = (millis(&line), &line["payload"]);
        let kind = p["type"].as_str().unwrap_or_default();
        let said = |by_user, text: String| Said { by_user, text, at };
        match (line["type"].as_str().unwrap_or_default(), kind) {
            ("event_msg", "user_message") => {
                let text = p["message"].as_str().unwrap_or_default();
                heard.push(Heard::Typed(said(true, codex_prompt(text))));
            }
            ("event_msg", "item_completed") if p["item"]["type"] == "UserMessage" => {
                let text = texts(&p["item"]["content"], &["text"]);
                heard.push(Heard::Typed(said(true, codex_prompt(&text))));
            }
            ("event_msg", "agent_message") => {
                let text = p["message"].as_str().unwrap_or_default();
                heard.push(Heard::Shown(said(false, text.trim().into())));
            }
            ("event_msg", "thread_rolled_back") => {
                heard.push(Heard::Back(p["num_turns"].as_u64().unwrap_or(0) as usize));
            }
            ("response_item", "message") if p["role"] == "assistant" => {
                let text = texts(&p["content"], &["output_text", "text"]);
                heard.push(Heard::Answer(said(false, text.trim().into())));
            }
            ("response_item", "message") if p["role"] == "user" => {
                let text = texts(&p["content"], &["input_text", "text"]);
                let added = text.trim_start().starts_with(['<'])
                    || text.starts_with("# AGENTS.md instructions");
                if !added {
                    heard.push(Heard::Sent(said(true, codex_prompt(&text))));
                }
            }
            _ => {}
        }
    }
    let typed = heard.iter().any(|h| matches!(h, Heard::Typed(_)));
    let answered = heard.iter().any(|h| matches!(h, Heard::Answer(_)));
    let mut all: Vec<Said> = vec![];
    for one in heard {
        match one {
            Heard::Typed(s) => all.push(s),
            Heard::Sent(s) if !typed => all.push(s),
            Heard::Answer(s) => all.push(s),
            Heard::Shown(s) if !answered => all.push(s),
            Heard::Back(turns) => {
                let prompts = all.iter().enumerate().rev().filter(|s| s.1.by_user);
                if let Some((n, _)) = prompts.take(turns).last() {
                    all.truncate(n);
                }
            }
            Heard::Sent(_) | Heard::Shown(_) => {}
        }
    }
    all.retain(|s| !s.text.is_empty());
    Talk {
        name: None,
        said: joined(all),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn told(talk: &Talk) -> Vec<(bool, &str)> {
        let all = talk.said.iter();
        all.map(|s| (s.by_user, s.text.as_str())).collect()
    }

    #[test]
    fn folders_of_claude_code() {
        let name = |p: &str| folder_name(Path::new(p));
        assert_eq!(name("/home/me/my_app.v2"), "-home-me-my-app-v2");
        assert_eq!(name("/x/é😀"), "-x----");
        assert!(is_uuid("0f3e2d1c-0000-4000-8000-00000000000a"));
        for no in [
            "agent-1",
            "0f3e2d1c-0000-4000-8000-00000000000a.superseded-1",
            "",
        ] {
            assert!(!is_uuid(no), "{no}");
        }
    }

    #[test]
    fn claude_code_goes_the_way_to_the_newest_entry() {
        let entry = |id: &str, parent: Option<&str>, who: &str, content: Value| {
            json!({"uuid": id, "parentUuid": parent, "type": who, "message": {"role": who, "content": content},
                "timestamp": "2026-12-01T10:00:00.000Z"})
        };
        let with = |mut e: Value, key: &str, value: Value| {
            e[key] = value;
            e
        };
        let text = |t: &str| json!([{"type": "text", "text": t}]);
        let call = json!([{"type": "thinking", "thinking": "SECRET"}, {"type": "text", "text": "I look."},
            {"type": "tool_use", "id": "t", "name": "Read", "input": {"file_path": "SECRET"}}]);
        let result = json!([{"type": "tool_result", "tool_use_id": "t", "content": "SECRET"}]);
        let boundary = json!({"uuid": "h", "parentUuid": null, "logicalParentUuid": "g", "type": "system",
            "subtype": "compact_boundary"});
        let lines = vec![
            json!({"type": "summary", "summary": "SECRET", "leafUuid": "a"}),
            entry(
                "a",
                None,
                "user",
                json!("fix it <system-reminder>SECRET</system-reminder>"),
            ),
            entry("b", Some("a"), "assistant", call),
            entry("c", Some("b"), "user", result),
            with(
                entry("s", Some("b"), "assistant", text("SECRET")),
                "isSidechain",
                json!(true),
            ),
            entry("d", Some("c"), "assistant", text("Fixed.")),
            // The user went back from here.
            entry("e", Some("d"), "user", json!("SECRET")),
            entry("f", Some("e"), "assistant", text("SECRET")),
            entry("g", Some("d"), "user", text("now test it")),
            boundary.clone(),
            with(
                entry("i", Some("h"), "user", json!("SECRET")),
                "isCompactSummary",
                json!(true),
            ),
            with(
                entry("j", Some("i"), "user", json!("SECRET")),
                "isMeta",
                json!(true),
            ),
            entry(
                "k",
                Some("j"),
                "user",
                json!("<command-name>/clear</command-name><command-args></command-args>"),
            ),
            entry(
                "l",
                Some("k"),
                "user",
                json!("<local-command-stdout>SECRET</local-command-stdout>"),
            ),
            entry(
                "m",
                Some("l"),
                "user",
                json!("<command-name>/review</command-name> <command-args>all</command-args>"),
            ),
            entry("n", Some("m"), "assistant", text("All good.")),
            json!({"type": "custom-title", "customTitle": "The fix", "sessionId": "x"}),
        ];
        let talk = claude_talk(lines.clone().into_iter());
        assert_eq!(talk.name.as_deref(), Some("The fix"));
        assert_eq!(
            told(&talk),
            [
                (true, "fix it"),
                (false, "I look.\n\nFixed."),
                (true, "now test it"),
                (true, "/review all"),
                (false, "All good."),
            ]
        );
        assert_eq!(talk.said[0].at, 1_796_119_200_000);
        // When the older part is gone, its summary is all there is.
        let talk = claude_talk(lines.into_iter().skip(9));
        assert_eq!(told(&talk)[0], (true, "SECRET"));
    }

    #[test]
    fn codex_says_things_twice_and_takes_them_back() {
        let line = |kind: &str, payload: Value| json!({"timestamp": "2026-12-01T10:00:00.000Z", "type": kind, "payload": payload});
        let sent = |role: &str, text: &str| {
            let kind = if role == "user" {
                "input_text"
            } else {
                "output_text"
            };
            line(
                "response_item",
                json!({"type": "message", "role": role, "content": [{"type": kind, "text": text}]}),
            )
        };
        let typed = |text: &str| {
            line(
                "event_msg",
                json!({"type": "user_message", "message": text}),
            )
        };
        let shown = |text: &str| {
            line(
                "event_msg",
                json!({"type": "agent_message", "message": text}),
            )
        };
        let hidden = line(
            "response_item",
            json!({"type": "reasoning", "summary": [{"type": "summary_text", "text": "SECRET"}]}),
        );
        let ran = line(
            "response_item",
            json!({"type": "function_call_output", "call_id": "c", "output": "SECRET"}),
        );
        let events = [
            sent("developer", "SECRET"),
            sent("user", "<environment_context>SECRET</environment_context>"),
            sent("user", "fix it"),
            typed("# Context from my IDE setup:\nSECRET\n## My request for Codex:\nfix it"),
            hidden.clone(),
            sent("assistant", "I look."),
            shown("I look."),
            ran,
            sent("assistant", "Fixed."),
            shown("Fixed."),
            typed("SECRET"),
            sent("assistant", "SECRET"),
            line(
                "event_msg",
                json!({"type": "thread_rolled_back", "num_turns": 1}),
            ),
            typed("now test it"),
        ];
        let want = [
            (true, "fix it"),
            (false, "I look.\n\nFixed."),
            (true, "now test it"),
        ];
        assert_eq!(told(&codex_talk(events.into_iter())), want);

        // Newer ones keep whole items, others only the messages to the model.
        let item = |text: &str| {
            line(
                "event_msg",
                json!({"type": "item_completed", "turn_id": "1", "item":
                {"type": "UserMessage", "id": "1", "content": [{"type": "text", "text": text}]}}),
            )
        };
        let newer = [
            sent("user", "fix it"),
            item("fix it"),
            sent("assistant", "Fixed."),
        ];
        let plain = [
            sent("user", "# AGENTS.md instructions for /x"),
            sent("user", "fix it"),
            hidden,
            sent("assistant", "Fixed."),
        ];
        for lines in [newer.to_vec(), plain.to_vec()] {
            let talk = codex_talk(lines.into_iter());
            assert_eq!(told(&talk), [(true, "fix it"), (false, "Fixed.")]);
        }
    }
}
