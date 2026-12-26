//! Files as overlay layers above an untouched project, and a sandbox to run commands in them.
//!
//! On disk, below the session's data folder: `layers/<id>/{upper,work,meta.json}`, `merged/` for folded history,
//! `layers/<id>/cache` for what lies outside the project (downloads, build caches, the temporary folder, a repository
//! that is elsewhere), `layers/<id>/yours` for files into which edits of the user came, `base/` for texts to merge
//! later versions with, by their hash, `backups/<id>` for what an apply replaced, `original/` for how the project was
//! where an apply has changed it since, `git/` for indexes, `services/` for programs that stay. Below
//! `rewind/applying` in the user's data there is a note for as long as a session changes its project.

mod apply;
mod changes;
mod commits;
#[cfg(test)]
mod commits_tests;
mod confine;
mod doctor;
mod fsx;
mod gate;
mod git;
mod index;
mod limits;
mod merge;
mod original;
mod outputs;
mod process;
mod repo;
mod sandbox;
mod service;
mod sources;
#[cfg(test)]
mod tests;
mod three;
mod turn;
mod view;
mod yours;

pub use doctor::{doctor, doctor_in};
pub use gate::Dial;
pub use limits::Limits;
pub use service::{Host, Job, Moved, Net, Opened, Service, Stay, Term};
pub use sources::Found;

/// Removes a folder of ours with all that is in it. Links in it are removed and never followed. Copes with folders that
/// nobody may list, such as the kernel leaves behind.
pub fn remove_folder(dir: &std::path::Path) -> anyhow::Result<()> {
    // Links on the way to it are the user's own.
    let place = match (dir.parent(), dir.file_name()) {
        (Some(parent), Some(name)) => parent.canonicalize()?.join(name),
        _ => anyhow::bail!("{} is not a folder", dir.display()),
    };
    anyhow::ensure!(
        place.symlink_metadata()?.is_dir(),
        "{} is not a folder",
        dir.display()
    );
    fsx::remove(&place)
}

use anyhow::{Context, Result, bail, ensure};
use apply::{Backups, Entry, Planned, Side};
use async_trait::async_trait;
use changes::{Pair, Walk};
use confine::Confine;
use fsx::{Print, print};
use gate::Door;
use index::Index;
use original::Original;
use process::Launch;
use rustix::fs::{FlockOperation, flock};
use rw_core::{
    ApplyPlan, Brought, CancellationToken, Change, ChangeKind, CommitPlan, Exec, ExecResult, Files,
    LayerId, Site, Stream, Take,
};
use sandbox::{Mount, Sandbox};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    env,
    ffi::OsString,
    fs::{self, File},
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak, atomic::AtomicU64},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock, mpsc};
use turn::{Turn, Turns};
use view::{Node, View, clean, copied_up, is_whiteout, set_merged, set_opaque, stat};
use yours::Meet;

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
    turns: Turns,
    open: Mutex<HashMap<LayerId, Arc<Open>>>,
    metas: Mutex<HashMap<LayerId, Arc<Meta>>>,
    /// Of real files, so that they are not read again for every layer.
    prints: Mutex<yours::Prints>,
    /// The index for a project that is only a part of its repository, see `Layers::without_the_rest`.
    index: Mutex<Option<Part>>,
    indexing: tokio::sync::Mutex<()>,
    /// What was staged in the indexes seen so far.
    indexes: repo::Indexes,
    /// For git outside of the sandbox.
    env: repo::Env,
    /// Held for writing while the project changes. The kernel does not allow that below a mounted overlay, and a
    /// command could see a mix of old and new files.
    steady: Arc<RwLock<()>>,
    /// Programs that stay. They end before the project changes.
    services: Mutex<Vec<Weak<service::Running>>>,
    /// What the commands of a layer share with programs that stay.
    nets: Mutex<HashMap<LayerId, Weak<Net>>>,
    /// How the hosts that commands may reach are found.
    dial: Mutex<Arc<dyn Dial>>,
    /// Bytes of outputs that are kept, see `outputs`.
    outputs: AtomicU64,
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
    /// Folders this layer made, removed or gave other permissions.
    #[serde(default)]
    folders: BTreeSet<PathBuf>,
    /// The real file at each path when this layer first touched it.
    first: BTreeMap<PathBuf, Print>,
    /// The real file at each path when this layer last read it.
    #[serde(default)]
    reads: BTreeMap<PathBuf, Print>,
    /// The real file at each path whose edits by the user came into this layer when it began.
    #[serde(default)]
    yours: BTreeMap<PathBuf, Print>,
    /// Files with changes of the agent that it read here, as they were at the end.
    #[serde(default)]
    seen: BTreeSet<PathBuf>,
    /// How many applies there were by then.
    #[serde(default)]
    applies: u32,
    /// Like `stack`, for each cache of the sandbox.
    #[serde(default)]
    caches: BTreeMap<String, Vec<String>>,
    /// The caches this layer added something to.
    #[serde(default)]
    cached: Vec<String>,
    /// How the repository was when this layer began.
    #[serde(default)]
    git: Option<repo::Seen>,
    /// It got that state then, and what the layers below know of it no longer counts.
    #[serde(default)]
    git_anew: bool,
}

/// An index of git's that knows which files are not shown.
struct Part {
    /// Of the real index that it was made from: size and times.
    made_from: (u64, i64, i64),
    /// A folder to lie above the repository. None when it could not be made.
    dir: Option<PathBuf>,
}

struct Open {
    /// One command or write at a time: the kernel does not allow changes to a mounted upper from outside.
    gate: Arc<tokio::sync::Mutex<()>>,
    touched: Mutex<Touched>,
    /// A command of this layer has filled the disk. Says how.
    full: Mutex<Option<String>>,
}

#[derive(Default)]
struct Touched {
    first: BTreeMap<PathBuf, Print>,
    reads: BTreeMap<PathBuf, Print>,
    /// Those read that are not as in the project. One that is deleted after that does not count.
    seen: BTreeSet<PathBuf>,
    /// Hash of what `write` last put at each path.
    writes: HashMap<PathBuf, String>,
    /// Start of the first command whose changes have not been looked at.
    since: Option<SystemTime>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn home() -> PathBuf {
    let home = env::home_dir().filter(|h| h.is_absolute() && h != Path::new("/"));
    home.unwrap_or("/home/user".into())
}

impl Layers {
    /// `data` belongs to one session. It must be on a local disk and outside the project.
    pub fn open(project: &Path, data: &Path, opts: Options) -> Result<Layers> {
        Self::open_as(project, data, opts, &home(), env::vars_os().collect())
    }

    /// Whether `open` would refuse this folder because the keys of Rewind are in it. To ask before anything is made.
    pub fn may_open(project: &Path) -> Result<()> {
        let home = home();
        let home = home.canonicalize().unwrap_or(home);
        let config = env::var_os("XDG_CONFIG_HOME");
        sandbox::refuse_own_keys(project, &home, config.as_deref().map(Path::new))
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
        let home = home.canonicalize().unwrap_or_else(|_| home.into());
        let config = vars.iter().find(|(k, _)| k == "XDG_CONFIG_HOME");
        sandbox::refuse_own_keys(&project, &home, config.map(|(_, c)| Path::new(c)))?;
        for dir in ["layers", "merged", "cache", "backups", "base", "services"] {
            fs::create_dir_all(data.join(dir))
                .with_context(|| format!("cannot create {}", data.display()))?;
        }
        let data = data.canonicalize()?;
        // Started in a folder behind a link, the user and the model know it by that path.
        let shell = vars.iter().find(|(k, _)| k == "PWD");
        let shell = shell.map(|(_, v)| PathBuf::from(v)).filter(|p| {
            given == project && p.is_absolute() && p.canonicalize().is_ok_and(|p| p == project)
        });
        let given = shell.unwrap_or(given);
        let sandbox = Sandbox::new(
            &project,
            &data,
            &opts.expose,
            opts.limits.memory,
            &home,
            &vars,
            &given,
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
            turns: Turns::new(&project, &data, &home, &vars),
            project,
            given,
            data,
            sandbox,
            limits: opts.limits,
            original,
            open: Mutex::default(),
            metas: Mutex::default(),
            prints: Mutex::default(),
            index: Mutex::default(),
            indexing: tokio::sync::Mutex::default(),
            indexes: Mutex::default(),
            env: commits::env(&home, &vars),
            steady: Arc::default(),
            services: Mutex::default(),
            nets: Mutex::default(),
            dial: Mutex::new(Arc::new(gate::System)),
            outputs: AtomicU64::new(0),
            lock,
        };
        if inner.lock.is_some() {
            inner.clean_up()?;
            // It is no reason to refuse the session, and is tried again the next time.
            let _ = inner.mend_git();
            let _ = inner.clean_outputs();
        }
        Ok(Layers {
            inner: Arc::new(inner),
        })
    }

    /// Look up names and connect in another way for the hosts that commands may reach. The addresses are still checked.
    pub fn dial_with(&self, dial: Arc<dyn Dial>) {
        *lock(&self.inner.dial) = dial;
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
            let turn = i.turns.take(true)?;
            let done = i.backups().restore(&id, &i.real());
            i.finish(turn, done.and_then(|()| i.restore_git(&id)))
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

    /// In a part of a larger repository the rest is not shown, and git would call every file there deleted. So it gets a
    /// copy of the index in which those are marked as absent on purpose, made by git itself in the sandbox. Without it
    /// git works all the same, with a long list of deletions.
    async fn without_the_rest(&self) {
        let inner = &self.inner;
        let Some((git, part)) = inner
            .sandbox
            .git
            .as_ref()
            .and_then(|g| Some((g, g.part.as_ref()?)))
        else {
            return;
        };
        let _one = inner.indexing.lock().await;
        let Ok(real) = fs::metadata(git.dir.join(&git.index)) else {
            return;
        };
        let made_from = (real.len(), real.mtime(), real.mtime_nsec());
        if lock(&inner.index)
            .as_ref()
            .is_some_and(|i| i.made_from == made_from)
        {
            return;
        }
        let name = format!("{:x}-{:x}-{:x}", made_from.0, made_from.1, made_from.2);
        let dest = inner.data.join("git").join(name);
        let mut done = dest.join(&git.index).is_file();
        if !done {
            let dir = inner
                .data
                .join("services")
                .join(format!("index-{}", std::process::id()));
            let quoted = part.to_string_lossy().replace('\'', r"'\''");
            // The largest repositories take a few seconds, once for each change of the real index.
            let command = format!(
                "cd \"$(git rev-parse --show-toplevel)\" && git ls-files -z -- ':(top)' \
                 ':(top,exclude,literal){quoted}' | git update-index -z --skip-worktree --stdin"
            );
            let run = async {
                fsx::remove(&dir)?;
                let meta = Meta::default();
                *lock(&inner.index) = None;
                inner.make_upper(&dir)?;
                let (mount, caches) = (inner.mount(&dir, &meta), inner.cache_mounts(&dir, &meta)?);
                let launch = Launch {
                    prefix: vec![],
                    args: inner.sandbox.args(&mount, &caches, false, "", &command),
                    confine: Confine::new(false),
                    nice: false,
                    largest_file: None,
                    net: None,
                };
                let (out, _) = mpsc::channel(1);
                let never = std::future::pending();
                let ran = process::run(launch, never, 30, out, CancellationToken::new()).await?;
                ensure!(ran.code == Some(0), "{}", ran.output);
                let made = dir
                    .join("cache")
                    .join(sandbox::GIT)
                    .join("upper")
                    .join(&git.index);
                let to = dest.join(&git.index);
                fs::create_dir_all(to.parent().unwrap_or(&dest))?;
                Ok(fs::rename(made, to)?)
            };
            done = run.await.is_ok();
            let _ = tokio::task::spawn_blocking(move || fsx::remove(&dir)).await;
        }
        *lock(&inner.index) = Some(Part {
            made_from,
            dir: done.then_some(dest),
        });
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

    /// The time as files get it. It is compared with that of other files, and the clock of this program may not be the
    /// one that they went by.
    fn clock(&self) -> SystemTime {
        let path = self.data.join("clock");
        let ask = || -> Result<SystemTime> {
            File::options().create(true).append(true).open(&path)?;
            fsx::chmod(&path, 0o600)?;
            let meta = fs::metadata(&path)?;
            Ok(UNIX_EPOCH + Duration::new(meta.ctime().max(0) as u64, meta.ctime_nsec() as u32))
        };
        ask().unwrap_or_else(|_| SystemTime::now())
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
                // None can start while we hold this.
                self.end_services().await;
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
        process::end_leftovers(&self.data);
        for id in self.on_disk()? {
            if self.is_leftover(id) {
                let _ = fsx::remove(&self.dir(id));
                lock(&self.metas).remove(&id);
            }
        }
        for entry in fs::read_dir(self.data.join("services"))? {
            let _ = fsx::remove(&entry?.path());
        }
        for entry in fs::read_dir(self.data.join("merged"))? {
            let path = entry?.path();
            if path.to_string_lossy().contains("/merged/new-") {
                let _ = fsx::remove(&path);
            }
        }
        Ok(())
    }

    /// Whether the layer was never committed. One whose note is damaged may belong to a step, so it stays.
    fn is_leftover(&self, id: LayerId) -> bool {
        let dir = self.dir(id);
        match self.meta(id) {
            Ok(meta) => !meta.committed,
            Err(_) if dir.join("meta.json").exists() => false,
            // It was cut off while it was made.
            Err(_) => fs::read_dir(dir.join("upper")).map_or(true, |mut d| d.next().is_none()),
        }
    }

    fn meta(&self, id: LayerId) -> Result<Arc<Meta>> {
        if let Some(m) = lock(&self.metas).get(&id) {
            return Ok(m.clone());
        }
        let dir = self.dir(id);
        ensure!(dir.exists(), "no layer {id}");
        let meta: Arc<Meta> = match fsx::load(&dir.join("meta.json")) {
            Ok(meta) => Arc::new(meta),
            Err(why) => {
                // Whoever stands on it knows what is below it.
                let below = self.on_disk()?.into_iter().find_map(|other| {
                    let meta: Meta = fsx::load(&self.dir(other).join("meta.json")).ok()?;
                    let at = meta.parents.iter().position(|p| *p == id)?;
                    Some(meta.parents[..at].to_vec())
                });
                let below = below.with_context(|| {
                    format!(
                        "the note about the files of this step (layer {id}) is damaged: {why:#}. Say something from this \
                         step and it is written again, or go back to an earlier one"
                    )
                })?;
                return self.mend(id, &below);
            }
        };
        lock(&self.metas).insert(id, meta.clone());
        Ok(meta)
    }

    /// Writes the note of a committed layer again from its files and the layers below it.
    fn mend(&self, id: LayerId, parents: &[LayerId]) -> Result<Arc<Meta>> {
        let dir = self.dir(id);
        let mut meta = self.on_top(parents)?;
        let (view, before) = (self.above(&dir, &meta), self.below(&meta));
        let real = self.real();
        let walk = Walk::run(&view, &before, &view.roots[..1])?;
        let folders = walk.folders.into_iter().map(|f| f.0);
        meta.folders = folders.chain(walk.modes.into_iter().map(|m| m.0)).collect();
        meta.folders.retain(|p| p.to_str().is_some());
        let time = |s: i64, n: i64| (s, n);
        for pair in walk.pairs {
            if pair.changed() {
                meta.changes.push(pair.describe(true));
            }
            if pair.rel.to_str().is_none() {
                continue;
            }
            // What the agent knew of the real file is lost. One that has not changed since the agent wrote is the same.
            let node = real.node(&pair.rel)?;
            let written = pair.new.as_ref().map(|n| {
                let made = time(n.meta.ctime(), n.meta.ctime_nsec());
                made.min(time(n.meta.mtime(), n.meta.mtime_nsec()))
            });
            let seen = match (&node, written) {
                (Node::Leaf(s), Some(at)) if time(s.meta.ctime(), s.meta.ctime_nsec()) <= at => {
                    print(&node)
                }
                (Node::Missing, _) => Print::Missing,
                _ => Print::Unknown,
            };
            self.keep_base(&node, &seen);
            meta.first.insert(pair.rel, seen);
        }
        for cache in &self.sandbox.caches {
            let upper = dir.join("cache").join(&cache.name).join("upper");
            if fs::read_dir(upper).is_ok_and(|mut d| d.next().is_some()) {
                meta.cached.push(cache.name.clone());
            }
        }
        meta.committed = true;
        fsx::save(&dir.join("meta.json"), &meta)?;
        let meta = Arc::new(meta);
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

    /// `dir` is where the changes go: that of a layer or a service.
    fn mount(&self, dir: &Path, meta: &Meta) -> Mount {
        Mount {
            lowers: self.lowers(meta),
            upper: dir.join("upper"),
            work: dir.join("work"),
        }
    }

    /// The caches in the order of the sandbox, with their folders.
    fn cache_mounts(&self, dir: &Path, meta: &Meta) -> Result<Vec<Mount>> {
        let mut out = vec![];
        for cache in &self.sandbox.caches {
            let own = dir.join("cache").join(&cache.name);
            let stack = meta.caches.get(&cache.name).into_iter().flatten();
            let part = lock(&self.index).as_ref().and_then(|i| i.dir.clone());
            let part = part.filter(|_| cache.name == sandbox::GIT);
            let mount = Mount {
                lowers: part
                    .into_iter()
                    .chain(self.git_base().filter(|_| cache.name == sandbox::GIT))
                    .chain(stack.map(|s| self.data.join(s)))
                    .collect(),
                upper: own.join("upper"),
                work: own.join("work"),
            };
            if !mount.upper.is_dir() {
                fs::create_dir_all(&mount.upper)?;
                fsx::chmod(&mount.upper, cache.mode)?;
            }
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
        Ok(self.below(&*self.meta(id)?))
    }

    fn below(&self, meta: &Meta) -> View {
        let mut roots = self.lowers(meta);
        roots.reverse();
        roots.push(self.project.clone());
        View {
            roots,
            project: self.project.clone(),
        }
    }

    /// The files with the changes in `dir` on top.
    fn above(&self, dir: &Path, meta: &Meta) -> View {
        let mut view = self.below(meta);
        view.roots.insert(0, dir.join("upper"));
        view
    }

    fn view(&self, id: LayerId) -> Result<View> {
        let mut view = self.before(id)?;
        view.roots.insert(0, self.dir(id).join("upper"));
        Ok(view)
    }

    /// What to mount for something new on top of `parents`.
    fn on_top(&self, parents: &[LayerId]) -> Result<Meta> {
        let mut caches: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (n, parent) in parents.iter().enumerate() {
            let meta = match self.meta(*parent) {
                Err(_) if self.dir(*parent).join("upper").is_dir() => {
                    self.mend(*parent, &parents[..n])?
                }
                meta => meta?,
            };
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
        Ok(Meta {
            parents: parents.into(),
            stack: merge::stack(&self.data, &uppers)?,
            caches,
            ..Meta::default()
        })
    }

    fn begin(&self, id: LayerId, parents: &[LayerId]) -> Result<()> {
        self.begin_with(id, parents, |i, dir, meta| {
            i.adopt(dir, meta)?;
            // The agent can do without git.
            let _ = i.see_git(dir, meta);
            Ok(())
        })
    }

    /// `fill` puts the first files into the new layer.
    fn begin_with(
        &self,
        id: LayerId,
        parents: &[LayerId],
        fill: impl FnOnce(&Inner, &Path, &mut Meta) -> Result<()>,
    ) -> Result<()> {
        let mut meta = self.on_top(parents)?;
        let dir = self.dir(id);
        if dir.exists() {
            let leftover =
                self.lock.is_some() && !lock(&self.open).contains_key(&id) && self.is_leftover(id);
            ensure!(leftover, "layer {id} exists already");
            fsx::remove(&dir)?;
        }
        let made = || -> Result<()> {
            self.make_upper(&dir)?;
            fill(self, &dir, &mut meta)?;
            fsx::save(&dir.join("meta.json"), &meta)
        };
        if let Err(e) = made() {
            // On a full disk every bit counts.
            let _ = fsx::remove(&dir);
            return Err(e);
        }
        let touched = Touched {
            first: meta.yours.clone(),
            ..Touched::default()
        };
        lock(&self.metas).insert(id, Arc::new(meta));
        let open = Open {
            gate: Arc::default(),
            touched: Mutex::new(touched),
            full: Mutex::default(),
        };
        lock(&self.open).insert(id, Arc::new(open));
        Ok(())
    }

    fn make_upper(&self, dir: &Path) -> Result<()> {
        fs::create_dir(dir)?;
        // The upper folder becomes the project folder, so give it the same mode.
        fs::create_dir(dir.join("upper"))?;
        fsx::chmod(
            &dir.join("upper"),
            fs::metadata(&self.project)?.mode() & 0o777 | 0o700,
        )?;
        Ok(fs::create_dir(dir.join("work"))?)
    }

    /// Remember how the real files looked that commands touched for the first time.
    fn look(&self, id: LayerId, open: &Open) -> Result<()> {
        let mut touched = lock(&open.touched);
        let Some(since) = touched.since else {
            return Ok(());
        };
        let base = self.base();
        let (view, before) = (self.view(id)?, self.before(id)?);
        // One that is later than now was there before somebody set the clock back.
        let now = self.clock();
        let later = |m: &fs::Metadata| {
            let at = UNIX_EPOCH + Duration::new(m.ctime().max(0) as u64, m.ctime_nsec() as u32);
            at > since && at <= now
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
            self.keep_base(&node, &seen);
            touched.first.insert(pair.rel, seen);
        }
        touched.seen.retain(|p| {
            let node = view.node(p);
            node.is_ok_and(|n| n.leaf_ref().is_some())
        });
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
        if let Some(open) = lock(&self.open).get(&id)
            && ours
        {
            lock(&open.touched).seen.insert(rel.clone());
        }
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
        let there = self.base().node(&rel)?;
        let now = print(&there);
        self.keep_base(&there, &now);
        let seen = read.unwrap_or(now);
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
        if let Some(why) = lock(&open.full).clone() {
            bail!("a command of this step filled the disk, so its changes are thrown away ({why})");
        }
        fsx::make_readable(&self.dir(id).join("upper"))?;
        self.look(id, open)?;
        let (view, before) = (self.view(id)?, self.before(id)?);
        let mut meta = (*self.meta(id)?).clone();
        {
            let touched = lock(&open.touched);
            let walk = Walk::run(&view, &before, &view.roots[..1])?;
            let folders = walk.folders.into_iter().map(|f| f.0);
            meta.folders = folders.chain(walk.modes.into_iter().map(|m| m.0)).collect();
            // JSON could not hold them, and they are never applied.
            meta.folders.retain(|p| p.to_str().is_some());
            for mut pair in walk.pairs {
                self.since_own(&self.dir(id), &meta, &mut pair)?;
                if pair.changed() {
                    let by_shell = !wrote(&touched, &pair);
                    meta.changes.push(pair.describe(by_shell));
                }
            }
            meta.first = touched.first.clone();
            meta.reads = touched.reads.clone();
            meta.seen = touched.seen.clone();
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
        let meta = self.meta(id)?;
        let applied = match whole {
            true => self.backups().applied()?,
            false => BTreeMap::new(),
        };
        let chain = if whole { self.chain_of(id)? } else { vec![] };
        let mut out = String::new();
        for mut pair in Walk::run(&view, &before, touched)?.pairs {
            if !whole {
                self.since_own(&self.dir(id), &meta, &mut pair)?;
            } else if pair.changed() && !self.original.covers(&pair.rel)? {
                // Edits of the user that will stay are not something the agent takes away.
                self.with_yours(&chain, &applied, &mut pair)?;
            }
            if pair.changed() {
                pair.diff(&mut out);
            }
        }
        Ok(out)
    }

    fn since_own(&self, dir: &Path, meta: &Meta, pair: &mut Pair) -> Result<()> {
        if let Some(own) = self.own_copy(dir, meta, &pair.rel)? {
            pair.old = Some(own);
        }
        Ok(())
    }

    /// The agent's side as it would be copied.
    fn with_yours(
        &self,
        chain: &yours::Chain,
        applied: &BTreeMap<PathBuf, apply::Applied>,
        pair: &mut Pair,
    ) -> Result<()> {
        let (Some(old), Some(new)) = (&pair.old, &pair.new) else {
            return Ok(());
        };
        let node = |src: &view::Src| {
            let (path, meta) = (src.path.clone(), src.meta.clone());
            Node::Leaf(view::Src { path, meta })
        };
        let (now, after) = (node(old), Side::of(&node(new)));
        let seen = print(&now);
        match self.meet(false, chain, applied, &pair.rel, (&now, &seen), &after)? {
            Meet::Merged(side) => pair.new = side.src()?,
            Meet::Leave(_) => pair.new = now.leaf(),
            Meet::Free | Meet::Conflict => {}
        }
        Ok(())
    }

    /// The notes of the layer and of all it stands on, root first.
    fn chain_of(&self, id: LayerId) -> Result<Vec<(LayerId, Arc<Meta>)>> {
        let meta = self.meta(id)?;
        let mut chain = vec![];
        for parent in &meta.parents {
            chain.push((*parent, self.meta(*parent)?));
        }
        chain.push((id, meta));
        Ok(chain)
    }

    fn backups(&self) -> Backups {
        Backups {
            dir: self.data.join("backups"),
        }
    }

    fn plan(&self, id: LayerId) -> Result<Planned> {
        ensure!(self.meta(id)?.committed, "layer {id} is not committed yet");
        let chain = self.chain_of(id)?;
        let applied = self.backups().applied()?;
        let (view, real) = (self.view(id)?, self.real());
        let walk = Walk::run(&view, &real, &view.roots[..view.roots.len() - 1])?;
        let mut out = Planned {
            layer: id,
            ..Planned::default()
        };
        // JSON has no way to write other bytes.
        let name = |p: &Path| PathBuf::from(p.to_string_lossy().into_owned());
        for (path, why) in walk.skipped {
            out.plan.skipped.push((name(&path), why));
            out.skipped.push(path);
        }
        for (path, theirs, yours) in walk.modes {
            if chain.iter().any(|(_, m)| m.folders.contains(&path)) {
                out.plan.skipped.push((path, permissions(theirs, yours)));
            }
        }
        for mut pair in walk.pairs {
            let skip = |out: &mut Planned, why: &str| {
                out.plan.skipped.push((name(&pair.rel), why.into()));
                out.skipped.push(pair.rel.clone());
            };
            if !pair.changed() {
                if chain.iter().any(|(_, m)| m.yours.contains_key(&pair.rel)) {
                    skip(&mut out, yours::ONLY_YOU);
                }
                continue;
            }
            if pair.rel.to_str().is_none() {
                skip(&mut out, "the name is not valid UTF-8");
                continue;
            }
            if pair.new.as_ref().is_some_and(|n| n.meta.is_symlink())
                && view.resolve(&pair.rel).is_err()
            {
                skip(&mut out, "a link that leaves the project");
                continue;
            }
            let now = real.node(&pair.rel)?;
            let before = Side::of(&now);
            let mut after = Side::of(&view.node(&pair.rel)?);
            ensure!(
                after.print != Print::Unknown,
                "cannot read {}",
                pair.rel.display()
            );
            let mut agent = None;
            match self.meet(
                false,
                &chain,
                &applied,
                &pair.rel,
                (&now, &before.print),
                &after,
            )? {
                Meet::Free => {}
                Meet::Leave(why) => {
                    skip(&mut out, why);
                    continue;
                }
                Meet::Merged(side) => {
                    out.plan
                        .skipped
                        .push((pair.rel.clone(), yours::STAYS.into()));
                    pair.new = side.src()?;
                    agent = Some(std::mem::replace(&mut after, side).print);
                }
                Meet::Conflict => out.plan.conflicts.push(pair.rel.clone()),
            }
            let by_shell = chain
                .iter()
                .rev()
                .find_map(|(_, m)| m.changes.iter().find(|c| c.path == pair.rel))
                .is_some_and(|c| c.by_shell);
            out.plan.changes.push(pair.describe(by_shell));
            let (yours, alone) = self.share(&chain, &pair.rel, &after.print)?;
            let after_print = after.print.clone();
            out.entries.push(Entry {
                path: pair.rel,
                before,
                after,
                mixed: yours || agent.is_some(),
                alone: match &agent {
                    // The agent has put the user's edit into its own version.
                    Some(a) if *a == after_print => None,
                    _ if yours => alone,
                    a => a.clone(),
                },
                agent,
            });
        }
        // Everything above what is listed. Those folders come and go with it.
        let mut busy = BTreeSet::new();
        for entry in &out.entries {
            above(&entry.path, &mut busy);
        }
        // Deepest first, so that of empty folders in each other only the last is listed.
        for (path, new) in walk.folders.into_iter().rev() {
            let (now, then) = (real.node(&path)?, view.node(&path)?);
            let agent = chain.iter().any(|(_, m)| m.folders.contains(&path));
            if let (true, true, Some(dir)) = (new, agent, then.dirs().first()) {
                let mode = fs::metadata(dir)?.mode() & 0o777;
                if mode & 0o700 != 0o700 {
                    let why = permissions(mode, mode | 0o700);
                    out.plan.skipped.push((path.clone(), why));
                }
            }
            // Otherwise it was the user who added or removed it.
            let ours = applied
                .get(&path)
                .is_some_and(|p| p.print.matches(&print(&now)));
            let file = now.leaf_ref().or(then.leaf_ref()).is_some();
            if path.to_str().is_none() {
                let why = "the name is not valid UTF-8".into();
                out.plan.skipped.push((name(&path), why));
                out.skipped.push(path);
                continue;
            }
            if file || busy.contains(&path) || !(agent || ours) {
                continue;
            }
            if let Some(dir) = now.dirs().first()
                && !apply::hollow(dir, &path, &out.skipped)?
            {
                continue;
            }
            let mut shown = path.clone().into_os_string();
            shown.push("/");
            out.plan.changes.push(Change {
                path: shown.into(),
                kind: if new {
                    ChangeKind::Added
                } else {
                    ChangeKind::Deleted
                },
                added: 0,
                removed: 0,
                by_shell: true,
            });
            above(&path, &mut busy);
            out.folders.push((path, new));
        }
        out.plan.changes.sort_by(|a, b| a.path.cmp(&b.path));
        out.plan.skipped.sort();
        out.plan.conflicts.sort();
        Ok(out)
    }

    fn apply(&self, id: LayerId) -> Result<String> {
        let turn = self.turns.take(false)?;
        self.finish(turn, self.apply_files(id))
    }

    fn apply_files(&self, id: LayerId) -> Result<String> {
        let (view, real, plan) = (self.view(id)?, self.real(), self.plan(id)?);
        let after: Vec<_> = plan.entries.iter().map(|e| e.after.clone()).collect();
        let done = self.backups().apply(plan, &view, &real, &self.original)?;
        // The user may go on from here.
        for side in after {
            if let Ok(Some(src)) = side.src() {
                self.keep_base(&Node::Leaf(src), &side.print);
            }
        }
        Ok(done)
    }

    /// Other sessions may go on, unless ours left the project half changed.
    fn finish<T>(&self, turn: Turn, result: Result<T>) -> Result<T> {
        if self.backups().interrupted()?.is_empty() {
            turn.done();
        }
        result
    }
}

fn above(path: &Path, out: &mut BTreeSet<PathBuf>) {
    for dir in path.ancestors().skip(1) {
        if !out.insert(dir.into()) {
            break;
        }
    }
}

/// Why the permissions of a folder were left alone. Git does not record them either.
fn permissions(theirs: u32, yours: u32) -> String {
    format!("permissions of folders are not copied: {theirs:o} for the agent, {yours:o} here")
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

impl Layers {
    async fn run(
        &self,
        layer: LayerId,
        cmd: Exec,
        hosts: &[Site],
        out: mpsc::Sender<(Stream, String)>,
        cancel: CancellationToken,
    ) -> Result<ExecResult> {
        let open = self.inner.opened(layer)?;
        let gate = tokio::select! {
            g = open.gate.clone().lock_owned() => g,
            _ = cancel.cancelled() => return Ok(ExecResult::default()),
        };
        // It may have been closed while we waited.
        self.inner.opened(layer)?;
        let steady = self.inner.steady.clone().read_owned().await;
        // The sandbox has them as well, so that nobody comes near its files before it is gone.
        let guards = Arc::new((gate, steady));
        self.without_the_rest().await;
        let meta = self.inner.meta(layer)?;
        let dir = self.inner.dir(layer);
        let mount = self.inner.mount(&dir, &meta);
        let caches = self.inner.cache_mounts(&dir, &meta)?;
        let mounts = || std::iter::once(&mount).chain(&caches);
        let limits = &self.inner.limits;
        let disk = limits::Disk::new(mounts().map(|m| m.upper.clone()).collect(), limits.disk);
        let prefix = limits::scope(limits).await.unwrap_or_default();
        let script = limits.script(!prefix.is_empty());
        let sandbox = &self.inner.sandbox;
        let mut args = sandbox.args(&mount, &caches, cmd.network, &script, &cmd.command);
        let mut net = lock(&self.inner.nets)
            .get(&layer)
            .and_then(Weak::upgrade)
            .filter(|_| !cmd.network);
        let mut door = None;
        if !hosts.is_empty() && !cmd.network {
            let own = match net {
                Some(net) => net,
                None => Net::new().await?,
            };
            door = Some(self.door(&own, hosts, &mut args).await?);
            net = Some(own);
        }
        let launch = Launch {
            prefix,
            args,
            confine: Confine::new(cmd.network),
            nice: false,
            largest_file: disk.largest_file(),
            net,
        };
        let start = self.inner.clock();
        lock(&open.touched).since.get_or_insert(start);
        let secs = cmd.timeout_secs;
        let run = process::run_with(guards.clone(), launch, disk.watch(), secs, out, cancel);
        let mut result = run.await;
        for m in mounts() {
            // The kernel leaves a folder nobody may enter, which would stop a plain `rm -r` of the data folder.
            let _ = fsx::chmod(&m.work.join("work"), 0o700);
        }
        let seen = open.clone();
        // This can fail on a folder the command locked. Commit repairs that and looks again.
        let over = self.blocking(move |i| {
            let over = disk.over();
            if over.is_none() {
                let _ = i.look(layer, &seen);
            }
            Ok(over)
        });
        let over = over.await?;
        if let Ok(done) = &mut result {
            if let Some(why) = &over {
                done.code = None;
                done.output.push_str(&format!(
                    "\n[{why}. That is too much, so the changes of this step are thrown away to free the disk]\n"
                ));
            }
            if done.code.is_some_and(|c| c != 0)
                && let Some(hint) = sandbox.hidden_tools(&done.output)
            {
                done.output.push_str(&format!("\n{hint}\n"));
            }
            if let Some(refused) = door.as_ref().and_then(Door::refused) {
                done.output.push_str(&format!("\n{refused}\n"));
            }
        }
        if over.is_some() {
            *lock(&open.full) = over;
        }
        result
    }

    /// Lets programs in `net` reach `hosts` as long as the door lives.
    async fn open_door(&self, net: &Arc<Net>, hosts: &[Site]) -> Result<Door> {
        let dial = lock(&self.inner.dial).clone();
        Door::open(net, hosts, dial).await
    }

    /// The same for a program that is about to start with `args`, which tell it how.
    async fn door(&self, net: &Arc<Net>, hosts: &[Site], args: &mut Vec<OsString>) -> Result<Door> {
        let door = self.open_door(net, hosts).await?;
        let mut words: Vec<OsString> = vec![];
        for offline in ["CARGO_NET_OFFLINE", "GOPROXY"] {
            words.extend(["--unsetenv".into(), offline.into()]);
        }
        for (name, value) in door.variables() {
            words.extend(["--setenv".into(), name.into(), value.into()]);
        }
        let at = args.iter().position(|a| a == "--chdir");
        let at = at.context("internal error: the sandbox has no folder")?;
        args.splice(at..at, words);
        Ok(door)
    }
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
        self.run(layer, cmd, &[], out, cancel).await
    }

    async fn exec_reaching(
        &self,
        layer: LayerId,
        cmd: Exec,
        hosts: &[Site],
        out: mpsc::Sender<(Stream, String)>,
        cancel: CancellationToken,
    ) -> Result<ExecResult> {
        self.run(layer, cmd, hosts, out, cancel).await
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

    async fn keep(&self, layer: LayerId, name: &str, data: &[u8]) -> Result<Option<String>> {
        let open = self.inner.opened(layer)?;
        let gate = open.gate.clone().lock_owned().await;
        self.inner.opened(layer)?;
        let (name, data) = (name.to_string(), data.to_vec());
        self.steady(move |i| {
            let _gate = gate;
            i.keep_output(layer, &name, &data)
        })
        .await
    }

    async fn kept(&self, layer: LayerId, path: &str) -> Result<Option<Vec<u8>>> {
        let path = path.to_string();
        self.steady(move |i| i.kept_output(layer, &path)).await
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
        let gate = open.gate.clone().lock_owned().await;
        lock(&self.inner.open).remove(&layer);
        // At once, as a command may have filled the disk. What cannot be removed goes when the session is opened again.
        self.blocking(move |i| {
            let _gate = gate;
            let _ = fsx::remove(&i.dir(layer));
            lock(&i.metas).remove(&layer);
            Ok(())
        })
        .await
    }

    async fn diff(&self, layer: LayerId, whole: bool) -> Result<String> {
        self.steady(move |i| i.diff(layer, whole)).await
    }

    /// Files in conflict are listed in `changes` as well.
    async fn plan_apply(&self, layer: LayerId) -> Result<ApplyPlan> {
        self.steady(move |i| {
            i.turns.check()?;
            Ok(i.plan(layer)?.plan)
        })
        .await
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
        self.unapply_all(id).await.map(drop)
    }

    async fn plan_commits(&self, layer: LayerId) -> Result<CommitPlan> {
        Ok(self.commit_plan(layer).await)
    }

    async fn apply_with(&self, layer: LayerId, take: &Take) -> Result<(String, Brought)> {
        self.bring(layer, take.clone()).await
    }

    async fn unapply_all(&self, id: &str) -> Result<Option<String>> {
        let (id, still) = (id.to_string(), self.inner.still().await?);
        self.blocking(move |i| {
            let _still = still;
            let turn = i.turns.take(false)?;
            i.finish(turn, i.unapply_all(&id))
        })
        .await
    }
}
