//! What the user has agreed to run outside the rules of the sandbox. Kept in the data folder, by a fingerprint of the
//! content, so that any change needs a new answer.

use crate::places::Places;
use crate::read;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// What to show the user before something runs for the first time. All text is safe to print.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Approval {
    /// "Run a hook after a tool (Edit|Write)".
    pub title: String,
    /// The exact command, with odd characters made visible.
    pub what: String,
    /// Where it is written.
    pub from: String,
    /// Files of the project that it runs or names. Their content is part of the fingerprint.
    pub files: Vec<String>,
    pub warnings: Vec<String>,
    pub fingerprint: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub yes: bool,
    pub what: String,
    pub project: PathBuf,
    /// Milliseconds since the Unix epoch.
    pub at: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct Store {
    version: u32,
    answers: BTreeMap<String, Answer>,
}

#[derive(Debug)]
pub struct Trust {
    path: PathBuf,
    project: PathBuf,
    answers: Mutex<BTreeMap<String, Answer>>,
}

impl Trust {
    /// A file that cannot be read counts as empty: everything is asked again.
    pub fn open(places: &Places) -> Trust {
        let path = places.data.join("trust.json");
        Trust {
            answers: Mutex::new(load(&path).unwrap_or_default()),
            project: places.project.clone(),
            path,
        }
    }

    /// Takes in what was answered elsewhere since, such as on the page of a plugin.
    pub fn refresh(&self) {
        if let Ok(now) = load(&self.path) {
            *self.answers.lock().unwrap_or_else(PoisonError::into_inner) = now;
        }
    }

    /// None when the user was never asked about exactly this.
    pub fn answer(&self, fingerprint: &str) -> Option<bool> {
        let answers = self.answers.lock().unwrap_or_else(PoisonError::into_inner);
        answers.get(fingerprint).map(|a| a.yes)
    }

    /// Keeps the user's answer to `approval`. Only call this after showing it.
    pub fn record(&self, approval: &Approval, yes: bool) -> Result<()> {
        let answer = Answer {
            yes,
            what: approval.what.clone(),
            project: self.project.clone(),
            at: rw_core::now_ms(),
        };
        self.change(|a| {
            a.insert(approval.fingerprint.clone(), answer);
        })
    }

    /// Ask again next time.
    pub fn forget(&self, fingerprint: &str) -> Result<()> {
        self.change(|a| {
            a.remove(fingerprint);
        })
    }

    /// Everything answered for this project, by fingerprint.
    pub fn list(&self) -> Vec<(String, Answer)> {
        let answers = self.answers.lock().unwrap_or_else(PoisonError::into_inner);
        let here = answers.iter().filter(|(_, a)| a.project == self.project);
        here.map(|(k, a)| (k.clone(), a.clone())).collect()
    }

    fn change(&self, change: impl FnOnce(&mut BTreeMap<String, Answer>)) -> Result<()> {
        let _lock = read::lock(&self.path)?;
        // Another session may have written since.
        let mut now = match load(&self.path) {
            Ok(a) => a,
            Err(e) => {
                let aside = self.path.with_extension("json.broken");
                if std::fs::rename(&self.path, &aside).is_err() {
                    bail!("cannot read {}: {e}", self.path.display());
                }
                BTreeMap::new()
            }
        };
        change(&mut now);
        let store = Store {
            version: 1,
            answers: now,
        };
        read::replace(&self.path, &serde_json::to_string_pretty(&store)?)?;
        *self.answers.lock().unwrap_or_else(PoisonError::into_inner) = store.answers;
        Ok(())
    }
}

fn load(path: &Path) -> Result<BTreeMap<String, Answer>> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(e.into()),
    };
    let store: Store = serde_json::from_str(&text)?;
    if store.version != 1 {
        bail!("it was written by another version");
    }
    Ok(store.answers)
}
