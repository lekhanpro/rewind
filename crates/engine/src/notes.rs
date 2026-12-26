//! Summaries of everything up to a step, shared by all runs that come after it and kept in a file next to the
//! session. Losing that file costs no more than writing them again.

use crate::lock;
use rw_core::{StepId, Tree};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use tokio::sync::OnceCell;

/// The steps a summary covers: after the first, which is the root unless an agent began there, up to the second.
pub type Key = (StepId, StepId);

#[derive(Default)]
pub struct Notes {
    all: Mutex<HashMap<Key, Entry>>,
    file: PathBuf,
    /// The file ends in half a line, left by a crash.
    torn: AtomicBool,
}

#[derive(Default)]
struct Entry {
    text: Arc<OnceCell<String>>,
    /// The user wants it used even while everything would fit.
    asked: bool,
}

#[derive(Serialize, Deserialize)]
struct Line {
    key: Key,
    /// When the last step was made. After a crash another step may have its number.
    at: u64,
    asked: bool,
    text: String,
}

impl Notes {
    pub fn open(session: &Path, tree: &Tree) -> Self {
        let mut file = session.as_os_str().to_owned();
        file.push(".notes");
        let file = PathBuf::from(file);
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let mut all: HashMap<Key, Entry> = HashMap::new();
        for line in text
            .lines()
            .filter_map(|l| serde_json::from_str::<Line>(l).ok())
        {
            if tree.get(line.key.1).is_some_and(|s| s.at == line.at) {
                let entry = Entry {
                    text: Arc::new(OnceCell::new_with(Some(line.text))),
                    asked: line.asked,
                };
                all.insert(line.key, entry);
            }
        }
        Self {
            all: Mutex::new(all),
            torn: AtomicBool::new(!text.is_empty() && !text.ends_with('\n')),
            file,
        }
    }

    /// Where the summary is, or will be.
    pub fn cell(&self, key: Key) -> Arc<OnceCell<String>> {
        lock(&self.all).entry(key).or_default().text.clone()
    }

    /// The next one to ask for this summary writes it again.
    pub fn forget(&self, key: Key) {
        lock(&self.all).remove(&key);
    }

    /// The summary, if there is one. With `asked`, only if the user asked for it.
    pub fn get(&self, key: Key, asked: bool) -> Option<String> {
        let all = lock(&self.all);
        let entry = all.get(&key).filter(|e| e.asked || !asked)?;
        entry.text.get().cloned()
    }

    pub fn save(&self, key: Key, at: u64, asked: bool) {
        let mut all = lock(&self.all);
        let Some(entry) = all.get_mut(&key) else {
            return;
        };
        entry.asked |= asked;
        let Some(text) = entry.text.get().cloned() else {
            return;
        };
        let line = Line {
            key,
            at,
            asked: entry.asked,
            text,
        };
        let append = || -> std::io::Result<()> {
            let mut line = serde_json::to_vec(&line)?;
            line.push(b'\n');
            let mut options = std::fs::File::options();
            let mut file = options.create(true).append(true).open(&self.file)?;
            if self.torn.swap(false, Relaxed) {
                file.write_all(b"\n")?;
            }
            file.write_all(&line)
        };
        let _ = append();
    }
}
