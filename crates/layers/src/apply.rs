//! Copies a layer's files into the real project, and back out again.

use crate::{
    fsx::{self, Print, print},
    view::{Node, View},
};
use anyhow::{Context, Result, bail, ensure};
use rustix::{
    fs::{
        AtFlags, Mode, OFlags, ResolveFlags, fchmod, mkdirat, openat, openat2, renameat, symlinkat,
        unlinkat,
    },
    io::Errno,
};
use rw_core::ApplyPlan;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs::{self, File},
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
    fn is_file(&self) -> bool {
        matches!(self.print, Print::File { .. } | Print::Link(_))
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Entry {
    pub path: PathBuf,
    pub before: Side,
    pub after: Side,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum State {
    /// Written before the first change, so an interrupted apply leaves a trace.
    Started,
    Applied,
    Undone,
}

/// Everything needed to go either way.
#[derive(Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub state: State,
    pub entries: Vec<Entry>,
    /// Folders to create, and folders that go once empty, with their modes.
    pub make: BTreeMap<PathBuf, u32>,
    pub gone: BTreeMap<PathBuf, u32>,
}

#[derive(Default)]
pub struct Planned {
    pub plan: ApplyPlan,
    pub entries: Vec<Entry>,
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
    fn ids(&self) -> Result<Vec<u32>> {
        let mut ids: Vec<u32> = fs::read_dir(&self.dir)?
            .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
            .collect();
        ids.sort();
        Ok(ids)
    }

    fn manifest(&self, id: u32) -> PathBuf {
        self.dir.join(id.to_string()).join("manifest.json")
    }

    /// What we last put at each path and did not take back.
    pub fn applied(&self) -> Result<BTreeMap<PathBuf, Print>> {
        let mut out = BTreeMap::new();
        for id in self.ids()? {
            let path = self.manifest(id);
            if !path.exists() {
                continue;
            }
            let m: Manifest = fsx::load(&path)?;
            if m.state == State::Applied {
                out.extend(m.entries.into_iter().map(|e| (e.path, e.after.print)));
            }
        }
        Ok(out)
    }

    pub fn apply(&self, planned: Planned, target: &View, real: &View) -> Result<String> {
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
        let mut manifest = Manifest {
            state: State::Started,
            entries: planned.entries,
            make,
            gone,
        };
        for (n, entry) in manifest.entries.iter_mut().enumerate() {
            if let Some(source) = &mut entry.before.source {
                let copy = dir.join(n.to_string());
                fsx::copy(source, &copy)
                    .with_context(|| format!("cannot back up {}", entry.path.display()))?;
                *source = copy;
            }
        }
        fsx::save(&self.manifest(id), &manifest)?;
        self.go(&manifest, real, Way::Forward)?;
        manifest.state = State::Applied;
        fsx::save(&self.manifest(id), &manifest)?;
        Ok(id.to_string())
    }

    pub fn unapply(&self, id: &str, real: &View) -> Result<()> {
        let id: u32 = id.parse().context("no such backup")?;
        let path = self.manifest(id);
        ensure!(path.exists(), "no such backup");
        let mut manifest: Manifest = fsx::load(&path)?;
        ensure!(
            manifest.state != State::Undone,
            "this was already taken back"
        );
        let mut changed = vec![];
        for e in &manifest.entries {
            let now = print(&real.node(&e.path)?);
            // After an interrupted apply some files were never reached.
            let untouched = manifest.state == State::Started && now.matches(&e.before.print);
            if !now.matches(&e.after.print) && !untouched {
                changed.push(e.path.clone());
            }
        }
        ensure!(
            changed.is_empty(),
            "these files changed again since: {}",
            join(&changed)
        );
        self.go(&manifest, real, Way::Back)?;
        manifest.state = State::Undone;
        fsx::save(&path, &manifest)
    }

    /// All or nothing: on an error everything already done is undone.
    fn go(&self, manifest: &Manifest, real: &View, way: Way) -> Result<()> {
        let Err(error) = switch(manifest, real, way, false) else {
            return Ok(());
        };
        let back = match way {
            Way::Forward => Way::Back,
            Way::Back => Way::Forward,
        };
        match switch(manifest, real, back, true) {
            Ok(()) => Err(error.context("nothing was changed")),
            Err(e) => Err(error.context(format!(
                "and putting the files back failed too ({e:#}); the originals are in {}",
                self.dir.display()
            ))),
        }
    }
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
    for e in &planned.entries {
        for dir in e.path.ancestors() {
            if dir == Path::new("") {
                continue;
            }
            let (now, then) = (real.node(dir)?, target.node(dir)?);
            match (now.dirs().first(), then.dirs().first()) {
                (None, Some(d)) if e.after.print != Print::Missing => {
                    make.insert(dir.into(), fs::metadata(d)?.mode() & 0o777);
                }
                (Some(d), None) if !gone.contains_key(dir) => {
                    empties(d, dir, &planned.plan, &mut gone)?;
                }
                _ => {}
            }
        }
    }
    Ok((make, gone))
}

/// `real` and all folders below it. Those that still hold something will simply stay.
fn empties(real: &Path, rel: &Path, plan: &ApplyPlan, out: &mut Folders) -> Result<()> {
    out.insert(rel.into(), fs::metadata(real)?.mode() & 0o777);
    for entry in fs::read_dir(real)? {
        let entry = entry?;
        let rel = rel.join(entry.file_name());
        if entry.file_type()?.is_dir() && !plan.skipped.iter().any(|(p, _)| *p == rel) {
            empties(&entry.path(), &rel, plan, out)?;
        }
    }
    Ok(())
}

/// Move the project to one side of the manifest. Every step is skipped when it is already done, so this also
/// cleans up after a failed run in the other direction (`repair`).
fn switch(m: &Manifest, real: &View, way: Way, repair: bool) -> Result<()> {
    let root = Root(rustix::fs::open(
        &real.project,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let sides = |e: &'_ Entry| match way {
        Way::Forward => (e.before.clone(), e.after.clone()),
        Way::Back => (e.after.clone(), e.before.clone()),
    };
    let (make, gone) = match way {
        Way::Forward => (&m.make, &m.gone),
        Way::Back => (&m.gone, &m.make),
    };
    // Err when somebody else changed the file since we planned.
    let pending = |e: &Entry| -> Result<Option<Side>> {
        let (from, to) = sides(e);
        let now = print(&real.node(&e.path)?);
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
            "{} changed in the meantime",
            e.path.display()
        );
        Ok(Some(to))
    };
    for e in m.entries.iter().rev() {
        if let Some(to) = pending(e)?
            && !to.is_file()
            && real.node(&e.path)?.leaf_ref().is_some()
        {
            root.remove(&e.path, AtFlags::empty())
                .with_context(|| format!("cannot remove {}", e.path.display()))?;
        }
    }
    for dir in gone.keys().rev() {
        match root.remove(dir, AtFlags::REMOVEDIR) {
            Ok(()) | Err(Errno::NOTEMPTY | Errno::EXIST | Errno::NOENT | Errno::NOTDIR) => {}
            Err(e) => return Err(e).with_context(|| format!("cannot remove {}", dir.display())),
        }
    }
    for (dir, mode) in make {
        root.make(dir, *mode)
            .with_context(|| format!("cannot create {}", dir.display()))?;
    }
    for e in &m.entries {
        if let Some(to) = pending(e)?
            && to.is_file()
        {
            root.put(&e.path, &to)
                .with_context(|| format!("cannot write {}", e.path.display()))?;
        }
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

    fn remove(&self, rel: &Path, flags: AtFlags) -> rustix::io::Result<()> {
        let (dir, name) = self.parent(rel)?;
        unlinkat(&dir, name, flags)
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

    fn put(&self, rel: &Path, side: &Side) -> Result<()> {
        let source = side.source.as_ref().context("its copy is missing")?;
        let (dir, name) = self.parent(rel)?;
        let temp = format!(".rewind-{}", std::process::id());
        let clear = || unlinkat(&dir, temp.as_str(), AtFlags::empty());
        let _ = clear();
        let result = (|| -> Result<()> {
            match &side.print {
                Print::Link(_) => symlinkat(source.read_link()?, &dir, temp.as_str())?,
                Print::File { mode, .. } => {
                    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
                    let mut file =
                        File::from(openat(&dir, temp.as_str(), flags, Mode::from(0o600))?);
                    io::copy(&mut fsx::open(source)?, &mut file)?;
                    fchmod(&file, Mode::from(*mode))?;
                }
                _ => bail!("not a file"),
            }
            Ok(renameat(&dir, temp.as_str(), &dir, name)?)
        })();
        if result.is_err() {
            let _ = clear();
        }
        result
    }
}
