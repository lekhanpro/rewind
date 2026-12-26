//! Notices what the user does to files that the agent has changed too, and tells both.
//!
//! The layers bring such edits into the agent's copy by themselves where that is possible. Here it is only compared what
//! the copy was before and what it is now, so that nothing in it changes behind the back of the model.

use crate::run::Run;
use crate::text::cut_middle;
use crate::{Engine, lock};
use rw_core::*;
use similar::TextDiff;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// More are left to the plan of an apply.
const MAX_FILES: usize = 2_000;
const MAX_FILE: usize = 1 << 20;
const MAX_DIFF: usize = 6_000;
const MAX_TOLD: usize = 24_000;

/// Begins what the model is told, which is not from the user.
pub const MARK: &str = "[Rewind: the user has edited files themselves]";

type Stamp = Option<(SystemTime, u64)>;

#[derive(Default)]
pub struct Edits {
    /// How each file of the user looked from outside when it was last compared.
    looked: HashMap<PathBuf, Stamp>,
    /// The step where that was.
    at: StepId,
    /// Where the model was told of an edit: the file, what was in it, and the step.
    told: Vec<(PathBuf, blake3::Hash, StepId)>,
}

fn stamp(path: &Path) -> Stamp {
    let meta = std::fs::symlink_metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

fn text(data: Option<Vec<u8>>) -> Option<String> {
    let data = data.filter(|d| d.len() <= MAX_FILE)?;
    String::from_utf8(data).ok().filter(|t| !t.contains('\0'))
}

fn diff(old: &str, new: &str) -> String {
    let diff = TextDiff::from_lines(old, new);
    let diff = diff.unified_diff().context_radius(3).to_string();
    cut_middle(diff, MAX_DIFF)
}

impl Run {
    /// Looks whether the user has saved a file that the agent has changed, too. What there is to say becomes a message.
    pub async fn notice_edits(&mut self) -> anyhow::Result<()> {
        if self.agent.is_some() {
            return Ok(());
        }
        let engine = self.engine.clone();
        let (paths, path, before) = {
            let session = lock(&engine.session);
            let path = session.tree.path(self.tip);
            let steps = path.iter().filter_map(|id| session.tree.get(*id));
            let changes = steps.flat_map(|s| &s.changes);
            let paths: BTreeSet<PathBuf> = changes.map(|c| c.path.clone()).collect();
            let layers = session.tree.layers(self.tip);
            (paths, path, layers.last().copied())
        };
        let Some(before) = before else { return Ok(()) };
        let project = engine.opts.project.clone();
        let news = tokio::task::spawn_blocking(move || {
            let all = paths.into_iter().take(MAX_FILES);
            all.map(|p| (stamp(&project.join(&p)), p))
                .collect::<Vec<_>>()
        });
        let mut news = news.await?;
        {
            let mut edits = lock(&engine.edits);
            if !path.contains(&edits.at) {
                // On another branch the model knows nothing of it.
                edits.looked.clear();
            }
            edits.at = self.tip;
            // One that was never there says nothing.
            news.retain(|(now, p)| match edits.looked.get(p) {
                Some(old) => old != now,
                None => now.is_some(),
            });
        }
        if news.is_empty() {
            return Ok(());
        }
        let found = engine.compare(self.tip, before, &news, &path).await?;
        lock(&engine.edits)
            .looked
            .extend(news.into_iter().map(|(now, p)| (p, now)));
        let Some(found) = found else { return Ok(()) };
        if !found.user.is_empty() {
            engine.notice("Your own edits", found.user.join("\n"));
        }
        if !found.model.is_empty() {
            let title = found.title;
            self.tip = engine.add_titled(self.tip, title, found.model, vec![], self.id)?;
            let told = found.told.into_iter().map(|(p, h)| (p, h, self.tip));
            lock(&engine.edits).told.extend(told);
        }
        Ok(())
    }
}

struct Found {
    title: String,
    user: Vec<String>,
    model: String,
    told: Vec<(PathBuf, blake3::Hash)>,
}

impl Engine {
    /// `before` is the last layer of the agent at `tip`, and `path` all steps up to there.
    async fn compare(
        &self,
        tip: StepId,
        before: LayerId,
        news: &[(Stamp, PathBuf)],
        path: &[StepId],
    ) -> anyhow::Result<Option<Found>> {
        let conflicts = self.files.plan_apply(before).await;
        let conflicts = conflicts.map(|p| p.conflicts).unwrap_or_default();
        let fresh = self.open_layer(tip).await?;
        let mut came = vec![];
        let mut stuck = vec![];
        for (now, rel) in news {
            let Some(name) = rel.to_str() else { continue };
            let old = self.files.read(before, name).await.ok().flatten();
            let is_stuck = conflicts.contains(rel);
            let new = match is_stuck {
                true => {
                    let full = self.opts.project.join(rel);
                    let plain = std::fs::symlink_metadata(&full).is_ok_and(|m| m.is_file());
                    plain.then(|| std::fs::read(&full).ok()).flatten()
                }
                false => self.files.read(fresh, name).await.ok().flatten(),
            };
            if old == new && !is_stuck {
                continue;
            }
            let mark = blake3::hash(new.as_deref().unwrap_or_default());
            let known = lock(&self.edits)
                .told
                .iter()
                .any(|(p, h, step)| p == rel && *h == mark && path.contains(step));
            if known {
                continue;
            }
            let what = match (text(old), text(new)) {
                _ if now.is_none() => "The user has deleted it.".into(),
                (Some(old), Some(new)) => diff(&old, &new),
                _ => "It is not text, or too large to show here.".into(),
            };
            let list = if is_stuck { &mut stuck } else { &mut came };
            list.push((name.to_string(), what, mark));
        }
        self.abandon(fresh, None).await;
        if came.is_empty() && stuck.is_empty() {
            return Ok(None);
        }
        let names = |list: &[(String, String, blake3::Hash)]| {
            let names: Vec<_> = list.iter().take(8).map(|f| f.0.as_str()).collect();
            let more = list.len() - names.len();
            let more = if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            };
            names.join(", ") + &more
        };
        let (mut user, mut model) = (vec![], String::from(MARK));
        if !came.is_empty() {
            user.push(format!(
                "The agent now has what you changed in {}.",
                names(&came)
            ));
            model.push_str(
                "\n\nYour copy already has these edits, which are part of the project now. Keep them:\n",
            );
            came.iter()
                .for_each(|(name, what, _)| model.push_str(&format!("\n{name}\n{what}\n")));
        }
        if !stuck.is_empty() {
            user.push(format!(
                "You and the agent changed the same lines of {}. The agent is asked to bring both together. Until then \
                 this cannot be applied; /apply-only copies everything else.",
                names(&stuck)
            ));
            model.push_str(
                "\n\nThese could not be brought into your copy, because you both changed the same lines. Edit your copy so \
                 that it has the user's lines as well as what your work needs, before you go on. Until then nothing of \
                 these files can be copied to the user. Shown is what leads from your version to theirs:\n",
            );
            stuck
                .iter()
                .for_each(|(name, what, _)| model.push_str(&format!("\n{name}\n{what}\n")));
        }
        let all = came.iter().chain(&stuck);
        let title = match (came.len() + stuck.len(), all.clone().next()) {
            (1, Some((name, ..))) => format!("Your edit of {name}"),
            (n, _) => format!("Your edits of {n} files"),
        };
        Ok(Some(Found {
            title: crate::text::one_line(&title, 60),
            user,
            model: cut_middle(model, MAX_TOLD),
            told: all.map(|(name, _, mark)| (name.into(), *mark)).collect(),
        }))
    }
}
