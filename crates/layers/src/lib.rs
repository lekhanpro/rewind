//! Files as overlay layers above an untouched project, and a sandbox to run commands in them.
//!
//! On disk, below the session's data folder: `layers/<id>/{upper,work,meta.json}`, `merged/` for folded history,
//! `layers/<id>/cache` for downloads and build caches, `backups/<id>` for what an apply replaced, `original/` for how
//! the project was where an apply has changed it since.

mod apply;
mod changes;
mod confine;
mod doctor;
mod fsx;
mod index;
mod limits;
mod merge;
mod original;
mod process;
mod sandbox;
#[cfg(test)]
mod tests;
mod view;

pub use doctor::{doctor, doctor_in};
pub use limits::Limits;

use anyhow::{Context, Result, bail, ensure};
use apply::{Backups, Entry, Planned, Side};
use async_trait::async_trait;
use changes::{Pair, Walk};
use confine::Confine;
use fsx::{Print, print};
use index::Index;
use original::Original;
use process::Launch;
use rustix::fs::{FlockOperation, flock};
use rw_core::{ApplyPlan, CancellationToken, Change, Exec, ExecResult, Files, LayerId, Stream};
use sandbox::{Mount, Sandbox};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    env,
    ffi::OsString,
    fs::{self, File},
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock, mpsc};
use view::{Node, View, clean, copied_up, is_whiteout, set_merged, set_opaque, stat};

/// The largest file `read` returns.
const MAX_READ: u64 = 64 << 20;
/// How long an apply waits for commands that are running.
const PATIENCE: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, Default)]
pub struct Options {
    /// More folders or files that commands may read. Known secrets inside stay hidden.
    pub expose: Vec<PathBuf>,
    /// What one command may use.
    pub limits: Limits,
}

#[derive(Clone)]
pub struct Layers {
    inner: Arc<Inner>,
}

struct Inner {
    project: PathBuf,
    /// The project as the caller spelled it; the model may use that spelling too.
    given: PathBuf,
    data: PathBuf,
    sandbox: Sandbox,
    limits: Limits,
    original: Original,
    open: Mutex<HashMap<LayerId, Arc<Open>>>,
    metas: Mutex<HashMap<LayerId, Arc<Meta>>>,
    /// Held for writing while the project changes. The kernel does not allow that below a mounted overlay, and a
    /// command could see a mix of old and new files.
    steady: Arc<RwLock<()>>,
    /// Only the process that holds this may clean up.
    lock: Option<File>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Meta {
    parents: Vec<LayerId>,
    /// Folders to mount above the project and below this layer, lowest first, relative to the data folder.
    stack: Vec<String>,
    committed: bool,
    changes: Vec<Change>,
    /// The real file at each path when this layer first touched it.
    first: BTreeMap<PathBuf, Print>,
    /// The real file at each path when this layer last read it.
    #[serde(default)]
    reads: BTreeMap<PathBuf, Print>,
    /// Like `stack`, for each cache of the sandbox.
    #[serde(default)]
    caches: BTreeMap<String, Vec<String>>,
    /// The caches this layer added something to.
    #[serde(default)]
    cached: Vec<String>,
}

struct Open {
    /// One command or write at a time: the kernel does not allow changes to a mounted upper from outside.
    gate: Arc<tokio::sync::Mutex<()>>,
    touched: Mutex<Touched>,
}

#[derive(Default)]
struct Touched {
    first: BTreeMap<PathBuf, Print>,
    reads: BTreeMap<PathBuf, Print>,
    /// Hash of what `write` last put at each path.
    writes: HashMap<PathBuf, String>,
    /// Start of the first command whose changes have not been looked at.
    since: Option<SystemTime>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Layers {
    /// `data` belongs to one session. It must be on a local disk and outside the project.
    pub fn open(project: &Path, data: &Path, opts: Options) -> Result<Layers> {
        let home = env::home_dir().filter(|h| h.is_absolute() && h != Path::new("/"));
        let home = home.unwrap_or("/home/user".into());
        Self::open_as(project, data, opts, &home, env::vars_os().collect())
    }

    fn open_as(
        project: &Path,
        data: &Path,
        opts: Options,
        home: &Path,
        vars: Vec<(OsString, OsString)>,
    ) -> Result<Layers> {
        let given = std::path::absolute(project)?;
        let project = project
            .canonicalize()
            .with_context(|| format!("cannot open {}", project.display()))?;
        ensure!(project.is_dir(), "{} is not a folder", project.display());
        // Checked before anything is created, so a bad choice does not litter the project.
        let planned = std::path::absolute(data)?;
        ensure!(
            !planned.starts_with(&project),
            "the session data must not lie inside the project"
        );
        for dir in ["layers", "merged", "cache", "backups"] {
            fs::create_dir_all(data.join(dir))
                .with_context(|| format!("cannot create {}", data.display()))?;
        }
        let data = data.canonicalize()?;
        let home = home.canonicalize().unwrap_or_else(|_| home.into());
        let sandbox = Sandbox::new(
            &project,
            &data,
            &opts.expose,
            opts.limits.memory,
            &home,
            &vars,
        )?;
        let file = File::create(data.join("lock"))?;
        let lock = flock(&file, FlockOperation::NonBlockingLockExclusive)
            .is_ok()
            .then_some(file);
        let original = Original {
            dir: data.join("original"),
            project: project.clone(),
            temp: data.join("original.new"),
        };
        original.create()?;
        let inner = Inner {
            project,
            given,
            data,
            sandbox,
            limits: opts.limits,
            original,
            open: Mutex::default(),
            metas: Mutex::default(),
            steady: Arc::default(),
            lock,
        };
        if inner.lock.is_some() {
            inner.clean_up()?;
        }
        Ok(Layers {
            inner: Arc::new(inner),
        })
    }

    /// One more than any layer on disk. Useful after a crash, when a layer may exist that no step mentions.
    pub fn next_layer(&self) -> Result<LayerId> {
        Ok(self.inner.on_disk()?.into_iter().max().map_or(1, |n| n + 1))
    }

    /// Applies that never came to an end because the program or the machine stopped, with the number of files each is
    /// about. The project may hold a mix, and no other apply is possible until each has gone through `restore`.
    pub async fn interrupted(&self) -> Result<Vec<(String, u32)>> {
        self.blocking(|i| i.backups().interrupted()).await
    }

    /// Put back the files of an interrupted apply. Those that were edited since stay as they are. Can be repeated when
    /// it fails.
    pub async fn restore(&self, id: &str) -> Result<()> {
        let (id, still) = (id.to_string(), self.inner.still().await?);
        self.blocking(move |i| {
            let _still = still;
            i.backups().restore(&id, &i.real())
        })
        .await
    }

    /// Like `blocking`, for work that must not see the project change.
    async fn steady<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Inner) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let guard: OwnedRwLockReadGuard<()> = self.inner.steady.clone().read_owned().await;
        self.blocking(move |i| {
            let _guard = guard;
            f(i)
        })
        .await
    }

    async fn blocking<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Inner) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || f(&inner)).await?
    }
}

impl Inner {
    fn dir(&self, id: LayerId) -> PathBuf {
        self.data.join("layers").join(id.to_string())
    }

    fn on_disk(&self) -> Result<Vec<LayerId>> {
        Ok(fs::read_dir(self.data.join("layers"))?
            .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
            .collect())
    }

    /// Wait until nothing else is going on, and keep it that way.
    async fn still(&self) -> Result<OwnedRwLockWriteGuard<()>> {
        let start = Instant::now();
        loop {
            // Not `write_owned`: while that waits, it would hold up everything else.
            if let Ok(guard) = self.steady.clone().try_write_owned() {
                return Ok(guard);
            }
            ensure!(
                start.elapsed() < PATIENCE,
                "a command is still running in this session; wait for it or stop it first"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Layers that were never committed belong to a run that failed or was cut off. What cannot be removed only takes
    /// space, so that is no reason to refuse the session.
    fn clean_up(&self) -> Result<()> {
        for id in self.on_disk()? {
            if !self.meta(id).is_ok_and(|m| m.committed) {
                let _ = fsx::remove(&self.dir(id));
                lock(&self.metas).remove(&id);
            }
        }
        for entry in fs::read_dir(self.data.join("merged"))? {
            let path = entry?.path();
            if path.to_string_lossy().contains("/merged/new-") {
                let _ = fsx::remove(&path);
            }
        }
        Ok(())
    }

    fn meta(&self, id: LayerId) -> Result<Arc<Meta>> {
        if let Some(m) = lock(&self.metas).get(&id) {
            return Ok(m.clone());
        }
        let meta: Arc<Meta> = Arc::new(
            fsx::load(&self.dir(id).join("meta.json")).with_context(|| format!("no layer {id}"))?,
        );
        lock(&self.metas).insert(id, meta.clone());
        Ok(meta)
    }

    fn opened(&self, id: LayerId) -> Result<Arc<Open>> {
        lock(&self.open)
            .get(&id)
            .cloned()
            .with_context(|| format!("layer {id} is not open"))
    }

    /// What lies between the project and the layer, lowest first.
    fn lowers(&self, meta: &Meta) -> Vec<PathBuf> {
        let mut out = vec![self.original.dir.clone()];
        out.extend(meta.stack.iter().map(|s| self.data.join(s)));
        out
    }

    /// The project as it is on disk, below its originals. This is the bottom of every step.
    fn base(&self) -> View {
        View {
            roots: vec![self.original.dir.clone(), self.project.clone()],
            project: self.project.clone(),
        }
    }

    fn mount(&self, id: LayerId, meta: &Meta) -> Mount {
        Mount {
            lowers: self.lowers(meta),
            upper: self.dir(id).join("upper"),
            work: self.dir(id).join("work"),
        }
    }

    /// The caches of a layer, in the order of the sandbox, with their folders.
    fn cache_mounts(&self, id: LayerId, meta: &Meta) -> Result<Vec<Mount>> {
        let mut out = vec![];
        for cache in &self.sandbox.caches {
            let own = self.dir(id).join("cache").join(&cache.name);
            let stack = meta.caches.get(&cache.name).into_iter().flatten();
            let mount = Mount {
                lowers: stack.map(|s| self.data.join(s)).collect(),
                upper: own.join("upper"),
                work: own.join("work"),
            };
            fs::create_dir_all(&mount.upper)?;
            fs::create_dir_all(&mount.work)?;
            out.push(mount);
        }
        Ok(out)
    }

    fn real(&self) -> View {
        View {
            roots: vec![self.project.clone()],
            project: self.project.clone(),
        }
    }

    /// What was there before the layer.
    fn before(&self, id: LayerId) -> Result<View> {
        let mut roots = self.lowers(&*self.meta(id)?);
        roots.reverse();
        roots.push(self.project.clone());
        Ok(View {
            roots,
            project: self.project.clone(),
        })
    }

    fn view(&self, id: LayerId) -> Result<View> {
        let mut view = self.before(id)?;
        view.roots.insert(0, self.dir(id).join("upper"));
        Ok(view)
    }

    fn begin(&self, id: LayerId, parents: &[LayerId]) -> Result<()> {
        let mut caches: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for parent in parents {
            let meta = self.meta(*parent)?;
            ensure!(meta.committed, "layer {parent} is not committed yet");
            for name in &meta.cached {
                let dir = format!("layers/{parent}/cache/{name}/upper");
                caches.entry(name.clone()).or_default().push(dir);
            }
        }
        for stack in caches.values_mut() {
            *stack = merge::stack(&self.data, stack)?;
        }
        let uppers: Vec<String> = parents.iter().copied().map(merge::upper).collect();
        let dir = self.dir(id);
        if dir.exists() {
            let leftover = self.lock.is_some()
                && !lock(&self.open).contains_key(&id)
                && !self.meta(id).is_ok_and(|m| m.committed);
            ensure!(leftover, "layer {id} exists already");
            fsx::remove(&dir)?;
        }
        let meta = Meta {
            parents: parents.into(),
            stack: merge::stack(&self.data, &uppers)?,
            caches,
            ..Meta::default()
        };
        fs::create_dir(&dir)?;
        // The upper folder becomes the project folder, so give it the same mode.
        fs::create_dir(dir.join("upper"))?;
        fsx::chmod(
            &dir.join("upper"),
            fs::metadata(&self.project)?.mode() & 0o777 | 0o700,
        )?;
        fs::create_dir(dir.join("work"))?;
        fsx::save(&dir.join("meta.json"), &meta)?;
        lock(&self.metas).insert(id, Arc::new(meta));
        let open = Open {
            gate: Arc::default(),
            touched: Mutex::default(),
        };
        lock(&self.open).insert(id, Arc::new(open));
        Ok(())
    }

    /// Remember how the real files looked that commands touched for the first time.
    fn look(&self, id: LayerId, open: &Open) -> Result<()> {
        let mut touched = lock(&open.touched);
        let Some(since) = touched.since else {
            return Ok(());
        };
        let base = self.base();
        let (view, before) = (self.view(id)?, self.before(id)?);
        let later = |m: &fs::Metadata| {
            UNIX_EPOCH + Duration::new(m.ctime().max(0) as u64, m.ctime_nsec() as u32) > since
        };
        let pairs = Walk::run(&view, &before, &view.roots[..1])?.pairs;
        let moved = pairs.iter().any(|p| p.new.is_none());
        let mut index = None;
        for pair in pairs {
            if touched.first.contains_key(&pair.rel) || pair.rel.to_str().is_none() {
                continue;
            }
            let node = base.node(&pair.rel)?;
            // Nobody can tell which version the command saw if it was edited meanwhile.
            let raced = match &node {
                Node::Leaf(s) => s.path.starts_with(&self.project) && later(&s.meta),
                // Gone, and something was removed or added around there. It only matters if the file was there when
                // the command began. Either git knows it, or the kernel copied it from below. That mark also moves
                // along with a file, so it says nothing when files were moved.
                Node::Missing => {
                    let copied = || {
                        let new = pair.new.as_ref().filter(|_| !moved && pair.old.is_none());
                        new.is_some_and(|n| copied_up(&n.path))
                    };
                    !self.original.covers(&pair.rel)?
                        && self.around(&pair.rel)?.is_some_and(|m| later(&m))
                        && (copied()
                            || index
                                .get_or_insert_with(|| Index::load(&self.project))
                                .has(&pair.rel))
                }
                Node::Dir(_) => false,
            };
            let seen = if raced { Print::Unknown } else { print(&node) };
            touched.first.insert(pair.rel, seen);
        }
        touched.since = None;
        Ok(())
    }

    /// The folder of the project that `rel` is in, or would be in.
    fn around(&self, rel: &Path) -> Result<Option<fs::Metadata>> {
        for dir in rel.ancestors().skip(1) {
            if let Some(path) = self.real().node(dir)?.dirs().first() {
                return stat(path);
            }
        }
        Ok(None)
    }

    fn read(&self, id: LayerId, path: &str) -> Result<Option<Vec<u8>>> {
        let view = self.view(id)?;
        let rel = view.resolve(&clean(path, &self.project, &self.given)?)?;
        let node = view.node(&rel)?;
        let ours = node.leaf_ref().is_some_and(|s| {
            !s.path.starts_with(&self.project) && !s.path.starts_with(&self.original.dir)
        });
        let mode = node.leaf_ref().map_or(0, fsx::mode);
        let data = self.load(path, node)?;
        // If the agent goes on to write the file, this is the version it had in mind.
        if let Some(open) = lock(&self.open).get(&id)
            && let Some(data) = data.as_ref().filter(|_| !ours && rel.to_str().is_some())
        {
            let hash = fsx::hash(data);
            lock(&open.touched)
                .reads
                .insert(rel, Print::File { hash, mode });
        }
        Ok(data)
    }

    fn load(&self, path: &str, node: Node) -> Result<Option<Vec<u8>>> {
        match node {
            Node::Missing => Ok(None),
            Node::Dir(_) => bail!("{path} is a folder"),
            Node::Leaf(src) => {
                ensure!(src.meta.len() <= MAX_READ, "{path} is too large to read");
                let mut data = vec![];
                fsx::open(&src.path)?
                    .take(MAX_READ)
                    .read_to_end(&mut data)?;
                Ok(Some(data))
            }
        }
    }

    fn write(&self, id: LayerId, open: &Open, path: &str, data: &[u8]) -> Result<()> {
        let view = self.view(id)?;
        let rel = view.resolve(&clean(path, &self.project, &self.given)?)?;
        ensure!(rel != Path::new(""), "{path} is a folder");
        let old_mode = match view.node(&rel)? {
            Node::Missing => None,
            Node::Dir(_) => bail!("{path} is a folder"),
            Node::Leaf(src) => {
                ensure!(src.meta.is_file(), "{path} is not a plain file");
                Some(fsx::mode(&src))
            }
        };
        ensure!(
            rel.to_str().is_some(),
            "{path} leads to a name that is not valid UTF-8"
        );
        let mut read = lock(&open.touched).reads.get(&rel).cloned();
        for parent in self.meta(id)?.parents.iter().rev() {
            if read.is_none() {
                read = self.meta(*parent)?.reads.get(&rel).cloned();
            }
        }
        let seen = match read {
            Some(print) => print,
            None => print(&self.base().node(&rel)?),
        };
        let upper = &view.roots[0];
        let mut parents: Vec<_> = rel.ancestors().skip(1).collect();
        parents.pop();
        for dir in parents.into_iter().rev() {
            self.make_dir(&view, upper, dir)?;
        }
        let temp = self.dir(id).join("new");
        fsx::remove(&temp)?;
        fs::write(&temp, data)?;
        if let Some(mode) = old_mode {
            fsx::chmod(&temp, mode)?;
        }
        fs::rename(&temp, upper.join(&rel)).with_context(|| format!("cannot write {path}"))?;
        let mut touched = lock(&open.touched);
        touched.writes.insert(rel.clone(), fsx::hash(data));
        touched.first.entry(rel).or_insert(seen);
        Ok(())
    }

    /// Make sure `rel` is a folder in `upper`, as the kernel would when something in it changes.
    fn make_dir(&self, view: &View, upper: &Path, rel: &Path) -> Result<()> {
        let path = upper.join(rel);
        let mut hides = false;
        if let Some(meta) = stat(&path)? {
            if meta.is_dir() {
                return Ok(());
            }
            ensure!(
                is_whiteout(&path, &meta),
                "{} is not a folder",
                rel.display()
            );
            fsx::remove(&path)?;
            hides = true;
        }
        // With the whiteout gone, what it hid would show here.
        let below = if hides {
            Node::Missing
        } else {
            view.node(rel)?
        };
        let mode = match below {
            Node::Leaf(_) => bail!("{} is not a folder", rel.display()),
            Node::Dir(dirs) => Some(fs::metadata(&dirs[0])?.mode() & 0o7777),
            Node::Missing => None,
        };
        fs::create_dir(&path)?;
        set_merged(&path)?;
        if hides {
            set_opaque(&path)?;
        }
        if let Some(mode) = mode {
            fsx::chmod(&path, mode)?;
        }
        Ok(())
    }

    fn commit(&self, id: LayerId, open: &Open) -> Result<Vec<Change>> {
        fsx::make_readable(&self.dir(id).join("upper"))?;
        self.look(id, open)?;
        let (view, before) = (self.view(id)?, self.before(id)?);
        let mut meta = (*self.meta(id)?).clone();
        {
            let touched = lock(&open.touched);
            for pair in Walk::run(&view, &before, &view.roots[..1])?.pairs {
                if pair.changed() {
                    let by_shell = !wrote(&touched, &pair);
                    meta.changes.push(pair.describe(by_shell));
                }
            }
            meta.first = touched.first.clone();
            meta.reads = touched.reads.clone();
        }
        let caches = self.dir(id).join("cache");
        for cache in &self.sandbox.caches {
            let upper = caches.join(&cache.name).join("upper");
            if fs::read_dir(upper).is_ok_and(|mut d| d.next().is_some()) {
                meta.cached.push(cache.name.clone());
            }
            fsx::remove(&caches.join(&cache.name).join("work"))?;
        }
        meta.committed = true;
        let dir = self.dir(id);
        fsx::save(&dir.join("meta.json"), &meta)?;
        let changes = meta.changes.clone();
        lock(&self.metas).insert(id, Arc::new(meta));
        lock(&self.open).remove(&id);
        fsx::remove(&dir.join("work"))?;
        Ok(changes)
    }

    /// With `whole` the other side is the project as it was, whatever has been applied since.
    fn diff(&self, id: LayerId, whole: bool) -> Result<String> {
        let view = self.view(id)?;
        let (before, touched) = if whole {
            (self.base(), &view.roots[..view.roots.len() - 1])
        } else {
            (self.before(id)?, &view.roots[..1])
        };
        let mut out = String::new();
        for pair in Walk::run(&view, &before, touched)?.pairs {
            if pair.changed() {
                pair.diff(&mut out);
            }
        }
        Ok(out)
    }

    fn backups(&self) -> Backups {
        Backups {
            dir: self.data.join("backups"),
        }
    }

    fn plan(&self, id: LayerId) -> Result<Planned> {
        let meta = self.meta(id)?;
        ensure!(meta.committed, "layer {id} is not committed yet");
        let mut chain = vec![];
        for parent in &meta.parents {
            chain.push(self.meta(*parent)?);
        }
        chain.push(meta);
        let applied = self.backups().applied()?;
        let (view, real, base) = (self.view(id)?, self.real(), self.base());
        let walk = Walk::run(&view, &real, &view.roots[..view.roots.len() - 1])?;
        let mut out = Planned::default();
        // JSON has no way to write other bytes.
        let name = |p: &Path| PathBuf::from(p.to_string_lossy().into_owned());
        for (path, why) in walk.skipped {
            out.plan.skipped.push((name(&path), why));
            out.skipped.push(path);
        }
        for pair in walk.pairs {
            if !pair.changed() {
                continue;
            }
            let mut skip = |why: &str| {
                out.plan.skipped.push((name(&pair.rel), why.into()));
                out.skipped.push(pair.rel.clone());
            };
            if pair.rel.to_str().is_none() {
                skip("the name is not valid UTF-8");
                continue;
            }
            if pair.new.as_ref().is_some_and(|n| n.meta.is_symlink())
                && view.resolve(&pair.rel).is_err()
            {
                skip("a link that leaves the project");
                continue;
            }
            let now = real.node(&pair.rel)?;
            let before = Side::of(&now);
            let after = Side::of(&view.node(&pair.rel)?);
            ensure!(
                after.print != Print::Unknown,
                "cannot read {}",
                pair.rel.display()
            );
            // Where an apply has been, a step that did not touch the file sees the original.
            let original = self.original.covers(&pair.rel)?;
            let original = original.then(|| base.node(&pair.rel)).transpose()?;
            let original = original.as_ref().map(print);
            let first = chain.iter().find_map(|m| m.first.get(&pair.rel));
            let first = first.or(original.as_ref());
            let ours = applied.get(&pair.rel);
            let is = |known: Option<&Print>, p: &Print| known.is_some_and(|k| k.matches(p));
            if !is(ours, &before.print) && !is(first, &before.print) {
                if is(ours.or(first), &after.print) {
                    skip("only you changed it");
                    continue;
                }
                // Nothing recorded and nothing there: nothing to lose.
                if first.is_some() || before.print != Print::Missing {
                    out.plan.conflicts.push(pair.rel.clone());
                }
            }
            let by_shell = chain
                .iter()
                .rev()
                .find_map(|m| m.changes.iter().find(|c| c.path == pair.rel))
                .is_none_or(|c| c.by_shell);
            out.plan.changes.push(pair.describe(by_shell));
            out.entries.push(Entry {
                path: pair.rel,
                before,
                after,
            });
        }
        out.plan.skipped.sort();
        out.plan.conflicts.sort();
        Ok(out)
    }

    fn apply(&self, id: LayerId) -> Result<String> {
        self.backups().apply(
            self.plan(id)?,
            &self.view(id)?,
            &self.real(),
            &self.original,
        )
    }
}

/// Whether the file is still what `write` left there.
fn wrote(touched: &Touched, pair: &Pair) -> bool {
    let (Some(new), Some(hash)) = (&pair.new, touched.writes.get(&pair.rel)) else {
        return false;
    };
    let node = Node::Leaf(view::Src {
        path: new.path.clone(),
        meta: new.meta.clone(),
    });
    matches!(print(&node), Print::File { hash: h, .. } if h == *hash)
}

#[async_trait]
impl Files for Layers {
    async fn begin(&self, layer: LayerId, parents: &[LayerId]) -> Result<()> {
        let parents = parents.to_vec();
        self.blocking(move |i| i.begin(layer, &parents)).await
    }

    /// A `timeout_secs` of 0 means ten minutes. The result has no exit code when `cancel` fired.
    async fn exec(
        &self,
        layer: LayerId,
        cmd: Exec,
        out: mpsc::Sender<(Stream, String)>,
        cancel: CancellationToken,
    ) -> Result<ExecResult> {
        let open = self.inner.opened(layer)?;
        let _gate = tokio::select! {
            g = open.gate.lock() => g,
            _ = cancel.cancelled() => return Ok(ExecResult::default()),
        };
        // It may have been closed while we waited.
        self.inner.opened(layer)?;
        let _steady = self.inner.steady.read().await;
        let meta = self.inner.meta(layer)?;
        let mount = self.inner.mount(layer, &meta);
        let caches = self.inner.cache_mounts(layer, &meta)?;
        let limits = &self.inner.limits;
        let prefix = limits::scope(limits).await.unwrap_or_default();
        let script = limits.script(!prefix.is_empty());
        let sandbox = &self.inner.sandbox;
        let launch = Launch {
            prefix,
            args: sandbox.args(&mount, &caches, cmd.network, &script, &cmd.command),
            confine: Confine::new(cmd.network),
        };
        let mounts = || std::iter::once(&mount).chain(&caches);
        let over = limits::disk(mounts().map(|m| m.upper.clone()).collect(), limits.disk);
        lock(&open.touched).since.get_or_insert(SystemTime::now());
        let result = process::run(launch, over, cmd.timeout_secs, out, cancel).await;
        for m in mounts() {
            // The kernel leaves a folder nobody may enter, which would stop a plain `rm -r` of the data folder.
            let _ = fsx::chmod(&m.work.join("work"), 0o700);
        }
        let seen = open.clone();
        // This can fail on a folder the command locked. Commit repairs that and looks again.
        let _ = self.blocking(move |i| i.look(layer, &seen)).await;
        result
    }

    async fn read(&self, layer: LayerId, path: &str) -> Result<Option<Vec<u8>>> {
        let path = path.to_string();
        self.steady(move |i| i.read(layer, &path)).await
    }

    async fn write(&self, layer: LayerId, path: &str, data: &[u8]) -> Result<()> {
        let open = self.inner.opened(layer)?;
        // The guard moves along, so that it holds even if the caller stops waiting.
        let gate = open.gate.clone().lock_owned().await;
        let open = self.inner.opened(layer)?;
        let (path, data) = (path.to_string(), data.to_vec());
        self.steady(move |i| {
            let _gate = gate;
            i.write(layer, &open, &path, &data)
        })
        .await
    }

    async fn commit(&self, layer: LayerId) -> Result<Vec<Change>> {
        let open = self.inner.opened(layer)?;
        let gate = open.gate.clone().lock_owned().await;
        let open = self.inner.opened(layer)?;
        self.steady(move |i| {
            let _gate = gate;
            i.commit(layer, &open)
        })
        .await
    }

    async fn abandon(&self, layer: LayerId) -> Result<()> {
        let open = self.inner.opened(layer)?;
        let _gate = open.gate.lock().await;
        lock(&self.inner.open).remove(&layer);
        Ok(())
    }

    async fn diff(&self, layer: LayerId, whole: bool) -> Result<String> {
        self.steady(move |i| i.diff(layer, whole)).await
    }

    /// Files in conflict are listed in `changes` as well.
    async fn plan_apply(&self, layer: LayerId) -> Result<ApplyPlan> {
        self.steady(move |i| Ok(i.plan(layer)?.plan)).await
    }

    /// Refused while a command runs anywhere in the session, after a few seconds of waiting.
    async fn apply(&self, layer: LayerId) -> Result<String> {
        let still = self.inner.still().await?;
        self.blocking(move |i| {
            let _still = still;
            i.apply(layer)
        })
        .await
    }

    async fn unapply(&self, id: &str) -> Result<()> {
        let (id, still) = (id.to_string(), self.inner.still().await?);
        self.blocking(move |i| {
            let _still = still;
            i.backups().unapply(&id, &i.real())
        })
        .await
    }
}
