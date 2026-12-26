//! What a workflow has done so far, one line of JSON after the other, so that going on does not pay for anything twice.
//!
//! A script does the same again as long as it gets the same answers in the same order. So a later round gets the answers
//! of the earlier one first, in their old order. Its calls are looked up by what they ask and by the files they start
//! with. The first call that the journal does not know is where the script or its input was changed, and from there on
//! everything is asked anew.

use crate::join::{Touched, Work};
use crate::run::Left;
use anyhow::{Context, Result, bail};
use rw_core::Usage;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::File;
use std::io::Write;
use std::path::Path;

const VERSION: u32 = 1;

/// How the call of an agent went.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "how", rename_all = "snake_case")]
pub enum Ended {
    Done {
        value: Value,
        work: Work,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        touched: Vec<Touched>,
        /// Files it changed that could not be taken over.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        left: Vec<Left>,
        #[serde(default)]
        usage: Usage,
    },
    Failed {
        why: String,
        /// The script gets an error instead of null.
        #[serde(default)]
        throws: bool,
        #[serde(default)]
        usage: Usage,
    },
    /// The user stopped this one.
    Stopped {
        #[serde(default)]
        usage: Usage,
    },
}

impl Ended {
    pub fn usage(&self) -> Usage {
        match self {
            Ended::Done { usage, .. } | Ended::Failed { usage, .. } | Ended::Stopped { usage } => {
                *usage
            }
        }
    }
}

/// How a run was started.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Head {
    pub version: u32,
    pub name: String,
    /// The step the agents start from.
    pub base: Work,
    #[serde(
        default,
        deserialize_with = "given",
        skip_serializing_if = "Option::is_none"
    )]
    pub args: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<u64>,
    /// Milliseconds since the Unix epoch.
    pub at: u64,
}

/// Null is an input too, and not the same as none.
fn given<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "line", rename_all = "snake_case")]
enum Line {
    Head(Head),
    /// From an earlier round.
    Old {
        key: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        who: Vec<String>,
        done: Option<Ended>,
    },
    Start {
        n: u32,
        key: String,
        label: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        who: Vec<String>,
    },
    End {
        n: u32,
        ended: Ended,
    },
    /// The script got the answer.
    Given {
        n: u32,
    },
    /// What is left of the earlier round no longer fits.
    Changed,
    Over {
        how: String,
    },
}

/// A call of an earlier round.
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub key: String,
    /// The kind and the model that the script named for it.
    pub who: Vec<String>,
    /// The answer, which can be used again. None when the agent failed, was stopped or never got done.
    pub done: Option<Ended>,
}

#[derive(Debug, Default)]
pub struct Past {
    pub head: Head,
    /// Answers in the order in which the script got them, then the calls without one.
    pub records: Vec<Record>,
    /// How it ended. None when it was cut off.
    pub over: Option<String>,
}

impl Past {
    pub fn read(path: &Path) -> Result<Past> {
        let text = std::fs::read(path)
            .with_context(|| format!("There is nothing to go on with in {}", path.display()))?;
        let text = String::from_utf8_lossy(&text);
        let mut lines = text.split_inclusive('\n');
        let Some(Ok(Line::Head(head))) = lines.next().map(serde_json::from_str) else {
            bail!("{} is not the journal of a workflow", path.display());
        };
        if head.version != VERSION {
            bail!("{} is from another version of Rewind", path.display());
        }
        let mut past = Past {
            head,
            ..Default::default()
        };
        let mut old: Vec<Record> = vec![];
        // The call, its answer, and when the script got it.
        let mut calls: Vec<(u32, Record, usize)> = vec![];
        for (at, line) in lines.enumerate() {
            // A crash can cut off a line. What it said has to be done again, and later lines still count.
            let Ok(line) = serde_json::from_str(line) else {
                continue;
            };
            match line {
                Line::Head(_) => {}
                Line::Old { key, who, done } => old.push(Record { key, who, done }),
                Line::Start { n, key, who, .. } => {
                    let done = None;
                    calls.push((n, Record { key, who, done }, usize::MAX));
                }
                Line::End { n, ended } => {
                    if let Some(call) = calls.iter_mut().rfind(|c| c.0 == n) {
                        // Behind those the script got, in the order they ended.
                        (call.1.done, call.2) = (Some(ended), usize::MAX / 2 + at);
                    }
                }
                Line::Given { n } => {
                    if let Some(call) = calls.iter_mut().rfind(|c| c.0 == n) {
                        call.2 = at;
                    }
                }
                // Those already asked for again had not been handed over.
                Line::Changed => old.retain(|o| calls.iter().any(|c| c.1.key == o.key)),
                Line::Over { how } => past.over = Some(how),
            }
        }
        calls.sort_by_key(|c| c.2);
        for (_, call, _) in calls {
            let same = old.iter().position(|o| o.key == call.key);
            let before = same.and_then(|at| old.remove(at).done);
            // Cut off between asking and answering, the old answer still counts.
            let done = call.done.filter(|e| matches!(e, Ended::Done { .. }));
            let done = done.or(before);
            past.records.push(Record { done, ..call });
        }
        past.records.extend(old);
        past.records.sort_by_key(|r| r.done.is_none());
        Ok(past)
    }
}

/// Leaves only what these agents of the last round did, as if it had been cut off then. Nobody may write to it meanwhile.
pub fn keep_only(path: &Path, keep: &[u32]) -> Result<()> {
    let text = std::fs::read(path).with_context(|| format!("Cannot read {}", path.display()))?;
    let text = String::from_utf8_lossy(&text);
    let stays = |l: &&str| match serde_json::from_str(l) {
        Ok(Line::End { n, .. } | Line::Given { n }) => keep.contains(&n),
        Ok(Line::Over { .. }) | Err(_) => false,
        Ok(_) => true,
    };
    let text: String = text.split_inclusive('\n').filter(stays).collect();
    let new = path.with_extension("new");
    std::fs::write(&new, text)
        .and_then(|()| std::fs::rename(&new, path))
        .with_context(|| format!("Cannot write {}", path.display()))
}

pub struct Journal {
    file: File,
}

impl Journal {
    /// Starts a new round. What the earlier one had is kept until it is used or found to no longer fit.
    pub fn create(path: &Path, head: Head, old: &[Record]) -> Result<Journal> {
        let head = Head {
            version: VERSION,
            ..head
        };
        let mut text = line(&Line::Head(head))?;
        for r in old {
            text += &line(&Line::Old {
                key: r.key.clone(),
                who: r.who.clone(),
                done: r.done.clone(),
            })?;
        }
        let new = path.with_extension("new");
        let mut file =
            File::create(&new).with_context(|| format!("Cannot write {}", new.display()))?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&new, path)?;
        Ok(Journal { file })
    }

    pub fn start(&mut self, n: u32, key: &str, label: &str, who: Vec<String>) -> Result<()> {
        let (key, label) = (key.into(), label.into());
        self.add(&Line::Start { n, key, label, who })
    }

    pub fn end(&mut self, n: u32, ended: &Ended) -> Result<()> {
        let ended = ended.clone();
        self.add(&Line::End { n, ended })
    }

    pub fn given(&mut self, n: u32) -> Result<()> {
        self.add(&Line::Given { n })
    }

    pub fn changed(&mut self) -> Result<()> {
        self.add(&Line::Changed)
    }

    pub fn over(&mut self, how: &str) -> Result<()> {
        self.add(&Line::Over { how: how.into() })
    }

    fn add(&mut self, l: &Line) -> Result<()> {
        // In one go, so that a crash leaves whole lines.
        let written = self.file.write_all(line(l)?.as_bytes());
        written.context("The journal of the workflow could not be written")
    }
}

fn line(l: &Line) -> Result<String> {
    Ok(serde_json::to_string(l)? + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_can_be_put_back_to_what_some_agents_did() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.jsonl");
        let mut j = Journal::create(&path, Head::default(), &[]).unwrap();
        for (n, key) in ["a", "b", "c"].iter().enumerate() {
            j.start(n as u32, key, "", vec![]).unwrap();
            j.end(n as u32, &done(key)).unwrap();
            j.given(n as u32).unwrap();
        }
        j.over("stopped").unwrap();
        keep_only(&path, &[1]).unwrap();
        let past = Past::read(&path).unwrap();
        assert_eq!((keys(&past), past.over), ("b a? c?".into(), None));
        // Also with what a later round took over from an earlier one.
        let mut j = Journal::create(&path, past.head, &past.records).unwrap();
        j.start(7, "b", "", vec![]).unwrap();
        j.end(7, &done("b")).unwrap();
        j.start(8, "a", "", vec![]).unwrap();
        j.end(8, &done("a")).unwrap();
        keep_only(&path, &[7]).unwrap();
        assert_eq!(keys(&Past::read(&path).unwrap()), "b a? c?");
    }

    fn done(value: &str) -> Ended {
        Ended::Done {
            value: value.into(),
            work: value.into(),
            touched: vec![],
            left: vec![],
            usage: Usage::default(),
        }
    }

    fn keys(past: &Past) -> String {
        let mark = |r: &Record| format!("{}{}", r.key, if r.done.is_some() { "" } else { "?" });
        past.records.iter().map(mark).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn keeps_answers_in_the_order_the_script_got_them() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.jsonl");
        assert!(
            Past::read(&path)
                .unwrap_err()
                .to_string()
                .starts_with("There is nothing")
        );
        let mut j = Journal::create(&path, Head::default(), &[]).unwrap();
        for (n, key) in ["a", "b", "c", "d", "e"].iter().enumerate() {
            j.start(n as u32, key, "", vec!["k".into()]).unwrap();
        }
        j.end(3, &done("d")).unwrap();
        j.end(1, &done("b")).unwrap();
        j.given(1).unwrap();
        j.end(0, &done("a")).unwrap();
        j.given(0).unwrap();
        let failed = Ended::Failed {
            why: "x".into(),
            throws: false,
            usage: Usage::default(),
        };
        j.end(2, &failed).unwrap();
        j.given(2).unwrap();
        // `d` came first but was never given, `c` failed and `e` never ended.
        let past = Past::read(&path).unwrap();
        assert_eq!((keys(&past), &past.over), ("b a d c? e?".into(), &None));

        // The next round uses `a` again and is stopped.
        let mut j = Journal::create(&path, past.head, &past.records).unwrap();
        j.start(0, "a", "", vec!["k".into()]).unwrap();
        j.end(0, &done("a")).unwrap();
        j.given(0).unwrap();
        j.over("stopped").unwrap();
        let past = Past::read(&path).unwrap();
        assert!(past.records.iter().all(|r| r.who == ["k"]));
        assert_eq!(
            (keys(&past), past.over.as_deref()),
            ("a b d c? e?".into(), Some("stopped"))
        );

        let mut j = Journal::create(&path, past.head, &past.records).unwrap();
        j.start(1, "b", "", vec![]).unwrap();
        j.changed().unwrap();
        j.start(0, "x", "", vec![]).unwrap();
        j.end(0, &done("x")).unwrap();
        drop(j);
        // Cut off in the middle of a line.
        let mut text = std::fs::read(&path).unwrap();
        text.extend(b"{\"line\":\"given\",\"n\xff");
        std::fs::write(&path, text).unwrap();
        assert_eq!(keys(&Past::read(&path).unwrap()), "x b");
    }
}
