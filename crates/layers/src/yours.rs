//! What the user does to files that the agent has changed too. Their edits come into every new layer as soon as they go
//! together with the agent's version, and when a step is applied both are brought together once more.

use crate::{
    Inner, Meta,
    apply::{Applied, Side},
    changes::MAX_TEXT,
    fsx::{self, Print, print},
    three,
    view::{Node, Src, View},
};
use anyhow::{Context, Result};
use rw_core::{Change, ChangeKind, LayerId};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Why a file is not copied although both changed it.
const HAS_IT: &str = "your version has the agent's changes already";
pub const ONLY_YOU: &str = "only you changed it";
/// Said next to a file that is copied.
pub const STAYS: &str = "your own edits in it stay; only what the agent changed is added";

/// Whether a file is left out because it needs nothing from the agent.
pub fn is_theirs(why: &str) -> bool {
    [HAS_IT, ONLY_YOU, STAYS].contains(&why)
}

/// Committed layers with their notes, root first.
pub type Chain = [(LayerId, Arc<Meta>)];

#[derive(Default)]
struct Known {
    /// The one to merge from comes first.
    states: Vec<Print>,
    /// Edits of the user came into the real file that this chain does not have, and nobody can tell which.
    lost: bool,
}

/// How the agent's version of a file and the real one go together.
pub enum Meet {
    /// The real one is as the agent knew it.
    Free,
    /// Nothing is to be copied, for this reason.
    Leave(&'static str),
    /// Both changed it, in different places.
    Merged(Side),
    Conflict,
}

/// A file to be looked at again only when it looks different from outside.
type Stamp = (u64, u64, i64, i64, i64, i64, u32);

fn stamp(meta: &fs::Metadata) -> Stamp {
    (
        meta.ino(),
        meta.len(),
        meta.mtime(),
        meta.mtime_nsec(),
        meta.ctime(),
        meta.ctime_nsec(),
        meta.mode(),
    )
}

pub type Prints = BTreeMap<PathBuf, (Stamp, Print)>;

impl Inner {
    fn base_file(&self, hash: &str) -> PathBuf {
        self.data.join("base").join(hash)
    }

    /// Keep what a file holds now, to merge later versions with. Without it a merge is not possible, and that is all.
    pub fn keep_base(&self, node: &Node, print: &Print) {
        let (Some(src), Print::File { hash, .. }) = (node.leaf_ref(), print) else {
            return;
        };
        let to = self.base_file(hash);
        if src.meta.len() > MAX_TEXT || to.exists() {
            return;
        }
        let keep = || -> Result<()> {
            let temp = tempfile::NamedTempFile::new_in(self.data.join("base"))?;
            fsx::copy_file(&src.path, temp.path())?;
            fsx::chmod(temp.path(), 0o600)?;
            temp.persist(&to)?;
            Ok(())
        };
        let _ = keep();
    }

    /// Text that was kept. It is checked, as it may have changed before it was copied, or be damaged.
    fn base_text(&self, print: &Print) -> Option<String> {
        let Print::File { hash, .. } = print else {
            return None;
        };
        let data = fs::read(self.base_file(hash)).ok()?;
        text(data).filter(|t| fsx::hash(t.as_bytes()) == *hash)
    }

    /// The print of a real file, from memory when it cannot have changed.
    fn real_print(&self, rel: &Path, node: &Node) -> Print {
        let Some(src) = node.leaf_ref() else {
            return print(node);
        };
        let now = stamp(&src.meta);
        let known = crate::lock(&self.prints).get(rel).cloned();
        if let Some((_, print)) = known.filter(|k| k.0 == now) {
            return print;
        }
        let print = print(node);
        let changed = Duration::new(src.meta.ctime().max(0) as u64, 0);
        // One that has just changed could change again and look the same.
        if UNIX_EPOCH + changed + Duration::from_secs(2) < SystemTime::now() {
            crate::lock(&self.prints).insert(rel.into(), (now, print.clone()));
        }
        print
    }

    /// The states of a real file that the agent's version in this chain takes into account.
    fn known(
        &self,
        chain: &Chain,
        applied: &BTreeMap<PathBuf, Applied>,
        rel: &Path,
    ) -> Result<Known> {
        let yours = (chain.iter().rev()).find_map(|(_, m)| Some((m.applies, m.yours.get(rel)?)));
        // Of these two the later one counts. An older one no longer tells what the user has done.
        let ours = applied
            .get(rel)
            .filter(|o| yours.is_none_or(|(applies, _)| o.id > applies));
        let mut out = Known::default();
        match (ours, yours) {
            (Some(o), _) => {
                let own = chain.iter().any(|(id, _)| *id == o.layer);
                let print = if own {
                    Some(&o.print)
                } else {
                    o.alone.as_ref()
                };
                out.states.extend(print.cloned());
                out.lost = print.is_none();
            }
            (None, Some((_, print))) => out.states.push(print.clone()),
            (None, None) => {}
        }
        if yours.is_none() {
            match chain.iter().find_map(|(_, m)| m.first.get(rel)) {
                Some(first) => out.states.push(first.clone()),
                // Where an apply has been, a step that did not touch the file sees the original.
                None if self.original.covers(rel)? => {
                    out.states.push(print(&self.base().node(rel)?));
                }
                None => {}
            }
        }
        Ok(out)
    }

    /// Whether an edit of the user came into the agent's copy and went again, although the agent never read the file with
    /// it. As in a command that writes the whole file.
    fn drops(&self, chain: &Chain, rel: &Path, now: &Node, after: &Side) -> Result<bool> {
        let mut texts = None;
        for (n, (id, meta)) in chain.iter().enumerate() {
            let Some(own) = self.own_copy(&self.dir(*id), meta, rel)? else {
                continue;
            };
            let mut seen = false;
            for (_, m) in &chain[n..] {
                let gone = |c: &Change| c.path == rel && c.kind == ChangeKind::Deleted;
                seen = m.seen.contains(rel) || seen && !m.changes.iter().any(gone);
            }
            if seen {
                continue;
            }
            let before = self.before(*id)?.node(rel)?;
            let text = |node: &Node| match node {
                Node::Missing => Some(String::new()),
                node => node.leaf_ref().and_then(|s| read_text(&s.path)),
            };
            let (Some(old), Some(new)) = (text(&before), read_text(&own.path)) else {
                continue;
            };
            let (real, last) = texts.get_or_insert_with(|| {
                let last = after.source.as_ref().and_then(|p| read_text(p));
                (text(now).unwrap_or_default(), last.unwrap_or_default())
            });
            if three::keeps(&old, &new, real) && !three::keeps(&old, &new, last) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The text of a file at the end of `chain` without what the user put into it on the way. None when that cannot be
    /// told apart any more.
    pub fn alone(&self, chain: &Chain, rel: &Path) -> Result<Option<String>> {
        let Some((last, _)) = chain.last() else {
            return Ok(None);
        };
        let version = |id| -> Result<Option<String>> {
            let node = self.view(id)?.node(rel)?;
            Ok(node.leaf_ref().and_then(|s| read_text(&s.path)))
        };
        let Some(at) = chain.iter().rposition(|(_, m)| m.yours.contains_key(rel)) else {
            return version(*last);
        };
        let (id, meta) = &chain[at];
        let Some(own) = self.own_copy(&self.dir(*id), meta, rel)? else {
            return Ok(None);
        };
        let all = (
            read_text(&own.path),
            self.alone(&chain[..at], rel)?,
            version(*last)?,
        );
        // From the version with the edits back to the one without them.
        Ok(match all {
            (Some(with), Some(without), Some(now)) => three::merge(&with, &without, &now),
            _ => None,
        })
    }

    /// What to remember about the user's part in a file that is applied: whether there is one, and the file without it.
    pub fn share(&self, chain: &Chain, rel: &Path, after: &Print) -> Result<(bool, Option<Print>)> {
        let Print::File { mode, .. } = after else {
            return Ok((false, None));
        };
        if !chain.iter().any(|(_, m)| m.yours.contains_key(rel)) {
            return Ok((false, None));
        }
        let Some(text) = self.alone(chain, rel)? else {
            return Ok((true, None));
        };
        let print = Print::File {
            hash: self.keep_text(&text)?,
            mode: *mode,
        };
        Ok((true, Some(print)))
    }

    fn keep_text(&self, text: &str) -> Result<String> {
        let hash = fsx::hash(text.as_bytes());
        let to = self.base_file(&hash);
        if !to.exists() {
            let temp = tempfile::NamedTempFile::new_in(self.data.join("base"))?;
            fs::write(temp.path(), text)?;
            temp.persist(&to)?;
        }
        Ok(hash)
    }

    /// `now` is the real file and `after` the agent's. Where the agent only changed the permissions of a file with new
    /// text, `eager` takes both.
    pub fn meet(
        &self,
        eager: bool,
        chain: &Chain,
        applied: &BTreeMap<PathBuf, Applied>,
        rel: &Path,
        now: (&Node, &Print),
        after: &Side,
    ) -> Result<Meet> {
        if !eager && self.drops(chain, rel, now.0, after)? {
            return Ok(Meet::Conflict);
        }
        let known = self.known(chain, applied, rel)?;
        if known.states.iter().any(|k| k.matches(now.1)) {
            return Ok(Meet::Free);
        }
        let Some(last) = known.states.first().filter(|_| !known.lost) else {
            // Nothing recorded and nothing there: nothing to lose.
            let empty = *now.1 == Print::Missing && known.states.is_empty();
            return Ok(if empty { Meet::Free } else { Meet::Conflict });
        };
        if last.matches(&after.print) {
            return Ok(Meet::Leave(ONLY_YOU));
        }
        if !eager && last.same_content(&after.print) {
            return Ok(Meet::Conflict);
        }
        let Some((text, mode)) = self.bring_together(last, now, after) else {
            return Ok(Meet::Conflict);
        };
        let hash = fsx::hash(text.as_bytes());
        let print = Print::File { hash, mode };
        if print == *now.1 {
            return Ok(Meet::Leave(HAS_IT));
        }
        if print == after.print {
            // The agent has the user's edit in its version.
            return Ok(Meet::Merged(after.clone()));
        }
        let source = self.base_file(&self.keep_text(&text)?);
        Ok(Meet::Merged(Side {
            print,
            source: Some(source),
        }))
    }

    /// The text and the mode of a file that both changed, when that can be done without a choice.
    fn bring_together(
        &self,
        base: &Print,
        (node, now): (&Node, &Print),
        after: &Side,
    ) -> Option<(String, u32)> {
        let (Print::File { mode: old, .. }, Print::File { mode: yours, .. }) = (base, now) else {
            return None;
        };
        let Print::File { mode: theirs, .. } = &after.print else {
            return None;
        };
        let mode = match (yours == old, theirs == old) {
            (true, _) => theirs,
            (_, true) => yours,
            _ if yours == theirs => yours,
            _ => return None,
        };
        let yours = read_text(&node.leaf_ref()?.path)?;
        // It could have been saved again since we looked.
        if !matches!(now, Print::File { hash, .. } if *hash == fsx::hash(yours.as_bytes())) {
            return None;
        }
        let theirs = read_text(after.source.as_ref()?)?;
        let merged = three::merge(&self.base_text(base)?, &yours, &theirs)?;
        Some((merged, *mode))
    }

    /// Bring what the user has changed into the new layer in `dir`, which is still empty, file by file and only where it
    /// goes together with what is there. The rest shows up as a conflict when it is applied.
    pub fn adopt(&self, dir: &Path, meta: &mut Meta) -> Result<()> {
        if meta.parents.is_empty() {
            return Ok(());
        }
        let chain = (meta.parents.iter())
            .map(|p| Ok((*p, self.meta(*p)?)))
            .collect::<Result<Vec<_>>>()?;
        let touched = chain.iter().flat_map(|(_, m)| m.first.keys());
        let paths: BTreeSet<&PathBuf> = touched.collect();
        let real = self.real();
        let mut applied = None;
        let mut view = None;
        for rel in paths {
            let node = real.node(rel)?;
            let now = self.real_print(rel, &node);
            if !matches!(now, Print::File { .. })
                || self
                    .known(&chain, &BTreeMap::new(), rel)?
                    .states
                    .iter()
                    .any(|k| k.matches(&now))
            {
                continue;
            }
            if applied.is_none() {
                let backups = self.backups();
                meta.applies = backups.last()?;
                applied = Some(backups.applied()?);
            }
            let applied = applied.get_or_insert_default();
            let view = view.get_or_insert_with(|| self.above(dir, meta));
            let theirs = view.node(rel)?;
            let after = Side::of(&theirs);
            let own = match self.meet(true, &chain, applied, rel, (&node, &now), &after)? {
                Meet::Free | Meet::Conflict => continue,
                // The user's version it is, then.
                Meet::Leave(_) if now == after.print => None,
                Meet::Leave(_) => Some(Side::of(&node)),
                Meet::Merged(side) if side.print == after.print => None,
                Meet::Merged(side) => Some(side),
            };
            if let Some(side) = own {
                self.put_own(dir, view, rel, &side)?;
            }
            self.keep_base(&node, &now);
            meta.yours.insert(rel.clone(), now);
        }
        Ok(())
    }

    fn put_own(&self, dir: &Path, view: &View, rel: &Path, side: &Side) -> Result<()> {
        let upper = dir.join("upper");
        let copy = dir.join("yours").join(rel);
        let source = side.source.as_ref().context("its copy is missing")?;
        let Print::File { mode, .. } = &side.print else {
            return Ok(());
        };
        let folders: Vec<_> = rel.ancestors().skip(1).collect();
        for folder in folders.iter().rev().skip(1) {
            self.make_dir(view, &upper, folder)?;
        }
        fs::create_dir_all(copy.parent().unwrap_or(dir))?;
        for to in [&upper.join(rel), &copy] {
            fsx::remove(to)?;
            fsx::copy_file(source, to)?;
            fsx::chmod(to, *mode)?;
        }
        Ok(())
    }

    /// The file that the user's edits came into when a layer began. What the layer says about it begins there.
    pub fn own_copy(&self, dir: &Path, meta: &Meta, rel: &Path) -> Result<Option<Src>> {
        if !meta.yours.contains_key(rel) {
            return Ok(None);
        }
        let path = dir.join("yours").join(rel);
        let found = crate::view::stat(&path)?;
        Ok(found.filter(|m| m.is_file()).map(|meta| Src { path, meta }))
    }
}

fn read_text(path: &Path) -> Option<String> {
    let small = fs::symlink_metadata(path).is_ok_and(|m| m.len() <= MAX_TEXT);
    let file = small.then(|| fsx::open(path).ok()).flatten()?;
    text(std::io::read_to_string(file).ok()?.into_bytes())
}

/// None for what is not text.
fn text(data: Vec<u8>) -> Option<String> {
    String::from_utf8(data).ok().filter(|t| !t.contains('\0'))
}
