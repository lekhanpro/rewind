//! The tree and its file: append only, one step per line.

use anyhow::{Context, bail, ensure};
use rw_core::*;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Layer ids are reserved on disk in blocks, so most layers cost no write.
const LAYER_BLOCK: LayerId = 64;

pub struct Session {
    pub tree: Tree,
    file: Option<File>,
    /// Length of the good part of the file.
    len: u64,
    next_layer: LayerId,
    reserved: LayerId,
    layers_file: PathBuf,
}

/// A step before the tree has given it a number.
pub struct NewStep {
    pub parent: StepId,
    pub run: RunId,
    pub kind: StepKind,
    pub title: String,
    pub messages: Vec<Message>,
    pub layer: Option<LayerId>,
    pub changes: Vec<Change>,
    pub usage: Usage,
    pub took_ms: u64,
}

impl Session {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let shown = path.display();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("cannot create {}", dir.display()))?;
        }
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .with_context(|| format!("cannot open session {shown}"))?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                bail!("session {shown} is already open in another Rewind")
            }
            Err(TryLockError::Error(e)) => {
                return Err(e).with_context(|| format!("cannot lock session {shown}"));
            }
        }
        let mut bytes = vec![];
        file.read_to_end(&mut bytes)
            .with_context(|| format!("cannot read session {shown}"))?;
        let (tree, good) = parse(&bytes).with_context(|| format!("session {shown} is damaged"))?;
        file.set_len(good as u64)?;
        file.seek(SeekFrom::End(0))?;

        let mut layers_file = path.as_os_str().to_owned();
        layers_file.push(".layers");
        let layers_file = PathBuf::from(layers_file);
        let after_steps = tree
            .steps
            .iter()
            .filter_map(|s| s.layer)
            .max()
            .map_or(1, |l| l + 1);
        let saved = std::fs::read_to_string(&layers_file)
            .ok()
            .and_then(|s| s.trim().parse::<LayerId>().ok());
        let next_layer = match saved {
            Some(n) => n.max(after_steps),
            None if tree.steps.is_empty() => after_steps,
            // Lost count: jump well past any layer that was opened but never became a step.
            None => after_steps + 100_000,
        };
        let mut session = Self {
            tree,
            file: Some(file),
            len: good as u64,
            next_layer,
            reserved: next_layer,
            layers_file,
        };
        if session.tree.steps.is_empty() {
            session.push(Step {
                id: ROOT,
                parent: None,
                run: 0,
                kind: StepKind::Root,
                title: "Start".into(),
                messages: vec![],
                layer: None,
                changes: vec![],
                usage: Usage::default(),
                at: now_ms(),
                took_ms: 0,
            })?;
        }
        Ok(session)
    }

    pub fn append(&mut self, new: NewStep) -> anyhow::Result<Step> {
        self.push(Step {
            id: self.tree.steps.len() as StepId,
            parent: Some(new.parent),
            run: new.run,
            kind: new.kind,
            title: new.title,
            messages: new.messages,
            layer: new.layer,
            changes: new.changes.into_iter().map(printable).collect(),
            usage: new.usage,
            at: now_ms(),
            took_ms: new.took_ms,
        })
    }

    fn push(&mut self, step: Step) -> anyhow::Result<Step> {
        let mut line = serde_json::to_vec(&step)?;
        // One bad line would make the whole session unreadable, for example a call nested deeper than the reader goes.
        serde_json::from_slice::<Step>(&line).context("the step cannot be saved")?;
        line.push(b'\n');
        let file = self.file.as_mut().context("the session is closed")?;
        if let Err(e) = file.write_all(&line) {
            // Half a line in the middle would make the file unreadable later.
            let _ = file.set_len(self.len);
            let _ = file.seek(SeekFrom::Start(self.len));
            return Err(e).context("cannot save the step to the session file");
        }
        self.len += line.len() as u64;
        self.tree.steps.push(step.clone());
        Ok(step)
    }

    /// A layer id that was never used before, not even by a run that crashed.
    pub fn take_layer(&mut self) -> anyhow::Result<LayerId> {
        if self.next_layer >= self.reserved {
            let reserved = self.next_layer + LAYER_BLOCK;
            let mut tmp = self.layers_file.as_os_str().to_owned();
            tmp.push(".tmp");
            let save = || -> std::io::Result<()> {
                let mut f = File::create(&tmp)?;
                write!(f, "{reserved}")?;
                f.sync_data()?;
                std::fs::rename(&tmp, &self.layers_file)
            };
            save().context("cannot save the layer counter")?;
            self.reserved = reserved;
        }
        self.next_layer += 1;
        Ok(self.next_layer - 1)
    }

    /// A second handle, so syncing to disk can happen off the lock.
    pub fn handle(&self) -> Option<File> {
        self.file.as_ref().and_then(|f| f.try_clone().ok())
    }

    pub fn close(&mut self) {
        if let Some(file) = self.file.take() {
            let _ = file.sync_data();
            // Explicit, because a clone from `handle` may still be syncing and would keep the lock.
            let _ = file.unlock();
        }
    }
}

/// A name that is not UTF-8 cannot be written as JSON.
fn printable(mut change: Change) -> Change {
    if change.path.to_str().is_none() {
        change.path = change.path.to_string_lossy().into_owned().into();
    }
    change
}

/// Returns the tree and how many bytes of it are good. A last line without its newline was cut off by a crash and
/// is dropped; damage anywhere else is an error, because later steps depend on it.
pub fn parse(bytes: &[u8]) -> anyhow::Result<(Tree, usize)> {
    let good = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let mut tree = Tree::default();
    for (i, line) in bytes[..good].split_inclusive(|b| *b == b'\n').enumerate() {
        let step: Step = serde_json::from_slice(line).with_context(|| format!("line {}", i + 1))?;
        let ordered = match step.parent {
            None => i == 0,
            Some(p) => (p as usize) < i,
        };
        ensure!(
            step.id as usize == i && ordered,
            "line {}: step out of order",
            i + 1
        );
        tree.steps.push(step);
    }
    Ok((tree, good))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::os::unix::ffi::OsStringExt;

    fn step(args: Value) -> NewStep {
        NewStep {
            parent: ROOT,
            run: 1,
            kind: StepKind::Model,
            title: "t".into(),
            messages: vec![Message::Assistant {
                text: String::new(),
                calls: vec![ToolCall {
                    id: "a".into(),
                    name: "x".into(),
                    args,
                }],
                opaque: None,
            }],
            layer: None,
            changes: vec![],
            usage: Usage::default(),
            took_ms: 0,
        }
    }

    #[test]
    fn only_lines_that_can_be_read_back_are_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let mut s = Session::open(&path).unwrap();
        let deep = (0..125).fold(json!(1), |v, _| json!([v]));
        assert!(s.append(step(deep)).is_err());
        let mut odd = step(json!({}));
        odd.changes.push(Change {
            path: std::ffi::OsString::from_vec(b"a\xff".to_vec()).into(),
            kind: ChangeKind::Added,
            added: 1,
            removed: 0,
            by_shell: true,
        });
        let kept = s.append(odd).unwrap();
        assert_eq!(
            (kept.id, kept.changes[0].path.to_str()),
            (1, Some("a\u{fffd}"))
        );
        s.close();
        assert_eq!(Session::open(&path).unwrap().tree.steps.len(), 2);
    }
}
