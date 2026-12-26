//! Sits between the engine and the layers. What the user has typed but not saved is read from the editor, and what
//! the tools write is noted, so that it can be shown as a diff.

use crate::rpc::{Peer, lock};
use crate::text::inside;
use async_trait::async_trait;
use rw_core::*;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::mpsc;

/// Larger files are neither asked for nor shown as diffs.
pub const MAX_TEXT: usize = 1 << 20;
/// How many edits are kept until their tool call ends.
const EDITS: usize = 32;
const PATIENCE: Duration = Duration::from_secs(5);

/// The link between the files of a session and the editor. See [`crate::Ask`].
#[derive(Clone)]
pub struct Editor(Arc<Inner>);

struct Inner {
    project: PathBuf,
    peer: Peer,
    /// The client offers these.
    reads: bool,
    writes: bool,
    session: OnceLock<String>,
    files: OnceLock<Arc<dyn Files>>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// The unsaved text of files as the agent has read it.
    seen: BTreeMap<PathBuf, String>,
    /// Those the user has not been told about.
    news: BTreeSet<PathBuf>,
    edits: VecDeque<Edit>,
    /// The editor did not answer in time, so it is not asked again.
    silent: bool,
}

/// One file written by a tool.
#[derive(Clone, Debug, PartialEq)]
pub struct Edit {
    pub path: PathBuf,
    /// None when it did not exist.
    pub old: Option<String>,
    pub new: String,
}

impl fmt::Debug for Editor {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Editor")
            .field("project", &self.0.project)
            .finish_non_exhaustive()
    }
}

impl Editor {
    pub(crate) fn new(peer: Peer, project: PathBuf, reads: bool, writes: bool) -> Self {
        Self(Arc::new(Inner {
            project,
            peer,
            reads,
            writes,
            session: OnceLock::new(),
            files: OnceLock::new(),
            state: Mutex::default(),
        }))
    }

    /// The files to give to the engine.
    pub fn over(&self, files: Arc<dyn Files>) -> Arc<dyn Files> {
        let _ = self.0.files.set(files.clone());
        Arc::new(Over {
            files,
            editor: self.clone(),
        })
    }

    /// The client is only asked about a session it knows.
    pub(crate) fn begin(&self, session: &str) {
        let _ = self.0.session.set(session.into());
    }

    /// The layers without anything in between.
    pub(crate) fn files(&self) -> Option<&Arc<dyn Files>> {
        self.0.files.get()
    }

    /// Files whose unsaved text the agent has read since the last call.
    pub(crate) fn news(&self) -> BTreeSet<PathBuf> {
        std::mem::take(&mut lock(&self.0.state).news)
    }

    /// The newest write to `path` that fits.
    pub(crate) fn edit(&self, path: &Path, fits: impl Fn(&Edit) -> bool) -> Option<Edit> {
        let edits = &mut lock(&self.0.state).edits;
        let i = edits.iter().rposition(|e| e.path == path && fits(e))?;
        edits.remove(i)
    }

    /// Whether the user has typed something into the file that is neither saved nor known to the agent.
    pub(crate) async fn unseen(&self, path: &Path) -> bool {
        let Some(disk) = self.on_disk(path).await else {
            return false;
        };
        match self.unsaved(path, &disk).await {
            Some(text) => lock(&self.0.state).seen.get(path) != Some(&text),
            None => false,
        }
    }

    /// After an apply: files whose unsaved text the agent had taken into account get their new text in the editor,
    /// too. Otherwise the old text would still be there, waiting to be saved over the new one. Returns those where this
    /// was not possible.
    pub(crate) async fn refresh(&self, before: &BTreeMap<PathBuf, String>) -> Vec<PathBuf> {
        let mut stale = vec![];
        for path in before.keys() {
            lock(&self.0.state).seen.remove(path);
            let Some(new) = self.on_disk(path).await else {
                continue;
            };
            let params = json!({
                "sessionId": self.0.session.get(),
                "path": self.0.project.join(path),
                "content": new,
            });
            let write = self.0.peer.ask("fs/write_text_file", params);
            if !self.0.writes || !matches!(tokio::time::timeout(PATIENCE, write).await, Ok(Ok(_))) {
                stale.push(path.clone());
            }
        }
        stale
    }

    /// Those of `paths` that have unsaved text in the editor which the agent knows.
    pub(crate) async fn known_unsaved<'a>(
        &self,
        paths: impl Iterator<Item = &'a PathBuf>,
    ) -> BTreeMap<PathBuf, String> {
        let mut out = BTreeMap::new();
        for path in paths {
            let Some(seen) = lock(&self.0.state).seen.get(path).cloned() else {
                continue;
            };
            let Some(disk) = self.on_disk(path).await else {
                continue;
            };
            if self.unsaved(path, &disk).await.as_ref() == Some(&seen) {
                out.insert(path.clone(), seen);
            }
        }
        out
    }

    /// The agent goes on from another step, where it may not have read what it has read here.
    pub(crate) fn forget(&self) {
        let mut state = lock(&self.0.state);
        state.seen.clear();
        state.edits.clear();
    }

    /// The unsaved text that a tool got for a file of which the layer holds `own`.
    async fn read_before(&self, path: &Path, own: &[u8]) -> Option<String> {
        let seen = lock(&self.0.state).seen.get(path).cloned()?;
        let disk = self.on_disk(path).await?;
        (disk.as_bytes() == own).then_some(seen)
    }

    async fn on_disk(&self, path: &Path) -> Option<String> {
        let bytes = tokio::fs::read(self.0.project.join(path)).await.ok()?;
        String::from_utf8(bytes)
            .ok()
            .filter(|t| t.len() <= MAX_TEXT)
    }

    /// The text in the editor, if it is another one than on disk.
    async fn unsaved(&self, path: &Path, disk: &str) -> Option<String> {
        let session = self.0.session.get()?;
        if !self.0.reads || lock(&self.0.state).silent {
            return None;
        }
        let params = json!({"sessionId": session, "path": self.0.project.join(path)});
        let ask = self.0.peer.ask("fs/read_text_file", params);
        let Ok(answer) = tokio::time::timeout(PATIENCE, ask).await else {
            lock(&self.0.state).silent = true;
            return None;
        };
        let answer = answer.ok()?;
        fit(answer.get("content")?.as_str()?, disk)
    }
}

/// The text of the editor as it would be saved. None when that is what is on disk already: many editors hand out
/// their text with plain line ends, without a byte order mark, or without the last line end.
fn fit(text: &str, disk: &str) -> Option<String> {
    let mark = if disk.starts_with('\u{feff}') {
        "\u{feff}"
    } else {
        ""
    };
    let plain = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let old = disk.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    if plain.trim_end_matches('\n') == old.trim_end_matches('\n') {
        return None;
    }
    let mut out = plain;
    if old.ends_with('\n') && !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    if disk.contains("\r\n") {
        out = out.replace('\n', "\r\n");
    }
    Some(format!("{mark}{out}"))
}

struct Over {
    files: Arc<dyn Files>,
    editor: Editor,
}

impl Over {
    /// What the agent is to see instead of `own`, which the layer holds.
    async fn newer(&self, path: &Path, own: &[u8]) -> Option<String> {
        if own.len() > MAX_TEXT || !self.editor.0.reads {
            return None;
        }
        let disk = self.editor.on_disk(path).await?;
        // The agent has changed the file, and goes on with its own version.
        if disk.as_bytes() != own {
            return None;
        }
        let text = self.editor.unsaved(path, &disk).await;
        let mut state = lock(&self.editor.0.state);
        match &text {
            Some(text) => {
                if state.seen.insert(path.into(), text.clone()).is_none() {
                    state.news.insert(path.into());
                }
            }
            None => drop(state.seen.remove(path)),
        }
        text
    }
}

#[async_trait]
impl Files for Over {
    async fn begin(&self, layer: LayerId, parents: &[LayerId]) -> anyhow::Result<()> {
        self.files.begin(layer, parents).await
    }

    async fn exec(
        &self,
        layer: LayerId,
        cmd: Exec,
        out: mpsc::Sender<(Stream, String)>,
        cancel: CancellationToken,
    ) -> anyhow::Result<ExecResult> {
        self.files.exec(layer, cmd, out, cancel).await
    }

    async fn exec_reaching(
        &self,
        layer: LayerId,
        cmd: Exec,
        hosts: &[Site],
        out: mpsc::Sender<(Stream, String)>,
        cancel: CancellationToken,
    ) -> anyhow::Result<ExecResult> {
        let run = self.files.exec_reaching(layer, cmd, hosts, out, cancel);
        run.await
    }

    async fn read(&self, layer: LayerId, path: &str) -> anyhow::Result<Option<Vec<u8>>> {
        let Some(own) = self.files.read(layer, path).await? else {
            return Ok(None);
        };
        let newer = match inside(path, &self.editor.0.project) {
            Some(path) => self.newer(&path, &own).await,
            None => None,
        };
        Ok(Some(newer.map_or(own, String::into_bytes)))
    }

    async fn write(&self, layer: LayerId, path: &str, data: &[u8]) -> anyhow::Result<()> {
        let new = std::str::from_utf8(data)
            .ok()
            .filter(|t| t.len() <= MAX_TEXT);
        let edit = match (inside(path, &self.editor.0.project), new) {
            (Some(path), Some(new)) => {
                let name = path.to_string_lossy();
                let old = self.files.read(layer, &name).await.ok().flatten();
                let old = match old {
                    // Not asked again: what the user has typed since the tool read the file is not in `data`.
                    Some(own) => match self.editor.read_before(&path, &own).await {
                        Some(text) => Some(Some(text)),
                        None => String::from_utf8(own).ok().map(Some),
                    },
                    None => Some(None),
                };
                old.map(|old| Edit {
                    old,
                    new: new.into(),
                    path: path.clone(),
                })
            }
            _ => None,
        };
        self.files.write(layer, path, data).await?;
        if let Some(edit) = edit {
            let edits = &mut lock(&self.editor.0.state).edits;
            edits.push_back(edit);
            while edits.len() > EDITS {
                edits.pop_front();
            }
        }
        Ok(())
    }

    async fn keep(
        &self,
        layer: LayerId,
        name: &str,
        data: &[u8],
    ) -> anyhow::Result<Option<String>> {
        self.files.keep(layer, name, data).await
    }
    async fn kept(&self, layer: LayerId, path: &str) -> anyhow::Result<Option<Vec<u8>>> {
        self.files.kept(layer, path).await
    }

    async fn commit(&self, layer: LayerId) -> anyhow::Result<Vec<Change>> {
        self.files.commit(layer).await
    }
    async fn abandon(&self, layer: LayerId) -> anyhow::Result<()> {
        self.files.abandon(layer).await
    }
    async fn diff(&self, layer: LayerId, whole: bool) -> anyhow::Result<String> {
        self.files.diff(layer, whole).await
    }
    async fn plan_apply(&self, layer: LayerId) -> anyhow::Result<ApplyPlan> {
        self.files.plan_apply(layer).await
    }
    async fn apply(&self, layer: LayerId) -> anyhow::Result<String> {
        self.files.apply(layer).await
    }
    async fn unapply(&self, id: &str) -> anyhow::Result<()> {
        self.files.unapply(id).await
    }
    async fn plan_commits(&self, layer: LayerId) -> anyhow::Result<CommitPlan> {
        self.files.plan_commits(layer).await
    }
    async fn apply_with(&self, layer: LayerId, take: &Take) -> anyhow::Result<(String, Brought)> {
        self.files.apply_with(layer, take).await
    }
    async fn unapply_all(&self, id: &str) -> anyhow::Result<Option<String>> {
        self.files.unapply_all(id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_real_changes_count() {
        for (text, disk) in [
            ("a\nb\n", "a\nb\n"),
            ("a\nb", "a\r\nb\r\n"),
            ("a", "\u{feff}a\n"),
            ("", ""),
        ] {
            assert_eq!(fit(text, disk), None, "{text:?} {disk:?}");
        }
        assert_eq!(
            fit("a\nc", "\u{feff}a\r\nb\r\n").unwrap(),
            "\u{feff}a\r\nc\r\n"
        );
        assert_eq!(fit("", "a\n").unwrap(), "");
        assert_eq!(fit("a\nx", "a").unwrap(), "a\nx");
    }
}
