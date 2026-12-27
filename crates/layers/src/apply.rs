//! Copies a layer's files into the real project, and back out again.

use crate::{
    fsx::{self, Print, print},
    original::Original,
    view::{Node, Src, View, stat},
};
use anyhow::{Context, Result, bail, ensure};
use rustix::{
    fs::{
        AtFlags, Mode, OFlags, RenameFlags, ResolveFlags, fchmod, mkdirat, openat, openat2,
        renameat, renameat_with, symlinkat, unlinkat,
    },
    io::Errno,
    path::Arg,
};
use rw_core::{ApplyPlan, LayerId};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    ffi::OsStr,
    fs::{self, File, Metadata},
    io,
    os::{fd::OwnedFd, unix::fs::MetadataExt},
    path::{Path, PathBuf},
};

/// What a path holds before or after, and where to copy that from.
#[derive(Clone, Serialize, Deserialize)]
pub struct Side {
    pub print: Print,
    pub source: Option<PathBuf>,
}

impl Side {
    pub fn of(node: &Node) -> Side {
        Side {
            print: print(node),
            source: node.leaf_ref().map(|s| s.path.clone()),
        }
    }
    /// Where it is copied from, as a file in a view.
    pub fn src(&self) -> Result<Option<Src>> {
        let Some(path) = self.source.clone() else {
            return Ok(None);
        };
        Ok(stat(&path)?.map(|meta| Src { path, meta }))
    }
    fn is_file(&self) -> bool {
        matches!(self.print, Print::File { .. } | Print::Link(_))
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Entry {
    pub path: PathBuf,
    pub before: Side,
    pub after: Side,
    /// The agent's version, where edits of the user were added to it for `after`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<Print>,
    /// Edits of the user are in it, by now or before.
    #[serde(default)]
    pub mixed: bool,
    /// What the agent alone made of the file, where that can be told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alone: Option<Print>,
}

/// What an apply put at a path.
pub struct Applied {
    /// Which one it was. Later ones have higher numbers.
    pub id: u32,
    /// The layer it was made from.
    pub layer: LayerId,
    /// The part the agent knows of: edits of the user that were merged into it are still theirs.
    pub print: Print,
    /// The same for a step that does not stand on that layer. None when nobody can tell what in it is the user's.
    pub alone: Option<Print>,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum State {
    /// Written before the first change, so an interrupted apply leaves a trace.
    Started,
    Applied,
    /// The same for taking it back.
    Undoing,
    Undone,
}

impl State {
    fn midway(self) -> bool {
        matches!(self, State::Started | State::Undoing)
    }
}

/// Everything needed to go either way.
#[derive(Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub state: State,
    #[serde(default)]
    pub layer: LayerId,
    pub entries: Vec<Entry>,
    /// Folders to create, and folders that go once empty, with their modes.
    pub make: BTreeMap<PathBuf, u32>,
    pub gone: BTreeMap<PathBuf, u32>,
}

#[derive(Default)]
pub struct Planned {
    pub layer: LayerId,
    pub plan: ApplyPlan,
    /// The paths in `plan.skipped` byte for byte. JSON can only take those that are valid UTF-8.
    pub skipped: Vec<PathBuf>,
    pub entries: Vec<Entry>,
    /// Empty folders to make, where true, or to remove.
    pub folders: Vec<(PathBuf, bool)>,
}

#[derive(Clone, Copy)]
enum Way {
    Forward,
    Back,
}

pub struct Backups {
    pub dir: PathBuf,
}

impl Backups {
    pub fn ids(&self) -> Result<Vec<u32>> {
        let mut ids: Vec<u32> = fs::read_dir(&self.dir)?
            .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
            .collect();
        ids.sort();
        Ok(ids)
    }

    fn manifest(&self, id: u32) -> PathBuf {
        self.dir.join(id.to_string()).join("manifest.json")
    }

    /// The number of the last one, or 0.
    pub fn last(&self) -> Result<u32> {
        Ok(self.ids()?.last().copied().unwrap_or(0))
    }

    /// What we last put at each path and did not take back.
    pub fn applied(&self) -> Result<BTreeMap<PathBuf, Applied>> {
        let mut out = BTreeMap::new();
        for id in self.ids()? {
            let path = self.manifest(id);
            if !path.exists() {
                continue;
            }
            let m: Manifest = fsx::load(&path)?;
            if m.state == State::Applied {
                let layer = m.layer;
                let made = |(path, print): (PathBuf, Print)| {
                    let alone = Some(print.clone());
                    let applied = Applied {
                        id,
                        layer,
                        print,
                        alone,
                    };
                    (path, applied)
                };
                // Folders we made or removed are not the user's doing either. One that is a file now is in `entries`.
                out.extend(m.gone.into_keys().map(|p| (p, Print::Missing)).map(made));
                out.extend(m.make.into_keys().map(|p| (p, Print::Dir)).map(made));
                out.extend(m.entries.into_iter().map(|e| {
                    let print = e.agent.unwrap_or(e.after.print);
                    let alone = match e.mixed {
                        true => e.alone,
                        false => Some(print.clone()),
                    };
                    let applied = Applied {
                        id,
                        layer,
                        print,
                        alone,
                    };
                    (e.path, applied)
                }));
            }
        }
        Ok(out)
    }

    /// Applies, and takings back, that never came to an end, with the number of files each is about.
    pub fn interrupted(&self) -> Result<Vec<(String, u32)>> {
        let mut out = vec![];
        for id in self.ids()? {
            let path = self.manifest(id);
            if path.exists() {
                let m: Manifest = fsx::load(&path)?;
                if m.state.midway() {
                    out.push((id.to_string(), m.entries.len() as u32));
                }
            }
        }
        Ok(out)
    }

    fn none_interrupted(&self) -> Result<()> {
        if let Some((id, _)) = self.interrupted()?.first() {
            bail!("an earlier apply was cut off half way; restore it first (number {id})");
        }
        Ok(())
    }

    pub fn apply(
        &self,
        planned: Planned,
        target: &View,
        real: &View,
        original: &Original,
    ) -> Result<String> {
        self.none_interrupted()?;
        let conflicts = &planned.plan.conflicts;
        ensure!(
            conflicts.is_empty(),
            "you changed these files too: {}",
            join(conflicts)
        );
        let id = self.ids()?.last().map_or(1, |n| n + 1);
        let dir = self.dir.join(id.to_string());
        fs::create_dir(&dir)?;
        let (make, gone) = folders(&planned, target, real)?;
        let empty = planned.folders;
        let mut manifest = Manifest {
            state: State::Started,
            layer: planned.layer,
            entries: planned.entries,
            make,
            gone,
        };
        let mut added = vec![];
        let mut prepare = || -> Result<()> {
            for (n, entry) in manifest.entries.iter_mut().enumerate() {
                if let Some(source) = &mut entry.before.source {
                    let copy = dir.join(n.to_string());
                    fsx::copy(source, &copy)
                        .with_context(|| format!("cannot back up {}", entry.path.display()))?;
                    *source = copy;
                }
            }
            let touched = manifest.entries.iter().map(|e| &e.path);
            let touched = touched.chain(empty.iter().map(|f| &f.0));
            for path in touched.chain(manifest.gone.keys()) {
                added.extend(original.keep(path)?);
            }
            fsx::save(&self.manifest(id), &manifest)?;
            self.sync()
        };
        if let Err(e) = prepare() {
            original.drop_new(&added);
            let _ = fsx::remove(&dir);
            return Err(e.context("nothing was changed"));
        }
        match self.go(id, &manifest, real, Way::Forward) {
            Ok(()) => {
                self.set(id, &mut manifest, State::Applied)?;
                Ok(id.to_string())
            }
            Err(Failure { error, clean }) => {
                if clean && self.set(id, &mut manifest, State::Undone).is_ok() {
                    original.drop_new(&added);
                }
                Err(error)
            }
        }
    }

    /// Called just before the project changes. If the power fails, what is needed to go back must be on the disk.
    fn sync(&self) -> Result<()> {
        Ok(rustix::fs::syncfs(File::open(&self.dir)?)?)
    }

    fn set(&self, id: u32, manifest: &mut Manifest, state: State) -> Result<()> {
        manifest.state = state;
        fsx::save(&self.manifest(id), manifest)
    }

    fn load(&self, id: &str) -> Result<(u32, Manifest)> {
        let id: u32 = id.parse().context("no such backup")?;
        let path = self.manifest(id);
        ensure!(path.exists(), "no such backup");
        let mut manifest: Manifest = fsx::load(&path)?;
        // The folder of the session moves along with the project, and the paths in here were those of the time.
        let files = self.dir.parent().unwrap_or(&self.dir);
        for e in &mut manifest.entries {
            for source in [&mut e.before.source, &mut e.after.source] {
                let Some(old) = source.as_ref().filter(|s| s.symlink_metadata().is_err()) else {
                    continue;
                };
                let parts: Vec<_> = old.components().collect();
                let ours = ["backups", "layers", "merged"];
                let from = parts
                    .iter()
                    .rposition(|c| ours.iter().any(|o| c.as_os_str() == *o));
                let here = from.map(|i| files.join(parts[i..].iter().collect::<PathBuf>()));
                if let Some(here) = here.filter(|h| h.symlink_metadata().is_ok()) {
                    *source = Some(here);
                }
            }
        }
        Ok((id, manifest))
    }

    pub fn unapply(&self, id: &str, real: &View) -> Result<()> {
        let (number, mut manifest) = self.load(id)?;
        if manifest.state.midway() {
            return self.restore(id, real);
        }
        self.none_interrupted()?;
        ensure!(
            manifest.state != State::Undone,
            "this was already taken back"
        );
        let mut changed = vec![];
        for e in &manifest.entries {
            if !print(&real.node(&e.path)?).matches(&e.after.print) {
                changed.push(e.path.clone());
            }
        }
        ensure!(
            changed.is_empty(),
            "these files changed again since: {}",
            join(&changed)
        );
        self.set(number, &mut manifest, State::Undoing)?;
        self.sync()?;
        match self.go(number, &manifest, real, Way::Back) {
            Ok(()) => self.set(number, &mut manifest, State::Undone),
            Err(Failure { error, clean }) => {
                if clean {
                    self.set(number, &mut manifest, State::Applied)?;
                }
                Err(error)
            }
        }
    }

    /// Put back the files of an apply that was cut off. A file that was edited since is left as it is.
    pub fn restore(&self, id: &str, real: &View) -> Result<()> {
        let (number, mut manifest) = self.load(id)?;
        ensure!(manifest.state.midway(), "this apply was not cut off");
        let swap = self.swap(number, &manifest, real, Way::Back)?;
        swap.sweep()?;
        swap.run(true)
            .context("not all files could be put back; the originals are still kept")?;
        self.set(number, &mut manifest, State::Undone)
    }

    fn swap<'a>(
        &self,
        id: u32,
        manifest: &'a Manifest,
        real: &'a View,
        way: Way,
    ) -> Result<Swap<'a>> {
        // Several sessions may be at work on one project.
        let tag = &fsx::hash(self.dir.as_os_str().as_encoded_bytes())[..8];
        let root = rustix::fs::open(
            &real.project,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        Ok(Swap {
            manifest,
            real,
            way,
            root: Root(root),
            temp: format!(".rewind-{tag}-{id}"),
            placed: RefCell::default(),
        })
    }

    /// All or nothing: on an error everything already done is undone.
    fn go(&self, id: u32, manifest: &Manifest, real: &View, way: Way) -> Result<(), Failure> {
        let run = |way, repair| self.swap(id, manifest, real, way)?.run(repair);
        let Err(error) = run(way, false) else {
            return Ok(());
        };
        let back = match way {
            Way::Forward => Way::Back,
            Way::Back => Way::Forward,
        };
        Err(match run(back, true) {
            Ok(()) => Failure {
                error: error.context("nothing was changed"),
                clean: true,
            },
            Err(e) => Failure {
                error: error.context(format!(
                    "and putting the files back failed too ({e:#}); the originals are in {}",
                    self.dir.display()
                )),
                clean: false,
            },
        })
    }
}

struct Failure {
    error: anyhow::Error,
    /// The project is as it was before.
    clean: bool,
}

fn join(paths: &[PathBuf]) -> String {
    let list: Vec<_> = paths
        .iter()
        .take(20)
        .map(|p| p.display().to_string())
        .collect();
    let more = paths.len().saturating_sub(list.len());
    match more {
        0 => list.join(", "),
        n => format!("{} and {n} more", list.join(", ")),
    }
}

type Folders = BTreeMap<PathBuf, u32>;

fn folders(planned: &Planned, target: &View, real: &View) -> Result<(Folders, Folders)> {
    let (mut make, mut gone) = (Folders::new(), Folders::new());
    let files = planned.entries.iter();
    let files = files.map(|e| (&e.path, e.after.print != Print::Missing));
    for (path, comes) in files.chain(planned.folders.iter().map(|(p, new)| (p, *new))) {
        for dir in path.ancestors() {
            if dir == Path::new("") {
                continue;
            }
            let (now, then) = (real.node(dir)?, target.node(dir)?);
            match (now.dirs().first(), then.dirs().first()) {
                (None, Some(d)) if comes => {
                    make.insert(dir.into(), fs::metadata(d)?.mode() & 0o777);
                }
                (Some(d), None) if !gone.contains_key(dir) => {
                    empties(d, dir, &planned.skipped, &mut gone)?;
                }
                _ => {}
            }
        }
    }
    Ok((make, gone))
}

/// Whether `real` and the folders below it hold nothing that would stay.
pub fn hollow(real: &Path, rel: &Path, skipped: &[PathBuf]) -> Result<bool> {
    for entry in fs::read_dir(real)? {
        let entry = entry?;
        let rel = rel.join(entry.file_name());
        let goes = entry.file_type()?.is_dir() && rel.to_str().is_some() && !skipped.contains(&rel);
        if !goes || !hollow(&entry.path(), &rel, skipped)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// `real` and all folders below it. Those that still hold something will simply stay.
fn empties(real: &Path, rel: &Path, skipped: &[PathBuf], out: &mut Folders) -> Result<()> {
    out.insert(rel.into(), fs::metadata(real)?.mode() & 0o777);
    for entry in fs::read_dir(real)? {
        let entry = entry?;
        let rel = rel.join(entry.file_name());
        if entry.file_type()?.is_dir() && rel.to_str().is_some() && !skipped.contains(&rel) {
            empties(&entry.path(), &rel, skipped, out)?;
        }
    }
    Ok(())
}

/// Seconds and nanoseconds.
type Time = (i64, i64);

fn time(m: &Metadata) -> Time {
    (m.mtime(), m.mtime_nsec())
}

/// Moves the project to one side of a manifest.
struct Swap<'a> {
    manifest: &'a Manifest,
    real: &'a View,
    way: Way,
    root: Root,
    /// Start of the names of temporary files.
    temp: String,
    /// The files put in place: which entry, inode and time.
    placed: RefCell<Vec<(usize, u64, Time)>>,
}

/// A file that still has to change.
struct Pending<'a> {
    from: &'a Side,
    to: &'a Side,
    /// What is there now.
    now: Option<Metadata>,
}

impl Swap<'_> {
    /// Every step is skipped when it is already done, so this also cleans up after a failed run in the other
    /// direction (`repair`). That one goes on after an error, to save what can be saved.
    fn run(&self, repair: bool) -> Result<()> {
        let mut failed = None;
        let mut check = |r: Result<()>| match r {
            Err(e) if repair => {
                failed.get_or_insert(e);
                Ok(())
            }
            other => other,
        };
        let (make, gone) = match self.way {
            Way::Forward => (&self.manifest.make, &self.manifest.gone),
            Way::Back => (&self.manifest.gone, &self.manifest.make),
        };
        let entries = || self.manifest.entries.iter().enumerate();
        for (n, e) in entries().rev() {
            check(
                self.take(n, e, repair)
                    .with_context(|| format!("cannot remove {}", e.path.display())),
            )?;
        }
        for dir in gone.keys().rev() {
            check(
                self.leave(dir)
                    .with_context(|| format!("cannot remove {}", dir.display())),
            )?;
        }
        for (dir, mode) in make {
            check(
                self.enter(dir, *mode)
                    .with_context(|| format!("cannot create {}", dir.display())),
            )?;
        }
        for (n, e) in entries() {
            check(
                self.put(n, e, repair)
                    .with_context(|| format!("cannot write {}", e.path.display())),
            )?;
        }
        self.settle_times();
        failed.map_or(Ok(()), Err)
    }

    /// A file with new content must look new, or a build tool would keep what it made of the old one. That goes for
    /// taking back as well. But files that came together keep their order, so that nothing is made again from a
    /// source that was written before its result. They all get the time of the last one, a nanosecond apart.
    fn settle_times(&self) {
        let placed = self.placed.borrow();
        let Some(last) = placed.iter().map(|p| p.2).max() else {
            return;
        };
        let source = |n: usize| {
            let (_, to) = self.sides(&self.manifest.entries[n]);
            Some(time(&to.source.as_ref()?.symlink_metadata().ok()?))
        };
        let mut order: Vec<_> = placed.iter().map(|p| (source(p.0), p)).collect();
        order.sort_by_key(|o| std::cmp::Reverse(o.0));
        let (mut back, mut newer) = (0, order[0].0);
        for (written, (n, inode, put)) in order {
            back += i64::from(written != newer);
            newer = written;
            let path = &self.manifest.entries[*n].path;
            let now = self.real.node(path).ok().and_then(Node::leaf);
            // Unless somebody saved it already.
            if now.is_some_and(|s| s.meta.ino() == *inode && time(&s.meta) == *put)
                && let Ok((dir, name)) = self.root.parent(path)
            {
                let nanos = last.0 * 1_000_000_000 + last.1 - back;
                let at = (nanos / 1_000_000_000, nanos % 1_000_000_000);
                let _ = fsx::set_time(dir, name, at);
            }
        }
    }

    fn sides<'e>(&self, e: &'e Entry) -> (&'e Side, &'e Side) {
        match self.way {
            Way::Forward => (&e.before, &e.after),
            Way::Back => (&e.after, &e.before),
        }
    }

    /// None when nothing is left to do. An error when somebody else changed the file since we planned.
    fn pending<'e>(&self, e: &'e Entry, repair: bool) -> Result<Option<Pending<'e>>> {
        let (from, to) = self.sides(e);
        let node = self.real.node(&e.path)?;
        let now = print(&node);
        if now.matches(&to.print) {
            return Ok(None);
        }
        let swap = from.print == Print::Dir || to.print == Print::Dir;
        let halfway = now == Print::Missing && (repair || swap);
        // Somebody edited it while we failed. Their version stays.
        if repair && !now.matches(&from.print) && !halfway {
            return Ok(None);
        }
        ensure!(
            now.matches(&from.print) || halfway,
            "it changed in the meantime"
        );
        let now = node.leaf().map(|s| s.meta);
        Ok(Some(Pending { from, to, now }))
    }

    /// `new` is a copy that is not finished, `old` holds a whole file on its way in or out.
    fn name(&self, n: usize, kind: &str) -> String {
        format!("{}-{n}.{kind}", self.temp)
    }

    /// Whether the file we just moved to `name` is the one we looked at before.
    fn expected(&self, rel: &Path, name: &str, p: &Pending) -> Result<bool> {
        let node = self.real.node(&rel.with_file_name(name))?;
        let id = |m: &Metadata| (m.ino(), m.len(), m.mtime(), m.mtime_nsec());
        Ok(match (node.leaf_ref(), &p.now) {
            (Some(s), Some(now)) if id(&s.meta) == id(now) => true,
            _ => print(&node).matches(&p.from.print),
        })
    }

    /// Remove the file of `e` if there is to be none. It is moved aside first: only then nobody can change it between
    /// the look and the deed.
    fn take(&self, n: usize, e: &Entry, repair: bool) -> Result<()> {
        let Some(p) = self.pending(e, repair)? else {
            return Ok(());
        };
        if p.to.is_file() || p.now.is_none() {
            return Ok(());
        }
        let (dir, name) = self.root.parent(&e.path)?;
        let old = self.name(n, "old");
        rename(&dir, name, &old, RenameFlags::NOREPLACE)?;
        if !self.expected(&e.path, &old, &p)? {
            rename(&dir, &old, name, RenameFlags::NOREPLACE)?;
            bail!("it changed in the meantime");
        }
        Ok(unlinkat(&dir, old.as_str(), AtFlags::empty())?)
    }

    fn put(&self, n: usize, e: &Entry, repair: bool) -> Result<()> {
        // A look before the copy saves work, the one after it counts.
        match self.pending(e, repair)? {
            Some(p) if p.to.is_file() => {}
            _ => return Ok(()),
        }
        let (dir, name) = self.root.parent(&e.path)?;
        let (new, old) = (self.name(n, "new"), self.name(n, "old"));
        let clear = |name: &str| unlinkat(&dir, name, AtFlags::empty());
        let _ = clear(&new);
        let (_, to) = self.sides(e);
        let done = (|| -> Result<()> {
            write(&dir, &new, to)?;
            let Some(p) = self.pending(e, repair)? else {
                return Ok(());
            };
            match &p.now {
                // Only the permissions change, which no build tool needs to know.
                Some(now) if p.from.print.same_content(&to.print) => {
                    fsx::set_time(&dir, new.as_str(), time(now))?;
                }
                _ => {
                    let new = self.real.node(&e.path.with_file_name(&new))?;
                    let new = new.leaf().context("the copy is gone")?.meta;
                    self.placed.borrow_mut().push((n, new.ino(), time(&new)));
                }
            }
            rename(&dir, &new, &old, RenameFlags::empty())?;
            if p.now.is_none() {
                let made = rename(&dir, &old, name, RenameFlags::NOREPLACE);
                if made.is_err() {
                    let _ = clear(&old);
                }
                ensure!(
                    !self.real.node(&e.path)?.is_dir(),
                    "a folder that still holds other files is in the way"
                );
                return made.map(|_| ());
            }
            match rename(&dir, &old, name, RenameFlags::EXCHANGE) {
                Ok(true) => {}
                Ok(false) => return Ok(()),
                Err(e) => {
                    let _ = clear(&old);
                    return Err(e);
                }
            }
            if !self.expected(&e.path, &old, &p)? {
                rename(&dir, &old, name, RenameFlags::EXCHANGE)?;
                let _ = clear(&old);
                bail!("it changed in the meantime");
            }
            Ok(clear(&old)?)
        })();
        let _ = clear(&new);
        done
    }

    fn leave(&self, dir: &Path) -> Result<()> {
        if !self.real.node(dir)?.is_dir() {
            return Ok(());
        }
        match self.root.remove_dir(dir) {
            Ok(()) | Err(Errno::NOTEMPTY | Errno::EXIST | Errno::NOENT) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    fn enter(&self, dir: &Path, mode: u32) -> Result<()> {
        if self.real.node(dir)?.is_dir() {
            return Ok(());
        }
        self.root.make(dir, mode)
    }

    /// Remove what a crash left next to the files.
    fn sweep(&self) -> Result<()> {
        for (n, e) in self.manifest.entries.iter().enumerate() {
            let Ok((dir, name)) = self.root.parent(&e.path) else {
                continue;
            };
            let _ = unlinkat(&dir, self.name(n, "new"), AtFlags::empty());
            let old = self.name(n, "old");
            let kept = print(&self.real.node(&e.path.with_file_name(&old))?);
            let ours = |p: &Print| p.matches(&e.before.print) || p.matches(&e.after.print);
            if ours(&kept) {
                let _ = unlinkat(&dir, old.as_str(), AtFlags::empty());
            } else if kept != Print::Missing {
                // The user saved it in the very moment we replaced it.
                let now = print(&self.real.node(&e.path)?);
                if ours(&now) || now == Print::Missing {
                    rename(&dir, &old, name, RenameFlags::empty())?;
                }
            }
        }
        Ok(())
    }
}

/// Some file systems know no flags. There the look just before has to do, and the answer is false.
fn rename<P: Arg + Copy, Q: Arg + Copy>(
    dir: &OwnedFd,
    from: P,
    to: Q,
    flags: RenameFlags,
) -> Result<bool> {
    match renameat_with(dir, from, dir, to, flags) {
        Err(Errno::EXIST | Errno::NOENT) => bail!("it changed in the meantime"),
        Err(Errno::INVAL | Errno::NOSYS | Errno::NOTSUP) => {
            renameat(dir, from, dir, to)?;
            Ok(false)
        }
        other => Ok(other.map(|_| true)?),
    }
}

fn write(dir: &OwnedFd, name: &str, side: &Side) -> Result<()> {
    let source = side.source.as_ref().context("its copy is missing")?;
    match &side.print {
        Print::Link(_) => symlinkat(fsx::read_link(source)?, dir, name)?,
        Print::File { mode, .. } => {
            let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
            let mut file = File::from(openat(dir, name, flags, Mode::from(0o600))?);
            io::copy(&mut fsx::open(source)?, &mut file)?;
            fchmod(&file, Mode::from(*mode))?;
            // On the disk before it takes the name of the old one, or a power cut could leave an empty file there.
            file.sync_data()?;
        }
        _ => bail!("not a file"),
    }
    Ok(())
}

/// The project folder. The kernel itself refuses to leave it or to pass through a symlink.
struct Root(OwnedFd);

impl Root {
    fn parent<'a>(&self, rel: &'a Path) -> rustix::io::Result<(OwnedFd, &'a OsStr)> {
        let name = rel.file_name().ok_or(Errno::INVAL)?;
        let parent = match rel.parent() {
            Some(p) if p != Path::new("") => p,
            _ => Path::new("."),
        };
        let fd = openat2(
            &self.0,
            parent,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
        )?;
        Ok((fd, name))
    }

    fn remove_dir(&self, rel: &Path) -> rustix::io::Result<()> {
        let (dir, name) = self.parent(rel)?;
        unlinkat(&dir, name, AtFlags::REMOVEDIR)
    }

    fn make(&self, rel: &Path, mode: u32) -> Result<()> {
        let (dir, name) = self.parent(rel)?;
        match mkdirat(&dir, name, Mode::from(0o700)) {
            Ok(()) => {}
            Err(Errno::EXIST) => return Ok(()),
            Err(e) => return Err(e.into()),
        }
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        // We are about to put files in it, so we need to be able to.
        fchmod(
            openat(&dir, name, flags, Mode::empty())?,
            Mode::from(mode | 0o700),
        )?;
        Ok(())
    }
}
