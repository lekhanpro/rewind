//! Files as overlay layers above an untouched project, and a sandbox to run commands in them.
//!
//! On disk, below the session's data folder: `layers/<id>/{upper,work,meta.json}`, `merged/` for folded history,
//! `cache/` for downloads and build caches, `backups/<id>` for what an apply replaced.

mod apply;
mod changes;
mod doctor;
mod fsx;
mod merge;
mod process;
mod sandbox;
#[cfg(test)]
mod tests;
mod view;

pub use doctor::{doctor, doctor_in};

use anyhow::{Context, Result, bail, ensure};
use apply::{Backups, Entry, Planned, Side};
use async_trait::async_trait;
use changes::{Pair, Walk};
use fsx::{Print, print};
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
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::mpsc;
use view::{Node, View, clean, is_whiteout, set_opaque, stat};

/// The largest file `read` returns.
const MAX_READ: u64 = 64 << 20;

#[derive(Clone, Debug, Default)]
pub struct Options {
    /// More folders or files that commands may read. Known secrets inside stay hidden.
    pub expose: Vec<PathBuf>,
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
    open: Mutex<HashMap<LayerId, Arc<Open>>>,
    metas: Mutex<HashMap<LayerId, Arc<Meta>>>,
    applying: Mutex<()>,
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
}

struct Open {
    /// One command or write at a time: the kernel does not allow changes to a mounted upper from outside.
    gate: Arc<tokio::sync::Mutex<()>>,
    touched: Mutex<Touched>,
}

#[derive(Default)]
struct Touched {
    first: BTreeMap<PathBuf, Print>,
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
        let sandbox = Sandbox::new(&project, &data, &opts.expose, &home, &vars)?;
        let file = File::create(data.join("lock"))?;
        let lock = flock(&file, FlockOperation::NonBlockingLockExclusive)
            .is_ok()
            .then_some(file);
        let inner = Inner {
            project,
            given,
            data,
            sandbox,
            open: Mutex::default(),
            metas: Mutex::default(),
            applying: Mutex::default(),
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

    /// Layers that were never committed belong to a run that failed or was cut off.
    fn clean_up(&self) -> Result<()> {
        for id in self.on_disk()? {
            if !self.meta(id).is_ok_and(|m| m.committed) {
                fsx::remove(&self.dir(id))?;
                lock(&self.metas).remove(&id);
            }
        }
        for entry in fs::read_dir(self.data.join("merged"))? {
            let path = entry?.path();
            if path.to_string_lossy().contains("/merged/new-") {
                fsx::remove(&path)?;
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

    fn lowers(&self, meta: &Meta) -> Vec<PathBuf> {
        meta.stack.iter().map(|s| self.data.join(s)).collect()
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
        for parent in parents {
            ensure!(
                self.meta(*parent)?.committed,
                "layer {parent} is not committed yet"
            );
        }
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
            stack: merge::stack(&self.data, parents)?,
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
        let real = self.real();
        let (view, before) = (self.view(id)?, self.before(id)?);
        for pair in Walk::run(&view, &before, &view.roots[..1])?.pairs {
            if touched.first.contains_key(&pair.rel) || pair.rel.to_str().is_none() {
                continue;
            }
            let node = real.node(&pair.rel)?;
            // Nobody can tell which version the command saw if it was edited meanwhile.
            let raced = node.leaf_ref().is_some_and(|s| {
                UNIX_EPOCH + Duration::new(s.meta.ctime().max(0) as u64, s.meta.ctime_nsec() as u32)
                    > since
            });
            let seen = if raced { Print::Unknown } else { print(&node) };
            touched.first.insert(pair.rel, seen);
        }
        touched.since = None;
        Ok(())
    }

    fn read(&self, id: LayerId, path: &str) -> Result<Option<Vec<u8>>> {
        let view = self.view(id)?;
        let rel = view.resolve(&clean(path, &self.project, &self.given)?)?;
        match view.node(&rel)? {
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
        let seen = print(&self.real().node(&rel)?);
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
        let mode = match view.node(rel)? {
            Node::Leaf(_) => bail!("{} is not a folder", rel.display()),
            Node::Dir(dirs) => Some(fs::metadata(&dirs[0])?.mode() & 0o7777),
            Node::Missing => None,
        };
        fs::create_dir(&path)?;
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

    fn diff(&self, id: LayerId, whole: bool) -> Result<String> {
        let view = self.view(id)?;
        let (before, touched) = if whole {
            (self.real(), &view.roots[..view.roots.len() - 1])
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
        let (view, real) = (self.view(id)?, self.real());
        let walk = Walk::run(&view, &real, &view.roots[..view.roots.len() - 1])?;
        let mut out = Planned::default();
        out.plan.skipped = walk.skipped;
        for pair in walk.pairs {
            if !pair.changed() {
                continue;
            }
            let mut skip = |why: &str| {
                let path = pair.rel.to_string_lossy().into_owned();
                out.plan.skipped.push((path.into(), why.into()));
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
            let first = chain.iter().find_map(|m| m.first.get(&pair.rel));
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
        let _one = lock(&self.applying);
        self.backups()
            .apply(self.plan(id)?, &self.view(id)?, &self.real())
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
        let dir = self.inner.dir(layer);
        let lowers = self.inner.lowers(&*self.inner.meta(layer)?);
        let mount = Mount {
            lowers: &lowers,
            upper: &dir.join("upper"),
            work: &dir.join("work"),
        };
        let (args, fetching) = self.inner.sandbox.args(mount, cmd.network, &cmd.command);
        lock(&open.touched).since.get_or_insert(SystemTime::now());
        let result = process::run(args, cmd.timeout_secs, out, cancel).await;
        // The kernel leaves a folder nobody may enter, which would stop a plain `rm -r` of the data folder.
        let _ = fsx::chmod(&dir.join("work/work"), 0o700);
        if fetching.is_some() {
            self.inner.sandbox.unlock_caches();
        }
        let seen = open.clone();
        // This can fail on a folder the command locked. Commit repairs that and looks again.
        let _ = self.blocking(move |i| i.look(layer, &seen)).await;
        result
    }

    async fn read(&self, layer: LayerId, path: &str) -> Result<Option<Vec<u8>>> {
        let path = path.to_string();
        self.blocking(move |i| i.read(layer, &path)).await
    }

    async fn write(&self, layer: LayerId, path: &str, data: &[u8]) -> Result<()> {
        let open = self.inner.opened(layer)?;
        // The guard moves along, so that it holds even if the caller stops waiting.
        let gate = open.gate.clone().lock_owned().await;
        let open = self.inner.opened(layer)?;
        let (path, data) = (path.to_string(), data.to_vec());
        self.blocking(move |i| {
            let _gate = gate;
            i.write(layer, &open, &path, &data)
        })
        .await
    }

    async fn commit(&self, layer: LayerId) -> Result<Vec<Change>> {
        let open = self.inner.opened(layer)?;
        let gate = open.gate.clone().lock_owned().await;
        let open = self.inner.opened(layer)?;
        self.blocking(move |i| {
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
        self.blocking(move |i| i.diff(layer, whole)).await
    }

    /// Files in conflict are listed in `changes` as well.
    async fn plan_apply(&self, layer: LayerId) -> Result<ApplyPlan> {
        self.blocking(move |i| Ok(i.plan(layer)?.plan)).await
    }

    async fn apply(&self, layer: LayerId) -> Result<String> {
        self.blocking(move |i| i.apply(layer)).await
    }

    async fn unapply(&self, id: &str) -> Result<()> {
        let id = id.to_string();
        self.blocking(move |i| {
            let _one = lock(&i.applying);
            i.backups().unapply(&id, &i.real())
        })
        .await
    }
}
