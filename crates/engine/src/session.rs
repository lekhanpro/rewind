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
    pub typed: Option<String>,
}

/// A program that is being started has copies of all open files for some milliseconds, and with them the lock of a session that was
/// just closed. That is not another Rewind, so it gets a moment.
fn lock_soon(file: &File) -> Result<(), TryLockError> {
    let start = std::time::Instant::now();
    loop {
        match file.try_lock() {
            Err(TryLockError::WouldBlock) if start.elapsed().as_millis() < 500 => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            other => return other,
        }
    }
}

impl Session {
    /// With what to tell the user when a part of the file could not be read.
    pub fn open(path: &Path) -> anyhow::Result<(Self, Option<String>)> {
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
        match lock_soon(&file) {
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
        let read = parse(&bytes).with_context(|| format!("session {shown} is damaged"))?;
        let (tree, good) = (read.tree, read.good);
        let damage = match read.lost {
            0 => None,
            lost => Some(set_aside(path, &bytes, &tree, lost)?),
        };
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
                typed: None,
            })?;
        }
        Ok((session, damage))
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
            typed: new.typed,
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

/// Something that was said in a conversation elsewhere.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Said {
    pub by_user: bool,
    pub text: String,
    /// Milliseconds since the epoch, or 0 when nobody knows.
    pub at: u64,
}

/// Makes a new session that goes on from a conversation held elsewhere, which has to begin with the user. `note` is for the
/// model alone and says where that was.
pub fn begin_with(session_file: &Path, talk: &[Said], note: &str) -> anyhow::Result<()> {
    ensure!(
        talk.first().is_some_and(|s| s.by_user),
        "a conversation begins with the user"
    );
    let (mut session, _) = Session::open(session_file)?;
    ensure!(session.tree.steps.len() == 1, "the session is not new");
    let mut run = 0;
    for said in talk {
        let id = session.tree.steps.len() as StepId;
        let text = said.text.clone();
        let (kind, title, mut messages) = if said.by_user {
            run += 1;
            let title = crate::title::of_prompt(&text);
            (StepKind::User, title, vec![Message::User { text }])
        } else {
            let title = crate::title::of_reply(&text, &[]);
            let said = Message::Assistant {
                text,
                calls: vec![],
                opaque: None,
            };
            (StepKind::Model, title, vec![said])
        };
        if id == 1 && !note.is_empty() {
            messages.push(Message::User { text: note.into() });
        }
        session.push(Step {
            id,
            parent: Some(id - 1),
            run,
            kind,
            title,
            messages,
            layer: None,
            changes: vec![],
            usage: Usage::default(),
            at: said.at,
            took_ms: 0,
            typed: None,
        })?;
    }
    session.close();
    Ok(())
}

/// Whether the step leaves nothing for the model to do.
pub fn answered(step: &Step) -> bool {
    matches!(
        step.messages.last(),
        Some(Message::Assistant { calls, opaque, .. })
            if calls.is_empty() && opaque.as_ref() != Some(&crate::context::cut_off())
    )
}

/// What a list of sessions shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    /// From the first thing the user asked for. None when nothing was asked yet.
    pub name: Option<String>,
    /// Without the root.
    pub steps: usize,
}

/// Reads only as much of a session as its name needs, so that a long list of long sessions is quick. Nothing is
/// changed on disk.
pub fn summary(session_file: &Path) -> anyhow::Result<Summary> {
    let bytes = std::fs::read(session_file)?;
    let mut head = Tree::default();
    let mut name = None;
    let mut lines = 0;
    for line in bytes
        .split_inclusive(|b| *b == b'\n')
        .filter(|l| l.ends_with(b"\n"))
    {
        lines += 1;
        if name.is_some() || lines > 200 {
            continue;
        }
        let step: Step = match serde_json::from_slice(line) {
            Ok(step) => step,
            // The rest is lost, and the session opens without it.
            Err(e) if is_rot(&e) && !head.steps.is_empty() => {
                lines -= 1;
                break;
            }
            Err(e) => return Err(e).with_context(|| format!("line {lines}")),
        };
        let user = step.kind == StepKind::User;
        head.steps.push(step);
        if user {
            name = crate::title::named(&head, true);
        }
    }
    Ok(Summary {
        name: name.or_else(|| crate::title::of_session(&head)),
        steps: lines.max(1) - 1,
    })
}

/// A name that is not UTF-8 cannot be written as JSON.
fn printable(mut change: Change) -> Change {
    if change.path.to_str().is_none() {
        change.path = change.path.to_string_lossy().into_owned().into();
    }
    change
}

/// What could be read of a session.
pub struct Parsed {
    pub tree: Tree,
    /// How many bytes of the file that is.
    pub good: usize,
    /// Lines after that, which stand on one that is damaged.
    pub lost: usize,
}

/// Bytes that are no JSON at all, as a disk leaves them. A line that says something else than we expect is no such
/// damage: another version may have written it.
fn is_rot(e: &serde_json::Error) -> bool {
    e.is_syntax() || e.is_eof()
}

/// Keeps a copy of the whole file before the damaged part is cut off, and says what is lost.
fn set_aside(path: &Path, bytes: &[u8], tree: &Tree, lost: usize) -> anyhow::Result<String> {
    let mut copy = path.as_os_str().to_owned();
    copy.push(format!(".damaged-{}", now_ms() / 1000));
    let copy = PathBuf::from(copy);
    std::fs::write(&copy, bytes).with_context(|| {
        format!(
            "cannot keep a copy of the damaged file as {}",
            copy.display()
        )
    })?;
    let s = if lost == 1 { "" } else { "s" };
    let last = tree.steps.len().saturating_sub(1);
    Ok(format!(
        "The file of this session is damaged in line {}. Everything up to step {last} is here. {lost} step{s} after it cannot \
         be read. The damaged file is kept as {}.",
        tree.steps.len() + 1,
        copy.display()
    ))
}

/// A last line without its newline was cut off by a crash and is dropped. After a line that is damaged nothing counts,
/// because later steps depend on it.
pub fn parse(bytes: &[u8]) -> anyhow::Result<Parsed> {
    let good = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let mut tree = Tree::default();
    let mut read = 0;
    for (i, line) in bytes[..good].split_inclusive(|b| *b == b'\n').enumerate() {
        let step: Step = match serde_json::from_slice(line) {
            Ok(step) => step,
            Err(e) if is_rot(&e) && i > 0 => {
                let rest = &bytes[read..good];
                let lost = rest.iter().filter(|b| **b == b'\n').count();
                return Ok(Parsed {
                    tree,
                    good: read,
                    lost,
                });
            }
            Err(e) => return Err(e).with_context(|| format!("line {}", i + 1)),
        };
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
        read += line.len();
    }
    Ok(Parsed {
        tree,
        good,
        lost: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lock_that_is_about_to_go_is_waited_for_and_one_that_stays_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let first = Session::open(&path).unwrap();
        assert!(Session::open(&path).is_err(), "it is open");
        let gone = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            drop(first);
        });
        Session::open(&path).unwrap();
        gone.join().unwrap();
    }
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
            typed: None,
        }
    }

    #[test]
    fn only_lines_that_can_be_read_back_are_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let mut s = Session::open(&path).unwrap().0;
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
        assert_eq!(Session::open(&path).unwrap().0.tree.steps.len(), 2);
    }

    #[test]
    fn the_typed_line_is_kept_and_older_files_have_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let mut s = Session::open(&path).unwrap().0;
        s.append(step(json!({}))).unwrap();
        let typed = Some("/prices eggs".to_string());
        s.append(NewStep {
            typed: typed.clone(),
            ..step(json!({}))
        })
        .unwrap();
        s.close();
        // As before for everything else, so a file goes both ways between versions.
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.matches("typed").count(), 1);
        let steps = Session::open(&path).unwrap().0.tree.steps;
        assert_eq!((&steps[1].typed, &steps[2].typed), (&None, &typed));
    }

    #[test]
    fn a_damaged_line_costs_only_what_comes_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let mut s = Session::open(&path).unwrap().0;
        for _ in 0..4 {
            s.append(step(json!({}))).unwrap();
        }
        s.close();
        let good = std::fs::read(&path).unwrap();
        let line = |n: usize| {
            let ends = good.iter().enumerate().filter(|b| *b.1 == b'\n');
            ends.map(|b| b.0 + 1).nth(n).unwrap()
        };
        let mut zeros = good.clone();
        zeros[line(2) + 20..line(2) + 24].fill(0);
        let half = [&good[..], b"{\"id\":5,\"par\n"].concat();
        for (bytes, left, lost) in [(zeros, 3, "2 steps"), (half, 5, "1 step ")] {
            std::fs::write(&path, &bytes).unwrap();
            assert_eq!(crate::load_tree(&path).unwrap().steps.len(), left);
            assert_eq!(summary(&path).unwrap().steps, left - 1);
            assert_eq!(
                std::fs::read(&path).unwrap(),
                bytes,
                "looking changes nothing"
            );
            let (mut s, damage) = Session::open(&path).unwrap();
            let damage = damage.unwrap();
            assert!(damage.contains(lost), "{damage}");
            assert_eq!(s.tree.steps.len(), left);
            let copy = damage.rsplit(' ').next().unwrap().trim_end_matches('.');
            assert_eq!(std::fs::read(copy).unwrap(), bytes);
            std::fs::remove_file(copy).unwrap();
            s.append(step(json!({}))).unwrap();
            s.close();
            let (s, damage) = Session::open(&path).unwrap();
            assert_eq!((s.tree.steps.len(), damage), (left + 1, None));
        }
    }
}
