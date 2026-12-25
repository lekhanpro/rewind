//! Short notes that every session in a project starts with. The file lies in the data folder, not in the project, so
//! only the user and the model write to it and it is never committed by accident.

use crate::places::Places;
use crate::read::{self, line, show};
use anyhow::{Result, anyhow, ensure};
use std::path::{Path, PathBuf};

const MAX_NOTE: usize = 500;
const MAX_NOTES: usize = 100;
const MAX_FILE: usize = 64 * 1024;
const MAX_TEXT: usize = 12_000;

/// One markdown list, which may also be edited by hand: each line that starts with `- ` is a note, everything else is
/// kept but not used.
#[derive(Clone, Debug)]
pub struct Memory {
    path: PathBuf,
}

impl Memory {
    pub fn open(places: &Places) -> Memory {
        Memory {
            path: places.data.join("memory").join(places.key() + ".md"),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn lines(&self) -> Result<Vec<String>> {
        let text = read::text(&self.path, None, MAX_FILE).map_err(|e| anyhow!(e))?;
        let Some(text) = text else {
            return Ok(vec![]);
        };
        ensure!(!text.cut, "{} is too large", show(&self.path));
        Ok(text.text.lines().map(Into::into).collect())
    }

    /// The notes, oldest first.
    pub fn list(&self) -> Result<Vec<String>> {
        let lines = self.lines()?;
        let notes = lines.iter().filter_map(|l| note(l));
        Ok(notes.map(Into::into).collect())
    }

    /// Adds a note, made into one line. One that is there already is not added again. Returns it as kept.
    pub fn add(&self, text: &str) -> Result<String> {
        let text = line(text, MAX_NOTE * 2);
        let text = text.trim_start_matches("- ").trim().to_string();
        ensure!(!text.is_empty(), "there is nothing to remember");
        let long = text.chars().count();
        ensure!(
            long <= MAX_NOTE,
            "keep it under {MAX_NOTE} characters; this has {long}"
        );
        let _lock = read::lock(&self.path)?;
        let mut lines = self.lines()?;
        let notes: Vec<&str> = lines.iter().filter_map(|l| note(l)).collect();
        if notes.contains(&text.as_str()) {
            return Ok(text);
        }
        ensure!(
            notes.len() < MAX_NOTES,
            "there are {MAX_NOTES} notes already; remove some first"
        );
        lines.push(format!("- {text}"));
        self.save(&lines)?;
        Ok(text)
    }

    /// Removes a note by its number in the list, from 1, or by its exact text. Returns what was removed.
    pub fn remove(&self, which: &str) -> Result<String> {
        let _lock = read::lock(&self.path)?;
        let mut lines = self.lines()?;
        let which = which.trim();
        let notes: Vec<(usize, &str)> = (lines.iter().enumerate())
            .filter_map(|(i, l)| Some((i, note(l)?)))
            .collect();
        let number = which.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
        let by_text = notes.iter().find(|(_, t)| *t == which);
        let found = by_text.or_else(|| notes.get(number?));
        let (at, text) = found.ok_or_else(|| anyhow!("there is no note `{}`", line(which, 80)))?;
        let (at, text) = (*at, text.to_string());
        lines.remove(at);
        self.save(&lines)?;
        Ok(text)
    }

    fn save(&self, lines: &[String]) -> Result<()> {
        let text = lines.join("\n") + "\n";
        ensure!(text.len() <= MAX_FILE, "{} is full", show(&self.path));
        Ok(read::replace(&self.path, &text)?)
    }

    /// For the system prompt: empty when there are no notes, the newest when there are too many.
    pub fn text(&self) -> Result<String> {
        let mut out = vec![];
        let mut room = MAX_TEXT;
        for note in self.list()?.into_iter().rev() {
            // A file edited by hand can hold longer ones.
            let note = read::head(&note, MAX_NOTE);
            let Some(left) = room.checked_sub(note.len() + 3) else {
                break;
            };
            room = left;
            out.push(format!("- {note}"));
        }
        if out.is_empty() {
            return Ok(String::new());
        }
        out.reverse();
        Ok(format!(
            "# Notes from earlier sessions in this project\n\n{}",
            out.join("\n")
        ))
    }
}

fn note(line: &str) -> Option<&str> {
    let text = line.strip_prefix("- ")?.trim();
    (!text.is_empty()).then_some(text)
}
