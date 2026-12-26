//! A program that works on a run for longer than one command, such as another agent. It keeps one sandbox, and what it
//! changes is copied out into layers from time to time, while it goes on.

use super::*;
use crate::fsx::{chmod, copy, same, whiteout};
use crate::view::{Src, copied_up, set_merged, set_opaque};
use rustix::fs::{MemfdFlags, memfd_create};
use rw_core::Change;
use std::{io::Write, time::SystemTime};

#[cfg(test)]
#[path = "host_tests.rs"]
mod tests;

/// What a guest needs besides the files of its run.
#[derive(Clone, Debug, Default)]
pub struct Stay {
    /// The program and its arguments, as they are.
    pub command: Vec<String>,
    /// Variables for it alone. They may be secret, and are not on any command line.
    pub env: Vec<(String, String)>,
    /// Files and folders outside the project that it may change. The real ones, whatever `Options::expose` refuses: the
    /// caller has asked the user.
    pub own: Vec<PathBuf>,
    /// Folders outside the project that it may change as it likes, for itself alone: the real ones stay as they are, and
    /// what it did there is gone when it ends.
    pub aside: Vec<PathBuf>,
    /// Those it may only read. They are mounted after the others, and may lie in them.
    pub seen: Vec<PathBuf>,
    pub network: bool,
    pub limits: Limits,
}

/// Dropping it ends the program and everything that it started.
pub struct Host {
    pub stdin: Option<ChildStdin>,
    pub stdout: Option<ChildStdout>,
    pub stderr: Option<ChildStderr>,
    pub(super) running: Arc<Running>,
    inner: Arc<Inner>,
    dir: PathBuf,
    place: Arc<tokio::sync::Mutex<Kept>>,
    unread: Arc<Mutex<Vec<PathBuf>>>,
}

/// What has been copied into layers so far.
struct Kept {
    /// All that it stands on, with the layers made from it.
    chain: Vec<LayerId>,
    /// What it was mounted on.
    meta: Meta,
    began: SystemTime,
    /// Of the project first, then of each cache.
    marks: Vec<Marks>,
    /// Edits of the user that came in with it are not in any layer yet.
    own: bool,
    unread: Arc<Mutex<Vec<PathBuf>>>,
}

type Marks = HashMap<PathBuf, Mark>;

/// None when it had just changed: it could change again without looking different.
type Mark = Option<(u64, i64, i64, u64, u32)>;

/// Changes closer together than this may leave the same time on a file.
const TICK: Duration = Duration::from_millis(20);

impl Layers {
    /// Start a program on the files at the end of `chain`, which are committed layers, root first. The caller must read
    /// its output. It ends when the project changes, unless somebody holds it still with `Host::hold`.
    pub async fn host(&self, chain: &[LayerId], stay: Stay) -> Result<Host> {
        self.host_in(chain, stay, vec![], None).await
    }

    /// The same, with descriptors that become 9 and so on, and in a network that it shares with others.
    pub(super) async fn host_in(
        &self,
        chain: &[LayerId],
        stay: Stay,
        more: Vec<OwnedFd>,
        net: Option<Arc<Net>>,
    ) -> Result<Host> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        ensure!(!stay.command.is_empty(), "there is no program to start");
        let inner = self.inner.clone();
        let _steady = inner.steady.clone().read_owned().await;
        self.without_the_rest().await;
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("services/{}-host-{count}", std::process::id());
        let dir = inner.data.join(name);
        let limits = stay.limits;
        let prefix = limits::scope(&limits).await.unwrap_or_default();
        let script = limits.script(!prefix.is_empty());
        let network = stay.network;
        let (home, chain) = (dir.clone(), chain.to_vec());
        let (args, secret, uppers, kept) = self
            .blocking(move |i| {
                let mut meta = i.on_top(&chain)?;
                i.make_upper(&home)?;
                i.adopt(&home, &mut meta)?;
                let mount = i.mount(&home, &meta);
                let caches = i.cache_mounts(&home, &meta)?;
                let words = stay.command.iter().map(|w| quote(w));
                let command = format!("exec {}", words.collect::<Vec<_>>().join(" "));
                let mut args = i.sandbox.args(&mount, &caches, network, &script, &command);
                let at = args.iter().rposition(|a| a == "--chdir");
                let at = at.context("internal error: the sandbox has no folder")?;
                let (extra, aside) = i.extra(&stay, &home)?;
                args.splice(at..at, extra);
                let marks = vec![Marks::new(); 1 + caches.len()];
                let uppers = std::iter::once(mount).chain(caches).map(|m| m.upper);
                let uppers = uppers.chain(aside);
                let kept = Kept {
                    chain,
                    own: !meta.yours.is_empty(),
                    meta,
                    began: i.clock(),
                    marks,
                    unread: Arc::default(),
                };
                Ok((args, secret(&stay.env)?, uppers.collect(), kept))
            })
            .await?;
        let launch = Launch {
            prefix,
            args,
            confine: Confine::new(network),
            nice: false,
            largest_file: None,
            net,
        };
        let fds = std::iter::once(secret).chain(more).collect();
        let mut started = process::start(launch, Stdio::piped(), fds).await?;
        let running = Arc::new(Running::default());
        let host = Host {
            stdin: started.child.stdin.take(),
            stdout: started.child.stdout.take(),
            stderr: started.child.stderr.take(),
            running: running.clone(),
            inner: inner.clone(),
            dir,
            unread: kept.unread.clone(),
            place: Arc::new(tokio::sync::Mutex::new(kept)),
        };
        {
            let mut all = lock(&inner.services);
            all.retain(|s| s.strong_count() > 0);
            all.push(Arc::downgrade(&running));
        }
        // Its files stay when it ends by itself, because what it did last is still to be kept.
        tokio::spawn(oversee(started, running, uppers, limits.disk));
        Ok(host)
    }
}

impl Inner {
    /// What is mounted for a program alone, and where in `dir` lies what it writes to `Stay::aside`.
    fn extra(&self, stay: &Stay, dir: &Path) -> Result<(Vec<std::ffi::OsString>, Vec<PathBuf>)> {
        let mut out: Vec<std::ffi::OsString> = vec![];
        let mut uppers = vec![];
        for (flag, paths) in [
            ("--bind", &stay.own),
            ("--overlay", &stay.aside),
            ("--ro-bind", &stay.seen),
        ] {
            for path in paths {
                ensure!(path.is_absolute(), "{} is not a whole path", path.display());
                let real = path
                    .canonicalize()
                    .with_context(|| format!("cannot show {}", path.display()))?;
                let writes = flag != "--ro-bind";
                let overlaps = [&real, path]
                    .iter()
                    .any(|p| self.project.starts_with(p) || writes && p.starts_with(&self.project));
                ensure!(
                    !overlaps && !(writes && self.data.starts_with(&real)),
                    "{} and the project or the session's data lie inside each other",
                    path.display()
                );
                self.sandbox.place_in_tmp(path, real.is_dir())?;
                if flag == "--overlay" {
                    // Not in memory, as there can be a large database in it.
                    let own = dir.join(format!("aside-{}", uppers.len()));
                    let (upper, work) = (own.join("upper"), own.join("work"));
                    std::fs::create_dir_all(&upper)?;
                    std::fs::create_dir(&work)?;
                    // It may write its sign-in there.
                    chmod(&own, 0o700)?;
                    chmod(&upper, mode_of(&real)?)?;
                    out.extend(["--overlay-src".into(), real.into()]);
                    out.extend([flag.into(), upper.clone().into(), work.into(), path.into()]);
                    uppers.push(upper);
                    continue;
                }
                out.extend([flag.into(), real.into(), path.into()]);
                if flag == "--ro-bind" {
                    out.extend(self.sandbox.masks_in(path)?);
                }
            }
        }
        out.extend(["--args".into(), "8".into()]);
        Ok((out, uppers))
    }

    /// Copy what `upper`, which is mounted, has changed since `marks` into the folder of a new layer. `now` is what the
    /// program sees and `before` what the layers up to here hold.
    fn gather(
        &self,
        upper: &Path,
        marks: &Marks,
        now: &View,
        before: &View,
        out: &mut Gather,
    ) -> Result<Marks> {
        let mut new = Marks::new();
        look(upper, Path::new(""), &mut new, &mut out.missed)?;
        // What lies in a folder that cannot be read may have changed or not. It is compared when it can be read again.
        let hidden = |path: &Path| out.missed.iter().any(|m| path.starts_with(m));
        for (path, mark) in marks {
            if !new.contains_key(path) && hidden(path) {
                new.insert(path.clone(), *mark);
            }
        }
        let mut todo: BTreeSet<PathBuf> = BTreeSet::new();
        let mut odd = vec![];
        for (path, mark) in &new {
            // A folder that was replaced hides what was in the old one without a word about it.
            let same = marks.get(path) == Some(mark);
            if !same || mark.is_none() && !hidden(path) {
                todo.insert(path.clone());
                let old = marks.get(path).copied().flatten().map(|m| m.0);
                let full = upper.join(path);
                let other = mark.map(|m| m.0) != old || old.is_none();
                if other && is_opaque(&full) && !hidden(path) {
                    whole(before, path, &mut todo)?;
                    if whole(now, path, &mut todo).is_err() {
                        odd.push(path.clone());
                    }
                }
            }
        }
        // The program has just put something else there, such as a link in place of a folder above. The next time is early
        // enough, and the rest does not have to wait for it.
        for path in odd {
            new.insert(path.clone(), None);
            out.missed.push(path);
        }
        for path in marks.keys().filter(|p| !new.contains_key(*p)) {
            todo.insert(path.clone());
        }
        for path in todo {
            let have = before.node(&path)?;
            let look = || -> Result<(Node, bool)> {
                let want = now.node(&path)?;
                let differs = match (&want, &have) {
                    (Node::Missing, Node::Missing) => false,
                    (Node::Leaf(a), Node::Leaf(b)) => !same(a, b),
                    (Node::Dir(a), Node::Dir(b)) => match (a.first(), b.first()) {
                        (Some(a), Some(b)) => mode_of(a)? != mode_of(b)?,
                        _ => false,
                    },
                    _ => true,
                };
                Ok((want, differs))
            };
            let Ok((want, differs)) = look() else {
                new.insert(path.clone(), None);
                out.missed.push(path);
                continue;
            };
            if differs {
                out.steps.push((path, want));
            }
        }
        Ok(new)
    }

    fn put(
        &self,
        layer: LayerId,
        dest: &Path,
        view: &View,
        gather: Gather,
    ) -> Result<Vec<PathBuf>> {
        let mut missed = gather.missed;
        for (path, want) in gather.steps {
            // Folders above come first in the order of paths, so what is missing here is gone with its folder.
            let above = path.parent().unwrap_or(Path::new(""));
            if matches!(want, Node::Missing) && !view.node(above)?.is_dir() {
                continue;
            }
            let mut dirs: Vec<_> = above.ancestors().collect();
            dirs.reverse();
            // What was a folder at one look and something else at the next is copied the next time.
            if in_leaf(view, &dirs)? {
                missed.push(path);
                continue;
            }
            for dir in &dirs[1..] {
                self.make_dir(view, dest, dir)?;
            }
            let to = dest.join(&path);
            match want {
                Node::Missing => {
                    fsx::remove(&to)?;
                    whiteout(&to)?;
                }
                Node::Dir(dirs) => {
                    // A file that was here before goes, and hides nothing below any more.
                    if view.node(&path)?.leaf_ref().is_some() {
                        fsx::remove(&to)?;
                        std::fs::create_dir(&to)?;
                        set_merged(&to)?;
                        set_opaque(&to)?;
                    } else {
                        self.make_dir(view, dest, &path)?;
                    }
                    if let Some(from) = dirs.first() {
                        chmod(&to, mode_of(from)? | 0o700)?;
                    }
                }
                Node::Leaf(src) => {
                    if special(&src) {
                        continue;
                    }
                    let temp = self.dir(layer).join("new");
                    fsx::remove(&temp)?;
                    if copy(&src.path, &temp).is_err() {
                        fsx::remove(&temp)?;
                        missed.push(path);
                        continue;
                    }
                    if copied_up(&src.path) {
                        // Without privileges it is always empty. It says that the file came from below.
                        let _ = set_merged(&temp);
                    }
                    fsx::remove(&to)?;
                    std::fs::rename(&temp, &to)?;
                }
            }
        }
        Ok(missed)
    }

    /// None when nothing is different.
    fn keep(
        &self,
        dir: &Path,
        kept: &mut Kept,
        layer: LayerId,
    ) -> Result<Option<(Vec<Change>, Vec<PathBuf>)>> {
        let upper = dir.join("upper");
        let mut roots = vec![upper.clone()];
        roots.extend(self.lowers(&kept.meta).into_iter().rev());
        roots.push(self.project.clone());
        let now = View {
            roots,
            project: self.project.clone(),
        };
        let top = self.on_top(&kept.chain)?;
        let mut roots = self.lowers(&top);
        roots.reverse();
        roots.push(self.project.clone());
        let before = View {
            roots,
            project: self.project.clone(),
        };
        let mut all = vec![Gather::default()];
        let mut marks = vec![self.gather(&upper, &kept.marks[0], &now, &before, &mut all[0])?];
        *lock(&kept.unread) = all[0].missed.clone();
        let mut views = vec![];
        for (n, cache) in self.sandbox.caches.iter().enumerate() {
            let upper = dir.join("cache").join(&cache.name).join("upper");
            // Compared among the layers only: the user's own copy below them does not change here.
            let stacks = |meta: &Meta| -> Vec<PathBuf> {
                let stack = meta.caches.get(&cache.name).into_iter().flatten().rev();
                stack.map(|s| self.data.join(s)).collect()
            };
            let view = |mut roots: Vec<PathBuf>| {
                roots.push(self.sandbox.cache_base(n));
                View {
                    roots,
                    project: self.project.clone(),
                }
            };
            let now = view([vec![upper.clone()], stacks(&kept.meta)].concat());
            let before = view(stacks(&top));
            let mut gather = Gather::default();
            marks.push(self.gather(&upper, &kept.marks[n + 1], &now, &before, &mut gather)?);
            all.push(gather);
            views.push(before);
        }
        if all.iter().all(|g| g.steps.is_empty()) || self.only_own(dir, kept, &all)? {
            // What is only the user's shows up again as long as it is in no layer.
            if !kept.own {
                kept.marks = marks;
            }
            return Ok(None);
        }
        let own = kept.own.then_some(&kept.meta);
        self.begin_with(layer, &kept.chain, |_, to, meta| {
            let Some(own) = own else { return Ok(()) };
            (meta.yours, meta.applies) = (own.yours.clone(), own.applies);
            for rel in own
                .yours
                .keys()
                .filter(|r| dir.join("yours").join(r).is_file())
            {
                let copies = to.join("yours").join(rel);
                std::fs::create_dir_all(copies.parent().unwrap_or(to))?;
                fsx::copy_file(&dir.join("yours").join(rel), &copies)?;
            }
            Ok(())
        })?;
        let result = (|| {
            let open = self.opened(layer)?;
            lock(&open.touched).since = Some(kept.began);
            let mut gathers = all.into_iter();
            let mut missed = vec![];
            if let Some(first) = gathers.next() {
                let dest = self.dir(layer).join("upper");
                let known = first.missed.len();
                missed = self.put(layer, &dest, &self.view(layer)?, first)?;
                // Those that could not be copied are tried again, even if nobody touches them any more.
                for path in &missed[known..] {
                    marks[0].insert(path.clone(), None);
                }
            }
            let caches = self.sandbox.caches.iter().zip(gathers).zip(&views);
            for ((cache, gather), before) in caches.filter(|c| !c.0.1.steps.is_empty()) {
                let own = self.dir(layer).join("cache").join(&cache.name);
                let dest = own.join("upper");
                std::fs::create_dir_all(&dest)?;
                let mut view = View {
                    roots: before.roots.clone(),
                    project: self.project.clone(),
                };
                view.roots.insert(0, dest.clone());
                // A cache does without what cannot be read.
                self.put(layer, &dest, &view, gather)?;
            }
            Ok((self.commit(layer, &open)?, missed))
        })();
        match result {
            Ok(found) => {
                kept.chain.push(layer);
                kept.marks = marks;
                kept.own = false;
                Ok(Some(found))
            }
            Err(e) => {
                lock(&self.open).remove(&layer);
                let _ = fsx::remove(&self.dir(layer));
                Err(e)
            }
        }
    }

    /// Whether all that differs is what the user's edits brought in when it began.
    fn only_own(&self, dir: &Path, kept: &Kept, all: &[Gather]) -> Result<bool> {
        let Some((first, rest)) = all.split_first().filter(|_| kept.own) else {
            return Ok(false);
        };
        for (path, want) in &first.steps {
            let own = self.own_copy(dir, &kept.meta, path)?;
            // Folders above may have been made for them.
            let folder = want.is_dir() && kept.meta.yours.keys().any(|y| y.starts_with(path));
            let same = matches!((&own, want), (Some(o), Node::Leaf(w)) if same(o, w));
            if !same && !folder {
                return Ok(false);
            }
        }
        Ok(rest.iter().all(|g| g.steps.is_empty()))
    }
}

#[derive(Default)]
struct Gather {
    /// In the order of their paths, with what is to be there.
    steps: Vec<(PathBuf, Node)>,
    missed: Vec<PathBuf>,
}

fn special(src: &Src) -> bool {
    !src.meta.is_file() && !src.meta.is_symlink()
}

fn mode_of(dir: &Path) -> Result<u32> {
    Ok(stat(dir)?.map_or(0o755, |m| m.mode() & 0o777) | 0o700)
}

/// All in an upper folder that is in use, as it looks now.
fn look(dir: &Path, rel: &Path, out: &mut Marks, missed: &mut Vec<PathBuf>) -> Result<()> {
    let Ok(names) = fsx::list(dir) else {
        // A folder nobody may read. Its rights are the program's business as long as it runs.
        missed.push(rel.into());
        return Ok(());
    };
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let now = now.unwrap_or_default();
    for name in names {
        let (path, rel) = (dir.join(&name), rel.join(&name));
        let meta = match stat(&path) {
            Ok(Some(meta)) => meta,
            Ok(None) => continue,
            // A folder above has just become something else.
            Err(_) => {
                missed.push(rel);
                continue;
            }
        };
        let changed = Duration::new(meta.ctime().max(0) as u64, meta.ctime_nsec() as u32);
        let settled = changed + TICK < now;
        let mark = (
            meta.ino(),
            meta.ctime(),
            meta.ctime_nsec(),
            meta.len(),
            meta.mode(),
        );
        let is_dir = meta.is_dir();
        out.insert(rel.clone(), settled.then_some(mark));
        if is_dir && !too_deep(&rel) {
            look(&path, &rel, out, missed)?;
        }
    }
    Ok(())
}

/// Whether one of these is no folder in the layer.
fn in_leaf(view: &View, dirs: &[&Path]) -> Result<bool> {
    for dir in dirs {
        if view.node(dir)?.leaf_ref().is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Everything at and below `rel`.
fn whole(view: &View, rel: &Path, out: &mut BTreeSet<PathBuf>) -> Result<()> {
    let node = view.node(rel)?;
    if matches!(node, Node::Missing) || too_deep(rel) {
        return Ok(());
    }
    out.insert(rel.into());
    for name in names(node.dirs())? {
        whole(view, &rel.join(name), out)?;
    }
    Ok(())
}

fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// Arguments for bwrap that nobody else can see, in a file that has no name.
fn secret(env: &[(String, String)]) -> Result<OwnedFd> {
    let mut text = vec![];
    for (key, value) in env {
        ensure!(
            !key.is_empty() && !key.contains(['=', '\0']) && !value.contains('\0'),
            "{key:?} cannot be a variable"
        );
        for word in ["--setenv", key, value] {
            text.extend(word.as_bytes());
            text.push(0);
        }
    }
    let mut file = std::fs::File::from(memfd_create("rewind", MemfdFlags::CLOEXEC)?);
    file.write_all(&text)?;
    std::io::Seek::rewind(&mut file)?;
    Ok(file.into())
}

impl Host {
    /// While the guard lives, the project does not change and so the program does not end for that. Changing it is
    /// refused meanwhile.
    pub async fn hold(&self) -> impl Send + 'static + use<> {
        self.inner.steady.clone().read_owned().await
    }

    /// Put what has changed since the last time into the new layer `layer`, which is committed then, on top of the
    /// others. Gives the changes and the files that could not be read. None when there is nothing new.
    pub async fn keep(&self, layer: LayerId) -> Result<Option<(Vec<Change>, Vec<PathBuf>)>> {
        ensure!(
            !self.running.cleared.is_cancelled(),
            "the program has been stopped, and its files are gone"
        );
        let mut kept = self.place.clone().lock_owned().await;
        let (layers, dir) = (
            Layers {
                inner: self.inner.clone(),
            },
            self.dir.clone(),
        );
        layers.steady(move |i| i.keep(&dir, &mut kept, layer)).await
    }

    /// Folders that could not be read when `keep` last looked, also when it had nothing to keep. An empty path is the
    /// project itself.
    pub fn unread(&self) -> Vec<PathBuf> {
        lock(&self.unread).clone()
    }

    /// Why it ended by itself, or empty.
    pub fn why(&self) -> String {
        lock(&self.running.why).clone()
    }

    pub fn has_ended(&self) -> bool {
        self.running.ended.is_cancelled()
    }

    /// End it and remove its files. What is not in a layer by now is lost.
    pub async fn stop(&self) {
        self.running.stop.cancel();
        self.running.ended.cancelled().await;
        // Not while they are copied.
        let _place = self.place.lock().await;
        if !self.running.cleared.is_cancelled() {
            let dir = self.dir.clone();
            let _ = tokio::task::spawn_blocking(move || fsx::remove(&dir)).await;
            self.running.cleared.cancel();
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.running.stop.cancel();
        if self.running.cleared.is_cancelled() {
            return;
        }
        let (running, dir) = (self.running.clone(), self.dir.clone());
        // Without a runtime, the next opening of the session removes them.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                running.ended.cancelled().await;
                let _ = tokio::task::spawn_blocking(move || fsx::remove(&dir)).await;
                running.cleared.cancel();
            });
        }
    }
}
