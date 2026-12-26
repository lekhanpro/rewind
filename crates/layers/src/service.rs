//! A program that stays in a sandbox with files of its own, such as a language server.
//!
//! It is mounted on top of committed layers and what it writes is thrown away in the end. To show it another step,
//! `go` writes the files that differ, from inside, because the kernel allows no changes below or beside a mounted
//! overlay. That is also why all of them end before the project itself changes.

use crate::{
    Inner, Layers, Limits, Meta,
    confine::Confine,
    fsx::{self, Print, print},
    limits, lock, merge,
    process::{self, Launch},
    view::{Node, View, is_opaque, is_whiteout, lookup, names, stat, too_deep},
};
use anyhow::{Context, Result, ensure};
use ignore::{WalkBuilder, WalkState};
use rw_core::{CancellationToken, ChangeKind, LayerId};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ffi::OsStr,
    io::{PipeReader, Read},
    os::{
        fd::OwnedFd,
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::unix::pipe,
    process::{ChildStderr, ChildStdin, ChildStdout},
    time::timeout,
};

mod host;
mod job;
mod term;
pub use host::{Host, Stay};
pub use job::{Job, Net, Opened};
pub use term::Term;

/// More than this is quicker, and safer, with a new sandbox: a program that sees a thousand files change one by one
/// starts over anyway.
const MAX_FILES: usize = 400;
const MAX_BYTES: u64 = 16 << 20;
/// Larger ones are data. They are left out, as no such program reads them.
const MAX_FILE: u64 = 4 << 20;
/// In larger projects nobody watches for what the user changes meanwhile.
const MAX_WATCHED: usize = 50_000;
/// How long the shell in the sandbox may take to write files.
const PATIENCE: Duration = Duration::from_secs(20);

/// Writes files as it is told on descriptor 8, and answers on 9. `head` takes no more from the pipe than it is asked
/// for, and always all of it, whatever becomes of the file.
const WRITER: &str = r#"
(while IFS= read -r op && IFS= read -r size && IFS= read -r path; do
  case $op in
    write)
      if [ -d "$path" ] || [ -L "$path" ]; then rm -rf -- "$path"; fi
      mkdir -p -- "${path%/*}"
      head -c "$size" | { cat > "$path" || cat > /dev/null; };;
    link)
      to=$(head -c "$size"; echo x)
      rm -rf -- "$path"; mkdir -p -- "${path%/*}"
      ln -s -- "${to%x}" "$path";;
    remove) rm -rf -- "$path";;
    done) echo "$size";;
  esac
done) <&8 >&9 2>/dev/null &
exec 8<&- 9>&-
"#;

/// A file that is different for the program after `go`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Moved {
    /// Relative to the project.
    pub path: PathBuf,
    pub kind: ChangeKind,
    /// What is in it now. None when it was deleted or is a link.
    pub data: Option<Vec<u8>>,
}

/// Dropping it ends the program and everything that it started.
pub struct Service {
    pub stdin: Option<ChildStdin>,
    pub stdout: Option<ChildStdout>,
    pub stderr: Option<ChildStderr>,
    running: Arc<Running>,
    inner: Arc<Inner>,
    place: tokio::sync::Mutex<Place>,
}

#[derive(Default)]
pub struct Running {
    stop: CancellationToken,
    /// Its mounts are gone too.
    ended: CancellationToken,
    /// Its files as well.
    cleared: CancellationToken,
    why: Mutex<String>,
    pid: job::FirstPid,
}

struct Place {
    to: pipe::Sender,
    from: BufReader<pipe::Receiver>,
    /// None while files are written. If that is cut off, nobody knows what the program sees.
    seen: Option<Seen>,
    turn: u64,
}

/// What the program sees: `base` below what was written since it began.
#[derive(Default)]
struct Seen {
    base: Vec<LayerId>,
    written: BTreeMap<PathBuf, Print>,
    /// The user's own files, to notice when they change. None when there are too many.
    project: Option<HashMap<PathBuf, Stamp>>,
}

type Stamp = (i64, i64, u64);

struct Step {
    /// None removes it.
    node: Option<Node>,
    print: Print,
    moved: Moved,
}

impl Layers {
    /// Start `command` in the shell, without network, on the files at the committed layer `at`, or on the untouched
    /// project. It gives way to other work on the machine. The caller must read its output.
    pub async fn serve(
        &self,
        at: Option<LayerId>,
        command: &str,
        limits: Limits,
    ) -> Result<Service> {
        self.serve_in(at, command, limits, None).await
    }

    /// The same in a network that it shares with others.
    async fn serve_in(
        &self,
        at: Option<LayerId>,
        command: &str,
        limits: Limits,
        net: Option<Arc<Net>>,
    ) -> Result<Service> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let inner = self.inner.clone();
        // While we hold this the project cannot change, and once we let go, whoever wants to change it knows of us.
        let _steady = inner.steady.clone().read_owned().await;
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("services/{}-{count}", std::process::id());
        let dir = inner.data.join(name);
        let prefix = limits::scope(&limits).await.unwrap_or_default();
        let script = limits.script(!prefix.is_empty());
        let command = format!("{WRITER}{command}");
        let home = dir.clone();
        let (args, uppers, seen) = self
            .blocking(move |i| {
                let base = i.chain(at)?;
                let meta: Meta = i.on_top(&base)?;
                let seen = Seen {
                    base,
                    project: i.stamps(),
                    ..Seen::default()
                };
                i.make_upper(&home)?;
                let mount = i.mount(&home, &meta);
                let caches = i.cache_mounts(&home, &meta)?;
                let args = i.sandbox.args(&mount, &caches, false, &script, &command);
                let mounts = std::iter::once(mount).chain(caches);
                Ok((args, mounts.map(|m| m.upper).collect(), seen))
            })
            .await?;
        let (theirs, to) = std::io::pipe()?;
        let (from, answers) = std::io::pipe()?;
        let launch = Launch {
            prefix,
            args,
            confine: Confine::new(false),
            nice: true,
            largest_file: None,
            net,
        };
        let fds: Vec<OwnedFd> = vec![theirs.into(), answers.into()];
        let mut started = process::start(launch, Stdio::piped(), fds).await?;
        let running = Arc::new(Running::default());
        let service = Service {
            stdin: started.child.stdin.take(),
            stdout: started.child.stdout.take(),
            stderr: started.child.stderr.take(),
            running: running.clone(),
            inner: inner.clone(),
            place: tokio::sync::Mutex::new(Place {
                to: pipe::Sender::from_owned_fd(to.into())?,
                from: BufReader::new(receiver(from)?),
                seen: Some(seen),
                turn: 0,
            }),
        };
        {
            let mut all = lock(&inner.services);
            all.retain(|s| s.strong_count() > 0);
            all.push(Arc::downgrade(&running));
        }
        tokio::spawn(async move {
            oversee(started, running.clone(), uppers, limits.disk).await;
            let _ = tokio::task::spawn_blocking(move || fsx::remove(&dir)).await;
            running.cleared.cancel();
        });
        Ok(service)
    }

    /// Like `read`, for looking on. It does not count as the agent having seen the file. None as layer is the
    /// untouched project.
    pub async fn peek(&self, layer: Option<LayerId>, path: &Path) -> Result<Option<Vec<u8>>> {
        let path = path.to_string_lossy().into_owned();
        self.steady(move |i| {
            let view = i.view_at(layer)?;
            let rel = view.resolve(&crate::clean(&path, &i.project, &i.given)?)?;
            i.load(&path, view.node(&rel)?)
        })
        .await
    }

    /// Whether there is a file, also at the end of a link. A link that leaves the project counts as one.
    pub async fn is_file(&self, layer: Option<LayerId>, path: &Path) -> Result<bool> {
        let path = path.to_path_buf();
        self.steady(move |i| {
            let view = i.view_at(layer)?;
            let node = view.node(&path)?;
            let link = node.leaf_ref().is_some_and(|s| s.meta.is_symlink());
            Ok(match view.resolve(&path) {
                Ok(real) => view.node(&real)?.leaf().is_some(),
                Err(_) => link,
            })
        })
        .await
    }

    /// The layers that `layer` stands on, lowest first, and whether it is committed.
    pub async fn position(&self, layer: LayerId) -> Result<(Vec<LayerId>, bool)> {
        self.blocking(move |i| {
            let meta = i.meta(layer)?;
            Ok((meta.parents.clone(), meta.committed))
        })
        .await
    }

    /// The real path of the project, which is also its path in the sandbox.
    pub fn project(&self) -> &Path {
        &self.inner.project
    }
}

/// Until the program has ended, by itself or because it had to, and its mounts are gone.
async fn oversee(
    mut started: process::Started,
    running: Arc<Running>,
    uppers: Vec<PathBuf>,
    limit: u64,
) {
    let disk = limits::Disk::new(uppers, limit);
    let init = tokio::select! {
        init = started.init() => init,
        _ = running.stop.cancelled() => None,
    };
    if let Some(pid) = init.as_ref().and_then(process::Init::pid) {
        let _ = running.pid.set(pid);
    }
    let why = tokio::select! {
        exit = started.child.wait() => match exit {
            // The memory limit takes the sandbox itself, too.
            Ok(s) if s.code() == Some(137) || s.code().is_none() =>
                "it was killed, most likely because it ran out of the memory it may use".into(),
            Ok(s) => format!("it ended with exit code {}", s.code().unwrap_or(-1)),
            Err(e) => format!("it is gone: {e}"),
        },
        why = disk.watch() => why,
        _ = running.stop.cancelled() => String::new(),
    };
    started.end(init).await;
    *lock(&running.why) = why;
    running.ended.cancel();
}

fn receiver(pipe: PipeReader) -> Result<pipe::Receiver> {
    Ok(pipe::Receiver::from_owned_fd(pipe.into())?)
}

impl Service {
    /// Show the program the files as seen from `layer`, open or committed, or those of the untouched project. Gives
    /// what is different for it now. None when that is too much; then start a new one there. After that, after an
    /// error, and when it is dropped half way, this one is of no use any more.
    pub async fn go(&self, layer: Option<LayerId>) -> Result<Option<Vec<Moved>>> {
        ensure!(
            !self.running.ended.is_cancelled(),
            "the program has ended {}",
            self.why()
        );
        let mut place = self.place.lock().await;
        let mut seen = place.seen.take().context("the last change was cut off")?;
        let layers = Layers {
            inner: self.inner.clone(),
        };
        let work = layers.steady(move |i| {
            let steps = i.steps(&mut seen, layer)?;
            Ok((seen, steps))
        });
        let (mut seen, Some(steps)) = work.await? else {
            return Ok(None);
        };
        let mut out = vec![];
        if !steps.is_empty() {
            let written = timeout(PATIENCE, place.write(steps, &mut seen)).await;
            out = written.context("the sandbox takes too long to write files")??;
        }
        place.seen = Some(seen);
        Ok(Some(out))
    }

    /// Why it ended by itself, or empty.
    pub fn why(&self) -> String {
        lock(&self.running.why).clone()
    }

    pub fn has_ended(&self) -> bool {
        self.running.ended.is_cancelled()
    }

    /// Until the program and everything it started are gone.
    pub async fn ended(&self) {
        self.running.ended.cancelled().await;
    }

    /// End it, and wait a little until its files are removed as well. What is left goes when the session is opened
    /// again.
    pub async fn stop(&self) {
        self.running.stop.cancel();
        self.ended().await;
        let _ = timeout(Duration::from_secs(5), self.running.cleared.cancelled()).await;
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.running.stop.cancel();
    }
}

impl Place {
    async fn write(&mut self, steps: Vec<Step>, seen: &mut Seen) -> Result<Vec<Moved>> {
        let mut out = vec![];
        for step in steps {
            let mut path = b"./".to_vec();
            path.extend(step.moved.path.as_os_str().as_bytes());
            let (op, data) = match &step.node {
                Some(Node::Leaf(s)) if s.meta.is_symlink() => {
                    let target = fsx::read_link(&s.path)?;
                    ("link", target.as_os_str().as_bytes().to_vec())
                }
                Some(_) => ("write", step.moved.data.clone().unwrap_or_default()),
                None => ("remove", vec![]),
            };
            let head = format!("{op}\n{}\n", data.len());
            self.to.write_all(head.as_bytes()).await?;
            self.to.write_all(&path).await?;
            self.to.write_all(b"\n").await?;
            self.to.write_all(&data).await?;
            seen.written.insert(step.moved.path.clone(), step.print);
            out.push(step.moved);
        }
        self.turn += 1;
        let done = format!("done\n{}\n\n", self.turn);
        self.to.write_all(done.as_bytes()).await?;
        let mut answer = String::new();
        self.from.read_line(&mut answer).await?;
        ensure!(
            answer.trim() == self.turn.to_string(),
            "the program ended while files were written"
        );
        Ok(out)
    }
}

impl Inner {
    pub async fn end_services(&self) {
        let all: Vec<_> = lock(&self.services).drain(..).collect();
        for running in all.iter().filter_map(|s| s.upgrade()) {
            running.stop.cancel();
            let _ = timeout(Duration::from_secs(10), running.ended.cancelled()).await;
        }
    }

    /// A layer with all it stands on.
    fn chain(&self, at: Option<LayerId>) -> Result<Vec<LayerId>> {
        let Some(id) = at else { return Ok(vec![]) };
        let mut out = self.meta(id)?.parents.clone();
        out.push(id);
        Ok(out)
    }

    pub(crate) fn view_at(&self, at: Option<LayerId>) -> Result<View> {
        at.map_or_else(|| Ok(self.base()), |id| self.view(id))
    }

    /// What to write so that the program sees `to`.
    fn steps(&self, seen: &mut Seen, to: Option<LayerId>) -> Result<Option<Vec<Step>>> {
        let there = self.view_at(to)?;
        let here = self.view_at(seen.base.last().copied())?;
        let chain = self.chain(to)?;
        let mut todo: BTreeSet<PathBuf> = seen.written.keys().cloned().collect();
        let one = seen.base.iter().filter(|l| !chain.contains(l));
        for id in chain.iter().filter(|l| !seen.base.contains(l)).chain(one) {
            let upper = self.data.join(merge::upper(*id));
            touched(&upper, Path::new(""), &[&here, &there], &mut todo)?;
            if todo.len() > MAX_FILES * 4 {
                return Ok(None);
            }
        }
        // Those the program may have an old version of, wherever that is.
        let stale = self.stale(seen);
        todo.extend(stale.keys().cloned());

        let (mut gone, mut new, mut bytes) = (vec![], vec![], 0);
        while let Some(path) = todo.pop_first() {
            // The shell reads line by line.
            if path.as_os_str().as_bytes().contains(&b'\n') || path.as_os_str().is_empty() {
                continue;
            }
            let (want, old) = (there.node(&path)?, here.node(&path)?);
            let known = seen.written.get(&path);
            if let (None, Some(a), Some(b)) = (known, want.leaf_ref(), old.leaf_ref())
                && a.path == b.path
                && !stale.contains_key(&path)
            {
                continue;
            }
            if want.leaf_ref().is_some_and(|w| w.meta.len() > MAX_FILE) {
                continue;
            }
            let own = old
                .leaf_ref()
                .is_none_or(|s| s.path.starts_with(&self.project));
            let have = match (known, stale.get(&path)) {
                (Some(known), _) => known.clone(),
                (None, Some(true)) if own => Print::Unknown,
                (None, Some(false)) if own => Print::Missing,
                _ => print(&old),
            };
            if have == Print::Dir && !want.is_dir() {
                // Its files one by one, as the program may want to hear of each.
                let mut below = BTreeSet::new();
                expand(&here, &path, &mut below)?;
                below.extend(
                    seen.written
                        .keys()
                        .filter(|k| k.starts_with(&path))
                        .cloned(),
                );
                below.remove(&path);
                todo.extend(below);
            }
            let want_print = print(&want);
            let old_file = have != Print::Missing && have != Print::Dir;
            let step = |kind, node, data| Step {
                node,
                print: want_print.clone(),
                moved: Moved {
                    path: path.clone(),
                    kind,
                    data,
                },
            };
            match want {
                Node::Missing | Node::Dir(_) if old_file => {
                    gone.push(step(ChangeKind::Deleted, None, None));
                }
                Node::Dir(_) => {
                    if have == Print::Missing {
                        seen.written.insert(path, Print::Dir);
                    }
                }
                Node::Missing => {
                    if have == Print::Dir {
                        seen.written.insert(path, Print::Missing);
                    }
                }
                Node::Leaf(src) => {
                    let same = have.matches(&want_print) || have.same_content(&want_print);
                    if want_print == Print::Unknown || same {
                        continue;
                    }
                    let kind = if old_file {
                        ChangeKind::Modified
                    } else {
                        ChangeKind::Added
                    };
                    let mut data = None;
                    if src.meta.is_file() {
                        let mut buf = vec![];
                        let left = MAX_BYTES.saturating_sub(bytes) + 1;
                        fsx::open(&src.path)?.take(left).read_to_end(&mut buf)?;
                        bytes += buf.len() as u64;
                        data = Some(buf);
                    }
                    new.push(step(kind, Some(Node::Leaf(src)), data));
                }
            }
            if gone.len() + new.len() > MAX_FILES || bytes > MAX_BYTES {
                return Ok(None);
            }
        }
        gone.extend(new);
        Ok(Some(gone))
    }

    /// The user's own files that changed since the last look, and whether they were there then.
    fn stale(&self, seen: &mut Seen) -> BTreeMap<PathBuf, bool> {
        let mut out = BTreeMap::new();
        let Some(old) = seen.project.take() else {
            return out;
        };
        seen.project = self.stamps();
        if let Some(new) = &seen.project {
            let changed = new.iter().filter(|(p, s)| old.get(*p) != Some(s));
            out.extend(changed.map(|(p, _)| (p.clone(), old.contains_key(p))));
            let gone = old.into_keys().filter(|p| !new.contains_key(p));
            out.extend(gone.map(|p| (p, true)));
        }
        out
    }

    /// Everything in the project that git would not ignore.
    fn stamps(&self) -> Option<HashMap<PathBuf, Stamp>> {
        let found = Mutex::new(HashMap::new());
        let count = AtomicU32::new(0);
        WalkBuilder::new(&self.project)
            .hidden(false)
            .filter_entry(|e| e.file_name() != ".git")
            .threads(4)
            .build_parallel()
            .run(|| {
                Box::new(|entry| {
                    let Ok(entry) = entry else {
                        return WalkState::Continue;
                    };
                    if entry.file_type().is_some_and(|t| t.is_dir()) {
                        return WalkState::Continue;
                    }
                    if count.fetch_add(1, Ordering::Relaxed) as usize > MAX_WATCHED {
                        return WalkState::Quit;
                    }
                    if let Ok(m) = entry.path().symlink_metadata()
                        && let Ok(rel) = entry.path().strip_prefix(&self.project)
                    {
                        lock(&found).insert(rel.into(), (m.ctime(), m.ctime_nsec(), m.len()));
                    }
                    WalkState::Continue
                })
            });
        let found = found.into_inner().unwrap_or_else(|e| e.into_inner());
        (count.into_inner() as usize <= MAX_WATCHED).then_some(found)
    }
}

/// Folders that nobody reads the sources of, or that every program keeps for itself.
pub(crate) fn is_cache(name: &OsStr, dirs: &[PathBuf]) -> bool {
    name == ".git"
        || name == "__pycache__"
        || matches!(lookup(dirs, OsStr::new("CACHEDIR.TAG")), Ok(Node::Leaf(_)))
}

/// The files a layer has something to say about. What it hides altogether is looked up in `views`.
fn touched(dir: &Path, rel: &Path, views: &[&View], out: &mut BTreeSet<PathBuf>) -> Result<()> {
    for name in fsx::list(dir)? {
        let (path, rel) = (dir.join(&name), rel.join(&name));
        let Some(meta) = stat(&path)? else { continue };
        let hides = is_whiteout(&path, &meta) || (meta.is_dir() && is_opaque(&path));
        if hides {
            for view in views {
                expand(view, &rel, out)?;
            }
        }
        if !meta.is_dir() {
            out.insert(rel);
        } else if out.len() <= MAX_FILES * 4 && !too_deep(&rel) {
            let mut cache = false;
            for view in views {
                cache |= is_cache(&name, view.node(&rel)?.dirs());
            }
            if !cache {
                touched(&path, &rel, views, out)?;
            }
        }
    }
    Ok(())
}

/// All files at and below `rel`.
fn expand(view: &View, rel: &Path, out: &mut BTreeSet<PathBuf>) -> Result<()> {
    let node = view.node(rel)?;
    if matches!(node, Node::Missing) || out.len() > MAX_FILES * 4 || too_deep(rel) {
        return Ok(());
    }
    out.insert(rel.into());
    if is_cache(rel.file_name().unwrap_or_default(), node.dirs()) {
        return Ok(());
    }
    for name in names(node.dirs())? {
        expand(view, &rel.join(name), out)?;
    }
    Ok(())
}
