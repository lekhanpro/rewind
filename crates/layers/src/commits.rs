//! Brings what the agent committed into the user's repository, when they agree to it.
//!
//! The repository in the layers may hold anything: hooks, settings, broken objects. So only git in the sandbox works on
//! it, and all that comes out is a list of names and a pack of objects. Git outside checks that pack and puts it into a
//! folder of ours; what is shown to the user is read from there. After a yes the objects go into the repository, and
//! the branch moves forward if it, HEAD and the index are still as the agent found them when it began to use git.
//!
//! While that happens we hold git's own lock on the index, so no commit, switch or `git add` can come in between. It has
//! the new index in it already and becomes the index in the end. `commits.json` next to the backup of an apply tells
//! how to go back, and what to finish after a crash.

use crate::{
    Inner, Layers, Meta,
    apply::{Backups, Planned, State},
    confine::Confine,
    fsx,
    original::Original,
    process::{self, Launch},
    repo::{self, Env, Repo, Seen, is_id, run, say},
    sandbox::{GIT, TMP},
    view::View,
    yours,
};
use anyhow::{Context, Result, bail, ensure};
use rw_core::{
    Brought, CancellationToken, ChangeKind, CommitInfo, CommitPlan, LayerId, NewRef, Take,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs::{self, File},
    io::Write,
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};
use tempfile::TempDir;
use tokio::sync::mpsc;

const HEADS: &str = "refs/heads/";
const TAGS: &str = "refs/tags/";
/// The most the objects of the agent may take.
const MAX_PACK: u64 = 2 << 30;
/// From this many objects on they stay in one file, as git does it after a fetch.
const MANY: u32 = 100;
const NOTE: &str = "commits.json";

/// What the agent's repository holds, as git in the sandbox tells it.
struct Export {
    /// The branch that is checked out, in full.
    branch: Option<String>,
    head: Option<String>,
    refs: BTreeMap<String, String>,
    /// Where its new objects are, as an object folder on top of that of the user.
    store: TempDir,
}

pub struct Found {
    plan: CommitPlan,
    repo: Repo,
    /// How the user's repository was. The same as the agent knew it if `plan` offers to move the branch.
    real: Seen,
    /// The user's branches and tags.
    refs: BTreeMap<String, String>,
    store: Option<TempDir>,
}

/// What an apply did in the repository, and how to go back. Next to its backup.
#[derive(Serialize, Deserialize)]
struct Record {
    state: State,
    layer: LayerId,
    before: Seen,
    after: Seen,
    /// The branch that moved, or HEAD.
    branch: Option<Move>,
    /// Branches and tags that are new.
    made: Vec<(String, String)>,
    commits: u32,
}

#[derive(Clone, Serialize, Deserialize)]
struct Move {
    /// None for HEAD when no branch is checked out.
    name: Option<String>,
    old: Option<String>,
    new: String,
}

/// What was agreed to and is still possible.
struct Ready {
    branch: Option<Move>,
    refs: Vec<NewRef>,
    commits: u32,
    /// Where HEAD goes, in full.
    switch: Option<String>,
    index: Option<Lock>,
    before: Seen,
    after: Seen,
}

/// Git's lock on the index, with the new index in it.
struct Lock {
    path: PathBuf,
    index: PathBuf,
    note: PathBuf,
    old: Option<Vec<u8>>,
    new: Option<Vec<u8>>,
    /// It is ours, and nobody else can have it.
    held: bool,
}

/// Left behind while the lock is there, so that it can be removed after a crash.
#[derive(Serialize, Deserialize)]
struct Held {
    path: PathBuf,
    temp: PathBuf,
    hash: String,
}

impl Lock {
    /// `new` is None when there is to be no index at all.
    fn take(repo: &Repo, data: &Path, old: Option<Vec<u8>>, new: Option<Vec<u8>>) -> Result<Lock> {
        let index = repo.own.join("index");
        let held = Held {
            path: repo.own.join("index.lock"),
            temp: repo
                .own
                .join(format!("index.rewind-{}", std::process::id())),
            hash: fsx::hash(new.as_deref().unwrap_or_default()),
        };
        let mut lock = Lock {
            path: held.path.clone(),
            index,
            note: data.join("commits.lock"),
            old,
            new,
            held: false,
        };
        ensure!(
            held.path.symlink_metadata().is_err(),
            "another git is at work in the repository ({} exists)",
            held.path.display()
        );
        fsx::save(&lock.note, &held)?;
        let made = || -> Result<()> {
            let _ = fs::remove_file(&held.temp);
            let mut file = File::options()
                .write(true)
                .create_new(true)
                .open(&held.temp)?;
            file.write_all(lock.new.as_deref().unwrap_or_default())?;
            let mode = fs::metadata(&lock.index).map_or(0o644, |m| m.mode() & 0o777);
            file.set_permissions(PermissionsExt::from_mode(mode))?;
            file.sync_all()?;
            // Unlike a rename this fails when somebody else has the lock.
            Ok(fs::hard_link(&held.temp, &held.path)?)
        };
        let made = made();
        let _ = fs::remove_file(&held.temp);
        made.context("the index of the repository cannot be locked")?;
        lock.held = true;
        Ok(lock)
    }

    /// The new index takes the place of the old one.
    fn put(mut self) -> Result<()> {
        match &self.new {
            Some(_) => {
                fs::rename(&self.path, &self.index)?;
                self.held = false;
            }
            None => fs::remove_file(&self.index).or_else(|e| match e.kind() {
                std::io::ErrorKind::NotFound => Ok(()),
                _ => Err(e),
            })?,
        }
        Ok(())
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        if self.held {
            let _ = fs::remove_file(&self.path);
        }
        let _ = fs::remove_file(&self.note);
    }
}

fn short(id: &str) -> &str {
    id.get(..9).unwrap_or(id)
}

fn count(n: usize) -> String {
    match n {
        1 => "1 commit".into(),
        n => format!("{n} commits"),
    }
}

fn list<'a>(names: impl Iterator<Item = &'a PathBuf>) -> String {
    let all: Vec<_> = names.map(|p| p.display().to_string()).collect();
    match all.len() {
        0..=5 => all.join(", "),
        n => format!("{} and {} more", all[..5].join(", "), n - 5),
    }
}

/// For a shell.
fn quoted(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+=:@%".contains(c);
    match !text.is_empty() && text.chars().all(plain) {
        true => text.into(),
        false => format!("'{}'", text.replace('\'', r"'\''")),
    }
}

/// How the user gets the same with a few lines of their own.
fn by_hand(commits: &[CommitInfo]) -> String {
    let Some(last) = commits.last() else {
        return String::new();
    };
    let mut files = BTreeSet::new();
    files.extend(commits.iter().flat_map(|c| c.files.iter().map(|f| &f.0)));
    let add = match files.len() {
        0 | 7.. => "git add -A".into(),
        _ => {
            let names = files.iter().map(|f| quoted(&f.to_string_lossy()));
            format!("git add -- {}", names.collect::<Vec<_>>().join(" "))
        }
    };
    format!(
        " To commit them yourself after the apply: {add} && git commit -m {}",
        quoted(last.subject())
    )
}

// ---------------------------------------------------------------- what the agent has

impl Layers {
    /// None when the agent did nothing with git that could be of interest.
    pub(crate) async fn look_for_commits(&self, layer: LayerId) -> Result<Option<Found>> {
        let known = self.steady(move |i| i.commits_at(layer)).await?;
        let Some(repo) = known else {
            return Ok(None);
        };
        let known = repo.clone();
        let refs = self.blocking(move |_| refs(&known)).await?;
        let export = {
            let _steady = self.inner.steady.clone().read_owned().await;
            self.export(layer, &repo, &refs).await?
        };
        self.steady(move |i| i.judge(layer, repo, refs, export))
            .await
            .map(Some)
    }

    /// Asks git in the sandbox for its branches and tags, and for the objects that `refs` do not have.
    async fn export(
        &self,
        layer: LayerId,
        repo: &Repo,
        refs: &BTreeMap<String, String>,
    ) -> Result<Export> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let inner = &self.inner;
        let name = format!(
            "commits-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        );
        let dir = inner.data.join("services").join(&name);
        let mut chain = inner.meta(layer)?.parents.clone();
        chain.push(layer);
        let run_it = async {
            let meta = inner.on_top(&chain)?;
            inner.make_upper(&dir)?;
            let (mount, caches) = (inner.mount(&dir, &meta), inner.cache_mounts(&dir, &meta)?);
            let share = dir.join("cache").join(TMP).join("upper").join(&name);
            fs::create_dir(&share)?;
            let mut have: Vec<&str> = refs.values().map(String::as_str).collect();
            let head = repo.state(&repo.real(), &inner.indexes).tip;
            have.extend(head.as_deref());
            fs::write(share.join("have"), have.join("\n") + "\n")?;
            let command = format!(
                "export GIT_NO_REPLACE_OBJECTS=1 GIT_NO_LAZY_FETCH=1; o=/tmp/{name}
git rev-parse -q --verify HEAD >$o/head || :
git symbolic-ref -q HEAD >$o/branch || :
git for-each-ref --format='%(objectname) %(refname)' refs/heads refs/tags >$o/refs || exit
{{ cut -d' ' -f1 $o/refs; cat $o/head; echo --not
git cat-file --batch-check='%(objectname)' <$o/have | grep -v missing; }} |
git pack-objects --revs --stdout -q >$o/pack"
            );
            let launch = Launch {
                prefix: vec![],
                args: inner.sandbox.args(&mount, &caches, false, "", &command),
                confine: Confine::new(false),
                nice: false,
                largest_file: Some(MAX_PACK),
                net: None,
            };
            let (out, _) = mpsc::channel(1);
            let never = std::future::pending();
            let done = process::run(launch, never, 120, out, CancellationToken::new()).await?;
            let text = done.output.trim();
            ensure!(done.code == Some(0), "git in its copy says: {text}");
            let repo = repo.common.join("objects");
            self.blocking(move |i| i.take_in(&share, &repo)).await
        };
        let result = run_it.await;
        let _ = tokio::task::spawn_blocking(move || fsx::remove(&dir)).await;
        result
    }

    /// See `Files::plan_commits`.
    pub(crate) async fn commit_plan(&self, layer: LayerId) -> CommitPlan {
        match self.look_for_commits(layer).await {
            Ok(found) => found.map(|f| f.plan).unwrap_or_default(),
            Err(e) => CommitPlan {
                held: Some(format!(
                    "What the agent did with git cannot be read ({e:#}), so only the files can be applied."
                )),
                ..CommitPlan::default()
            },
        }
    }

    pub(crate) async fn bring(&self, layer: LayerId, take: Take) -> Result<(String, Brought)> {
        // The sandbox must be gone before the project may change.
        let found = self.look_for_commits(layer).await;
        let still = self.inner.still().await?;
        self.blocking(move |i| {
            let _still = still;
            let turn = i.turns.take(false)?;
            i.finish(turn, i.apply_all(layer, found, &take))
        })
        .await
    }
}

/// The branches and tags, all in full.
fn refs(repo: &Repo) -> Result<BTreeMap<String, String>> {
    let out = say(
        repo.git(None).args([
            "for-each-ref",
            "--format=%(objectname) %(refname)",
            HEADS,
            TAGS,
        ]),
        "",
    )?;
    Ok(parse_refs(&out))
}

fn parse_refs(text: &str) -> BTreeMap<String, String> {
    let lines = text.lines().filter_map(|l| l.split_once(' '));
    lines
        .filter(|(id, name)| is_id(id) && (name.starts_with(HEADS) || name.starts_with(TAGS)))
        .map(|(id, name)| (name.into(), id.into()))
        .collect()
}

impl Inner {
    pub(crate) fn repo(&self) -> Option<Repo> {
        Repo::of(&self.project, self.sandbox.git.as_ref(), &self.env)
    }

    /// How git's own files were where an apply has changed them since. For a repository in the project they are with the
    /// files.
    fn old_git(&self, repo: &Repo) -> Original {
        Original {
            dir: match repo.inside {
                true => self.original.dir.clone(),
                false => self.data.join("original-git"),
            },
            project: match repo.inside {
                true => self.project.clone(),
                false => repo.common.clone(),
            },
            temp: self.data.join("original-git.new"),
        }
    }

    /// What lies directly above the repository, when that is a cache of its own.
    pub(crate) fn git_base(&self) -> Option<PathBuf> {
        Some(self.data.join("original-git")).filter(|d| d.is_dir())
    }

    /// Git's files with all changes up to those in `dir`.
    fn git_view(&self, repo: &Repo, dir: Option<&Path>, meta: &Meta) -> View {
        let mut view = match repo.inside {
            true => self.below(meta),
            false => {
                let stack = meta.caches.get(GIT).into_iter().flatten().rev();
                let mut roots: Vec<_> = stack.map(|s| self.data.join(s)).collect();
                roots.extend(self.git_base());
                roots.push(repo.common.clone());
                View {
                    roots,
                    project: repo.common.clone(),
                }
            }
        };
        if let Some(dir) = dir {
            view.roots.insert(0, git_upper(repo, dir));
        }
        view
    }

    /// Whether the layer holds a file of git's that says what is committed or staged.
    fn has_git(&self, repo: &Repo, id: LayerId, index: bool) -> bool {
        let upper = git_upper(repo, &self.dir(id));
        let shared = ["refs", "packed-refs", "reftable"].map(|n| repo.place(n));
        let mut own = vec![repo.own_place("HEAD")];
        if index {
            own.push(repo.own_place("index"));
        }
        let mut all = shared.iter().chain(&own);
        all.any(|p| upper.join(p).symlink_metadata().is_ok())
    }

    /// What applies brought and nobody took back, with their numbers.
    fn records(&self) -> Result<Vec<(u32, Record)>> {
        let mut out = vec![];
        for id in self.backups().ids()? {
            let path = self.note(id);
            if path.exists() {
                let record: Record = fsx::load(&path)?;
                if record.state == State::Applied {
                    out.push((id, record));
                }
            }
        }
        Ok(out)
    }

    fn note(&self, id: u32) -> PathBuf {
        self.backups().dir.join(id.to_string()).join(NOTE)
    }

    /// How the user's repository was when the agent last saw it: as it began to use git, as it was after an apply that
    /// brought what it had committed, or as it was carried over by `see_git`.
    fn agent_knows(&self, repo: &Repo, chain: &yours::Chain) -> Result<Option<Seen>> {
        let records = self.records()?;
        let mut out = None;
        for (id, meta) in chain {
            if meta.git_anew || out.is_none() && self.has_git(repo, *id, true) {
                out = Some(meta.git.clone().unwrap_or_default());
            }
            if let Some((_, record)) = records.iter().rev().find(|r| r.1.layer == *id) {
                out = Some(record.after.clone());
            }
        }
        Ok(out)
    }

    /// For a layer that begins: remember how the repository is. If the user has gone on in it and the agent has nothing
    /// of its own there, it goes on from the new state, too. Otherwise its next commit would undo theirs.
    pub(crate) fn see_git(&self, dir: &Path, meta: &mut Meta) -> Result<()> {
        let Some(repo) = self.repo() else {
            return Ok(());
        };
        let base = self.git_view(&repo, None, &Meta::default());
        meta.git = Some(repo.state(&base, &self.indexes));
        let chain = (meta.parents.iter())
            .map(|p| Ok((*p, self.meta(*p)?)))
            .collect::<Result<Vec<(LayerId, Arc<Meta>)>>>()?;
        let Some(known) = self.agent_knows(&repo, &chain)? else {
            return Ok(());
        };
        let real = repo.state(&repo.real(), &self.indexes);
        let away = |r: &(u32, Record)| !meta.parents.contains(&r.1.layer);
        if real == known
            || !(real.known() && known.known())
            || repo.busy().is_some()
            || self.records()?.iter().any(away)
        {
            return Ok(());
        }
        let below = self.git_view(&repo, None, meta);
        let (Some(head), Some(tip)) = (&real.head, &real.tip) else {
            return Ok(());
        };
        let own = repo.state(&below, &self.indexes);
        // What the agent never wrote shows through as it is now.
        let none_own = (own.head == known.head || own.head == real.head)
            && (own.tip == known.tip || own.tip == real.tip)
            && (own.index == known.index || own.index == real.index);
        if !none_own {
            return Ok(());
        }
        let upper = git_upper(&repo, dir);
        if !upper.is_dir() {
            fs::create_dir_all(&upper)?;
            fsx::chmod(&upper, 0o755)?;
        }
        let view = self.git_view(&repo, Some(dir), meta);
        let put = |rel: PathBuf, data: &[u8]| -> Result<()> {
            let folders: Vec<_> = rel.ancestors().skip(1).collect();
            for folder in folders.iter().rev().skip(1) {
                self.make_dir(&view, &upper, folder)?;
            }
            let to = upper.join(rel);
            fsx::remove(&to)?;
            Ok(fs::write(to, data)?)
        };
        if let Some(name) = real.name() {
            put(repo.place(name), format!("{tip}\n").as_bytes())?;
        }
        if let Some(data) = repo::read(&repo.real(), &repo.own_place("index")) {
            let place = repo.own_place("index");
            put(place.clone(), &data)?;
            if !repo.part.as_os_str().is_empty() {
                without_the_rest(&repo, &upper.join(place))?;
            }
        }
        put(repo.own_place("HEAD"), format!("{head}\n").as_bytes())?;
        meta.git = Some(real);
        meta.git_anew = true;
        Ok(())
    }

    /// The repository, if the agent may have left something in its copy of it.
    fn commits_at(&self, layer: LayerId) -> Result<Option<Repo>> {
        ensure!(
            self.meta(layer)?.committed,
            "layer {layer} is not committed yet"
        );
        let Some(repo) = self.repo() else {
            let dot = self.project.join(".git").symlink_metadata().is_err();
            let made = self.view(layer)?.node(Path::new(".git/HEAD"))?;
            ensure!(
                !dot || self.sandbox.git.is_some() || made.leaf_ref().is_none(),
                "your folder has no git repository, only the agent's copy has one; make it with `git init`"
            );
            return Ok(None);
        };
        let chain = self.chain_of(layer)?;
        let any = chain.iter().any(|(id, _)| self.has_git(&repo, *id, false));
        Ok(any.then_some(repo))
    }

    /// Checks the pack from the sandbox and puts it into a folder of its own.
    fn take_in(&self, share: &Path, objects: &Path) -> Result<Export> {
        let text = |name: &str| -> Result<String> {
            let mut out = vec![];
            use std::io::Read;
            fsx::open(&share.join(name))?.read_to_end(&mut out)?;
            Ok(String::from_utf8_lossy(&out).trim_end().to_string())
        };
        let store = tempfile::Builder::new()
            .prefix("objects-")
            .tempdir_in(self.data.join("services"))?;
        for dir in ["pack", "info"] {
            fs::create_dir(store.path().join(dir))?;
        }
        let mut line = objects.as_os_str().as_bytes().to_vec();
        ensure!(
            !line.contains(&b'\n'),
            "the name of its folder has a line end"
        );
        line.push(b'\n');
        fs::write(store.path().join("info/alternates"), line)?;
        let repo = self.repo().context("the repository is gone")?;
        let pack = fsx::open(&share.join("pack"))?;
        ensure!(pack.metadata()?.len() < MAX_PACK, "its commits are too big");
        let mut pack = pack;
        let mut head = [0; 12];
        std::io::Read::read_exact(&mut pack, &mut head).context("it gave no objects")?;
        if head[8..12] != [0; 4] {
            std::io::Seek::rewind(&mut pack)?;
            let mut git = repo.git(Some(store.path()));
            // Refuses broken ones, and names like `.git` in a folder.
            git.args(["index-pack", "--stdin", "--strict"]);
            let out = git.stdin(pack).output().context("cannot start git")?;
            let why = String::from_utf8_lossy(&out.stderr);
            ensure!(
                out.status.success(),
                "git does not take its commits: {}",
                why.trim()
            );
        }
        let id = |s: String| Some(s).filter(|s| is_id(s));
        Ok(Export {
            branch: Some(text("branch")?).filter(|b| b.starts_with(HEADS)),
            head: id(text("head")?),
            refs: parse_refs(&text("refs")?),
            store,
        })
    }

    /// Commits that lead to `tip` and to none of `have`, oldest first.
    fn commits(
        &self,
        repo: &Repo,
        store: &Path,
        tip: &str,
        have: &[&str],
    ) -> Result<Vec<CommitInfo>> {
        let mut revs = format!("{tip}\n");
        for id in have {
            revs += &format!("^{id}\n");
        }
        let out = run(
            repo.git(Some(store)).args([
                "log",
                "--stdin",
                "-z",
                "-s",
                "--reverse",
                "--topo-order",
                "--no-show-signature",
                "--no-notes",
                "--no-decorate",
                "--no-color",
                "--encoding=UTF-8",
                "--format=%H%x1f%an <%ae>%x1f%B",
            ]),
            revs,
        )?;
        let text = String::from_utf8_lossy(&out);
        let mut commits: Vec<CommitInfo> = vec![];
        for one in text.split('\0').filter(|c| !c.is_empty()) {
            let mut parts = one.trim_start_matches('\n').splitn(3, '\x1f');
            let mut next = || parts.next().unwrap_or("").trim_end().to_string();
            commits.push(CommitInfo {
                id: next(),
                author: next(),
                message: next(),
                files: vec![],
            });
        }
        let ids: String = commits.iter().map(|c| format!("{}\n", c.id)).collect();
        let out = run(
            repo.git(Some(store)).args([
                "diff-tree",
                "--stdin",
                "-r",
                "-z",
                "--root",
                "--no-renames",
                "--name-status",
                "--diff-merges=first-parent",
            ]),
            ids,
        )?;
        let mut parts = out.split(|b| *b == 0).filter(|p| !p.is_empty());
        let mut files: BTreeMap<String, Vec<(PathBuf, ChangeKind)>> = BTreeMap::new();
        let mut at = String::new();
        while let Some(part) = parts.next() {
            if part.len() > 1 {
                at = String::from_utf8_lossy(part).trim().to_string();
                continue;
            }
            let kind = match part {
                b"A" => ChangeKind::Added,
                b"D" => ChangeKind::Deleted,
                _ => ChangeKind::Modified,
            };
            let path = String::from_utf8_lossy(parts.next().unwrap_or_default()).into_owned();
            files
                .entry(at.clone())
                .or_default()
                .push((path.into(), kind));
        }
        for commit in &mut commits {
            commit.files = files.remove(&commit.id).unwrap_or_default();
        }
        Ok(commits)
    }

    /// Why the folder would not match the commits in the end, if so. A file with later changes, or with edits of the
    /// user, is no reason.
    fn mismatch(
        &self,
        layer: LayerId,
        repo: &Repo,
        plan: &Planned,
        diff: &[Entry],
    ) -> Result<Option<String>> {
        let (view, real) = (self.view(layer)?, self.real());
        let (mut outside, mut left) = (vec![], vec![]);
        for entry in diff {
            let Ok(rel) = entry.path.strip_prefix(&repo.part) else {
                outside.push(entry.path.clone());
                continue;
            };
            if entry.mode == "160000" || entry.old_mode == "160000" {
                return Ok(Some(format!(
                    "they change the submodule {}, whose own commits stay in the copy",
                    rel.display()
                )));
            }
            let yours = |(path, why): &(PathBuf, String)| path == rel && yours::is_theirs(why);
            if plan.entries.iter().any(|e| e.path == rel) || plan.plan.skipped.iter().any(yours) {
                continue;
            }
            let (a, b) = (fsx::print(&view.node(rel)?), fsx::print(&real.node(rel)?));
            let gone = |p: &fsx::Print| matches!(p, fsx::Print::Missing | fsx::Print::Dir);
            if !(a.matches(&b) || gone(&a) && gone(&b)) {
                left.push(rel.to_path_buf());
            }
        }
        Ok(if !outside.is_empty() {
            Some(format!(
                "they change files outside this folder, which are not applied: {}",
                list(outside.iter())
            ))
        } else if !left.is_empty() {
            Some(format!(
                "they hold files that are not applied, such as ignored ones: {}",
                list(left.iter())
            ))
        } else {
            None
        })
    }

    /// Files of the commits that the agent has changed again since.
    fn changed_later(
        &self,
        layer: LayerId,
        repo: &Repo,
        store: &Path,
        diff: &[Entry],
    ) -> Result<Vec<PathBuf>> {
        let view = self.view(layer)?;
        let (mut paths, mut files, mut out) = (vec![], vec![], vec![]);
        for entry in diff {
            let Ok(rel) = entry.path.strip_prefix(&repo.part) else {
                continue;
            };
            let node = view.node(rel)?;
            match node.leaf_ref() {
                Some(src) if src.meta.is_file() && entry.mode.starts_with("100") => {
                    if !src.path.as_os_str().as_bytes().contains(&b'\n') {
                        paths.extend(src.path.as_os_str().as_bytes());
                        paths.push(b'\n');
                        files.push((rel, &entry.id));
                    }
                }
                None if entry.mode == "000000" => {}
                Some(src) if src.meta.is_symlink() && entry.mode == "120000" => {}
                _ => out.push(rel.to_path_buf()),
            }
        }
        if !files.is_empty() {
            let mut git = repo.git(Some(store));
            let ids = say(
                git.args(["hash-object", "--no-filters", "--stdin-paths"]),
                paths,
            )?;
            let ids = ids.lines().zip(files);
            out.extend(
                ids.filter(|(id, f)| id != f.1)
                    .map(|(_, f)| f.0.to_path_buf()),
            );
        }
        Ok(out)
    }

    fn judge(
        &self,
        layer: LayerId,
        repo: Repo,
        refs: BTreeMap<String, String>,
        export: Export,
    ) -> Result<Found> {
        let store = export.store.path();
        let chain = self.chain_of(layer)?;
        let real = repo.state(&repo.real(), &self.indexes);
        let known = self.agent_knows(&repo, &chain)?.unwrap_or_default();
        let planned = self.plan(layer)?;
        let mut plan = CommitPlan {
            branch: real.branch().map(Into::into),
            ..CommitPlan::default()
        };
        let mut have: Vec<&str> = refs.values().map(String::as_str).collect();
        have.extend(real.tip.as_deref());

        // Nothing that depends on where the user is can be done while this says something.
        let moved = self.moved(&repo, &real, &known, &chain)?;
        let lfs = chain.iter().any(|(id, _)| {
            let upper = git_upper(&repo, &self.dir(*id));
            upper.join(repo.place("lfs/objects")).is_dir()
        });
        let forward = |to: &str| -> Result<Option<String>> {
            if let Some(why) = &moved {
                return Ok(Some(why.clone()));
            }
            if lfs {
                return Ok(Some(
                    "they hold files of git lfs, whose content stays in the agent's copy".into(),
                ));
            }
            if let Some(from) = &real.tip
                && !is_ancestor(&repo, store, from, to)?
            {
                return Ok(Some(
                    "the agent has rewritten commits that you have, or gone back before them, and your branch only \
                     moves forward"
                        .into(),
                ));
            }
            let diff = diff(&repo, store, real.tip.as_deref(), to)?;
            self.mismatch(layer, &repo, &planned, &diff)
        };

        // The branch that the agent was on in the beginning. It may be on another by now.
        let here = export.branch.as_deref().filter(|b| refs.contains_key(*b));
        let own_name = known.name().or(real.name()).or(here);
        let value = match own_name {
            Some(name) => export.refs.get(name),
            None if known.head.is_some() && export.branch.is_none() => export.head.as_ref(),
            None => None,
        };
        if let Some(to) = value.filter(|v| Some(*v) != known.tip.as_ref()) {
            let before: Vec<&str> = real.tip.iter().map(String::as_str).collect();
            let commits = self.commits(&repo, store, to, &before)?;
            if commits.is_empty() && Some(to) != real.tip.as_ref() {
                // It has gone back, or on to what another branch has.
                match forward(to)? {
                    None => plan.tip = Some(to.clone()),
                    Some(_) => plan.notes.push(format!(
                        "The agent moved its branch to {}. Yours stays where it is.",
                        short(to)
                    )),
                }
            } else if !commits.is_empty() {
                match forward(to)? {
                    None => plan.tip = Some(to.clone()),
                    Some(why) => {
                        let label = own_name.and_then(|n| n.strip_prefix(HEADS));
                        let mut name = format!("{HEADS}rewind/{}", label.unwrap_or("commits"));
                        while refs.contains_key(&name) || export.refs.contains_key(&name) {
                            name.push_str("-new");
                        }
                        let mut held = format!(
                            "{} cannot be brought: {why}. The files are copied all the same.{}",
                            count(commits.len()),
                            by_hand(&commits)
                        );
                        if !lfs {
                            held.push_str(&format!(
                                "\nOr take the commits as {} and merge it when you like.",
                                name.strip_prefix(HEADS).unwrap_or(&name)
                            ));
                            plan.refs.push(NewRef {
                                name,
                                tip: to.clone(),
                                switch: false,
                                commits: commits.clone(),
                            });
                        }
                        plan.held = Some(held);
                    }
                }
                plan.commits = commits;
            }
        }

        let mut had = have.clone();
        had.extend(plan.tip.as_deref());
        for (name, to) in &export.refs {
            if Some(name.as_str()) == own_name {
                continue;
            }
            let title = |tip: &str| {
                let new = NewRef {
                    name: name.clone(),
                    tip: tip.into(),
                    ..NewRef::default()
                };
                new.title()
            };
            if let Some(there) = refs.get(name) {
                let new = match there == to {
                    true => 0,
                    false => self.commits(&repo, store, to, &had)?.len(),
                };
                if new > 0 {
                    plan.notes.push(format!(
                        "{} on {} stay in the agent's copy: only the branch you are on moves.",
                        count(new),
                        title(to)
                    ));
                }
                continue;
            }
            let commits = self.commits(&repo, store, to, &had)?;
            if lfs && !commits.is_empty() {
                plan.notes.push(format!(
                    "{} cannot be brought: it holds files of git lfs, whose content stays in the agent's copy.",
                    title(to)
                ));
                continue;
            }
            let mut switch = false;
            if export.branch.as_deref() == Some(name) {
                match forward(to)? {
                    None => switch = true,
                    Some(why) => plan.notes.push(format!(
                        "{} can only be made, not checked out here: {why}.",
                        title(to)
                    )),
                }
            }
            plan.refs.push(NewRef {
                name: name.clone(),
                tip: to.clone(),
                switch,
                commits,
            });
        }
        if export.branch.is_none()
            && let (Some(head), Some(_)) = (&export.head, own_name)
        {
            had.extend(export.refs.values().map(String::as_str));
            let loose = self.commits(&repo, store, head, &had)?.len();
            if loose > 0 {
                plan.notes.push(format!(
                    "{} on no branch stay in the agent's copy.",
                    count(loose)
                ));
            }
        }

        let last = plan.refs.iter().find(|r| r.switch).map(|r| &r.tip);
        if let Some(to) = last.or(plan.tip.as_ref()) {
            let diff = diff(&repo, store, real.tip.as_deref(), to)?;
            let later = self.changed_later(layer, &repo, store, &diff)?;
            if !later.is_empty() {
                plan.notes.push(format!(
                    "Changed again after the last commit, so not all of it is committed: {}.",
                    list(later.iter())
                ));
            }
        }
        let any = plan.offers() && !(plan.commits.is_empty() && plan.refs.is_empty());
        if any && signs(&repo) {
            let how = match (&plan.tip, &real.tip) {
                (Some(_), Some(from)) => format!(
                    " To sign them before you push: git rebase --exec 'git commit --amend --no-edit -S' {}",
                    short(from)
                ),
                _ => String::new(),
            };
            plan.notes.push(format!(
                "Your git is set to sign, and these are not signed: the agent has no access to your key.{how}"
            ));
        }
        if any && plan.branch.is_none() {
            plan.notes.push(
                "You have no branch checked out, so only HEAD leads to these commits.".into(),
            );
        }
        if !plan.offers() && plan.commits.is_empty() && plan.notes.is_empty() {
            plan = CommitPlan::default();
        }
        Ok(Found {
            plan,
            repo,
            real,
            refs,
            store: Some(export.store),
        })
    }

    /// Why the branch the user is on must stay where it is.
    fn moved(
        &self,
        repo: &Repo,
        real: &Seen,
        known: &Seen,
        chain: &yours::Chain,
    ) -> Result<Option<String>> {
        let elsewhere = self.records()?.into_iter().find(|(_, r)| {
            r.commits > 0 && r.after.tip == real.tip && !chain.iter().any(|(id, _)| *id == r.layer)
        });
        Ok(Some(if let Some(what) = repo.busy() {
            format!("{what} is not finished in your repository")
        } else if !real.known() {
            "git keeps your branches or its index in a form that Rewind does not know".into()
        } else if !known.known() {
            "it is not known how your repository was when the agent began".into()
        } else if elsewhere.is_some() && real != known {
            "an earlier apply has brought commits of another attempt; take that back with /unapply first".into()
        } else if real.head != known.head {
            format!(
                "you have switched to {} since the agent began with git",
                real.branch().unwrap_or("no branch")
            )
        } else if real.tip != known.tip {
            format!(
                "{} has moved since the agent began with git",
                real.branch().unwrap_or("HEAD")
            )
        } else if real.index != known.index {
            "you have staged something, or taken it back, since the agent began with git".into()
        } else {
            return Ok(None);
        }))
    }
}

fn git_upper(repo: &Repo, dir: &Path) -> PathBuf {
    match repo.inside {
        true => dir.join("upper"),
        false => dir.join("cache").join(GIT).join("upper"),
    }
}

/// Marks what is outside the project as absent on purpose in a copy of the index, see `Layers::without_the_rest`.
fn without_the_rest(repo: &Repo, index: &Path) -> Result<()> {
    let git = |args: &[&OsStr]| {
        let mut git = repo.git(None);
        git.env("GIT_INDEX_FILE", index).args(args);
        git
    };
    let mut but = std::ffi::OsString::from(":(top,exclude,literal)");
    but.push(&repo.part);
    let all = ["ls-files", "-z", "--", ":(top)"].map(OsStr::new);
    let paths = run(git(&all).arg(but), "")?;
    let mark = ["update-index", "-z", "--skip-worktree", "--stdin"].map(OsStr::new);
    run(&mut git(&mark), paths).map(drop)
}

fn signs(repo: &Repo) -> bool {
    let set = |key: &str| {
        let args = ["config", "--type=bool", "--get", key];
        say(repo.git(None).args(args), "").is_ok_and(|v| v == "true")
    };
    set("commit.gpgsign")
}

fn is_ancestor(repo: &Repo, store: &Path, from: &str, to: &str) -> Result<bool> {
    let mut git = repo.git(Some(store));
    let done = git
        .args(["merge-base", "--is-ancestor", from, to])
        .output()
        .context("cannot start git")?;
    match done.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => bail!("{}", String::from_utf8_lossy(&done.stderr).trim()),
    }
}

/// One path that differs between two commits, with modes and ids as git writes them.
struct Entry {
    path: PathBuf,
    old_mode: String,
    mode: String,
    id: String,
}

fn diff(repo: &Repo, store: &Path, from: Option<&str>, to: &str) -> Result<Vec<Entry>> {
    let empty = ["hash-object", "-t", "tree", "--stdin"];
    let from = match from {
        Some(id) => id.to_string(),
        None => say(repo.git(Some(store)).args(empty), "")?,
    };
    let args = ["diff-tree", "-r", "-z", "--no-renames", "--raw"];
    let out = run(repo.git(Some(store)).args(args).args([&*from, to]), "")?;
    let mut parts = out.split(|b| *b == 0);
    let mut all = vec![];
    while let (Some(head), Some(path)) = (parts.next(), parts.next()) {
        let head = String::from_utf8_lossy(head);
        let mut words = head.trim_start_matches(':').split(' ');
        let mut word = || words.next().map(String::from).context("git said nonsense");
        let (old_mode, mode, _, id) = (word()?, word()?, word()?, word()?);
        all.push(Entry {
            path: OsStr::from_bytes(path).into(),
            old_mode,
            mode,
            id,
        });
    }
    Ok(all)
}

// ---------------------------------------------------------------- into the repository and back

impl Inner {
    pub(crate) fn apply_all(
        &self,
        layer: LayerId,
        found: Result<Option<Found>>,
        take: &Take,
    ) -> Result<(String, Brought)> {
        let mut brought = Brought::default();
        let notes = &mut brought.notes;
        let mut ready = None;
        match found {
            Ok(Some(found)) if !take.is_empty() => {
                match self.get_ready(&found, take) {
                    Ok(r) => ready = Some((r, found.repo)),
                    Err(e) => notes.push(format!(
                        "The files are copied, but no commits, branches or tags: {e:#}.{}",
                        by_hand(&found.plan.commits)
                    )),
                };
            }
            Ok(None) if !take.is_empty() => notes.push("There are no commits to bring.".into()),
            Ok(_) => {}
            Err(e) => notes.push(format!("The files are copied, but no commits: {e:#}.")),
        }
        // When this fails, `ready` lets go of the index and nothing has changed.
        let id = self.apply_files(layer)?;
        if let Some((ready, repo)) = ready
            && let Err(e) = self.move_branch(&id, layer, &repo, ready, &mut brought)
        {
            brought
                .notes
                .push(format!("The files are copied, but not the commits: {e:#}."));
        }
        Ok((id, brought))
    }

    /// Copies the objects and locks the index. The branches are as they were until `move_branch`.
    fn get_ready(&self, found: &Found, take: &Take) -> Result<Ready> {
        let (plan, repo) = (&found.plan, &found.repo);
        let store = found.store.as_ref().context("its objects are gone")?.path();
        const OTHER: &str = "what the agent has is not what was shown; look at it again";
        ensure!(take.tip.is_none() || take.tip == plan.tip, OTHER);
        let mut refs = vec![];
        for (name, tip) in &take.refs {
            let new = plan.refs.iter().find(|r| r.name == *name && r.tip == *tip);
            refs.push(new.context(OTHER)?.clone());
        }
        let branch = take.tip.clone().map(|new| Move {
            name: found.real.name().map(Into::into),
            old: found.real.tip.clone(),
            new,
        });
        let switch = refs.iter().find(|r| r.switch);
        let to = switch
            .map(|r| r.tip.clone())
            .or_else(|| take.tip.clone())
            .filter(|t| Some(t) != found.real.tip.as_ref());
        self.copy_objects(repo, store, take, found)?;

        let mut after = found.real.clone();
        if let Some(m) = &branch {
            after.tip = Some(m.new.clone());
            if m.name.is_none() {
                after.head = Some(m.new.clone());
            }
        }
        if let Some(new) = switch {
            after.head = Some(format!("ref: {}", new.name));
            after.tip = Some(new.tip.clone());
        }
        let mut index = None;
        if to.is_some() || switch.is_some() {
            let diff = match &to {
                Some(to) => diff(repo, store, found.real.tip.as_deref(), to)?,
                None => vec![],
            };
            let lock = self.lock_index(repo, &found.real, &diff)?;
            after.index = repo.staged_in(lock.new.as_deref().unwrap_or_default());
            index = Some(lock);
        }
        Ok(Ready {
            commits: match branch {
                Some(_) => plan.commits.len() as u32,
                None => 0,
            },
            branch,
            switch: switch.map(|r| r.name.clone()),
            refs,
            index,
            before: found.real.clone(),
            after,
        })
    }

    /// Only those that lead to what was agreed to.
    fn copy_objects(&self, repo: &Repo, store: &Path, take: &Take, found: &Found) -> Result<()> {
        let mut revs: Vec<&str> = take.tip.iter().map(String::as_str).collect();
        revs.extend(take.refs.iter().map(|r| r.1.as_str()));
        revs.push("--not");
        revs.extend(found.refs.values().map(String::as_str));
        revs.extend(found.real.tip.as_deref());
        let args = ["pack-objects", "--revs", "--stdout", "-q"];
        let input = revs.join("\n") + "\n";
        let pack = run(repo.git(Some(store)).args(args), input)?;
        let many = pack.get(8..12).context("git gave no objects")?;
        let many = u32::from_be_bytes([many[0], many[1], many[2], many[3]]);
        let args: &[&str] = match many {
            0 => return Ok(()),
            1..MANY => &["unpack-objects", "-q", "--strict"],
            _ => &["index-pack", "--stdin", "--strict"],
        };
        run(repo.git(None).args(args), pack).map(drop)
    }

    /// Locks the index if the repository is as in `real`, with that `diff` staged in the new one.
    fn lock_index(&self, repo: &Repo, real: &Seen, diff: &[Entry]) -> Result<Lock> {
        let path = repo.own.join("index");
        let read = || match fs::read(&path) {
            Ok(data) => Ok(Some(data)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        };
        let mut lines = vec![];
        for entry in diff {
            lines.extend(format!("{} {}\t", entry.mode, entry.id).bytes());
            lines.extend(entry.path.as_os_str().as_bytes());
            lines.push(0);
        }
        for _ in 0..5 {
            let old = read()?;
            let dir = tempfile::tempdir_in(self.data.join("services"))?;
            let copy = dir.path().join("index");
            if let Some(old) = &old {
                fs::write(&copy, old)?;
            }
            let mut git = repo.git(None);
            git.env("GIT_INDEX_FILE", &copy);
            git.args(["update-index", "-z", "--index-info"]);
            run(&mut git, lines.clone())?;
            let new = fs::read(&copy).ok();
            let lock = Lock::take(repo, &self.data, old, new)?;
            ensure!(
                repo.state(&repo.real(), &self.indexes) == *real && repo.busy().is_none(),
                "your repository has changed in this moment"
            );
            // `git status` writes the times of the files into it, and nobody is to lose that.
            if read()? == lock.old {
                return Ok(lock);
            }
        }
        bail!("another git keeps changing the index")
    }

    fn move_branch(
        &self,
        id: &str,
        layer: LayerId,
        repo: &Repo,
        ready: Ready,
        brought: &mut Brought,
    ) -> Result<()> {
        let number: u32 = id.parse()?;
        let note = self.note(number);
        let dir = note.parent().unwrap_or(&self.data).to_path_buf();
        let mut added = vec![];
        let old = self.old_git(repo);
        if ready.index.is_some() {
            added = self.keep_git(repo, &old, &ready)?;
        }
        let mut record = Record {
            state: State::Started,
            layer,
            before: ready.before.clone(),
            after: ready.after.clone(),
            branch: ready.branch.clone(),
            made: vec![],
            commits: ready.commits,
        };
        if let Some(lock) = &ready.index {
            for (name, data) in [("index.before", &lock.old), ("index.after", &lock.new)] {
                if let Some(data) = data {
                    fs::write(dir.join(name), data)?;
                }
            }
        }
        // All that are to come, for the way back after a crash.
        let refs = ready.refs.iter();
        record.made = refs.map(|r| (r.name.clone(), r.tip.clone())).collect();
        fsx::save(&note, &record)?;
        rustix::fs::syncfs(File::open(&dir)?)?;

        let give_up = |e: anyhow::Error| {
            old.drop_new(&added);
            let _ = fs::remove_file(&note);
            Err(e)
        };
        if let Some(m) = &ready.branch
            && let Err(e) = set(repo, m, "rewind: apply")
        {
            return give_up(e);
        }
        record.made.clear();
        for new in &ready.refs {
            let m = Move {
                name: Some(new.name.clone()),
                old: None,
                new: new.tip.clone(),
            };
            match set(repo, &m, "rewind: apply") {
                Ok(()) => {
                    record.made.push((new.name.clone(), new.tip.clone()));
                    brought.refs.push(new.title());
                }
                Err(e) if ready.switch.as_ref() == Some(&new.name) => {
                    if let Some(m) = &ready.branch {
                        let _ = back(repo, m);
                    }
                    for (name, tip) in &record.made {
                        let _ = unmake(repo, name, tip);
                    }
                    brought.refs.clear();
                    return give_up(e);
                }
                Err(e) => brought
                    .notes
                    .push(format!("The {} was not made: {e:#}.", new.title())),
            }
        }
        if let Some(name) = &ready.switch {
            let args = ["symbolic-ref", "-m", "rewind: apply", "HEAD", name];
            say(repo.git(None).args(args), "")?;
        }
        if let Some(lock) = ready.index {
            lock.put()?;
        }
        record.state = State::Applied;
        fsx::save(&note, &record)?;
        if ready.branch.is_some() {
            brought.commits = ready.commits;
            brought.branch = ready.before.branch().map(Into::into);
        }
        if ready.switch.is_some() {
            let name = record.after.branch().unwrap_or("it").to_string();
            brought.notes.push(format!("You are on {name} now."));
        }
        Ok(())
    }

    /// Steps before this one go on to see the repository as it is now.
    fn keep_git(&self, repo: &Repo, old: &Original, ready: &Ready) -> Result<Vec<PathBuf>> {
        old.create()?;
        let mut added = vec![];
        let names = [ready.before.name().map(String::from), ready.switch.clone()];
        let mut all = vec![
            repo.own_place("index"),
            repo.own_place("HEAD"),
            repo.own_place("logs/HEAD"),
        ];
        for name in names.into_iter().flatten() {
            all.push(repo.place(&name));
            all.push(repo.place(Path::new("logs").join(name)));
        }
        for path in &all {
            added.extend(old.keep(path)?);
        }
        if !repo.part.as_os_str().is_empty() && added.contains(&all[0]) {
            without_the_rest(repo, &old.dir.join(&all[0]))?;
        }
        Ok(added)
    }

    /// Takes an apply back. Says so when the commits that came with it stay.
    pub(crate) fn unapply_all(&self, id: &str) -> Result<Option<String>> {
        let backups: Backups = self.backups();
        let Some((number, record)) = self.record_of(id)? else {
            return backups.unapply(id, &self.real()).map(|()| None);
        };
        let ready = self.ready_to_go_back(number, &record);
        backups.unapply(id, &self.real())?;
        Ok(self.go_back(number, record, ready))
    }

    /// After `restore` has put the files back.
    pub(crate) fn restore_git(&self, id: &str) -> Result<()> {
        if let Some((number, record)) = self.record_of(id)? {
            let ready = self.ready_to_go_back(number, &record);
            self.go_back(number, record, ready);
        }
        Ok(())
    }

    fn record_of(&self, id: &str) -> Result<Option<(u32, Record)>> {
        let Ok(number) = id.parse::<u32>() else {
            return Ok(None);
        };
        Ok(self.records()?.into_iter().find(|r| r.0 == number))
    }

    /// An error says why the user has to do it.
    fn ready_to_go_back(&self, number: u32, record: &Record) -> Result<(Repo, Option<Lock>)> {
        let repo = self.repo().context("the repository is gone")?;
        let now = repo.state(&repo.real(), &self.indexes);
        if let Some(what) = repo.busy() {
            bail!("{what} is not finished");
        }
        if now != record.after {
            bail!("you have gone on in the repository since");
        }
        if record.after == record.before {
            return Ok((repo, None));
        }
        let dir = self.note(number);
        let dir = dir.parent().unwrap_or(&self.data);
        let current = fs::read(repo.own.join("index")).ok();
        let old = fs::read(dir.join("index.before")).ok();
        let lock = Lock::take(&repo, &self.data, current, old)?;
        ensure!(
            repo.state(&repo.real(), &self.indexes) == record.after,
            "you have gone on in the repository since"
        );
        Ok((repo, Some(lock)))
    }

    fn go_back(
        &self,
        number: u32,
        mut record: Record,
        ready: Result<(Repo, Option<Lock>)>,
    ) -> Option<String> {
        let what = match (record.commits, record.made.len()) {
            (0, _) => "The branches and tags that came with it stay".into(),
            (n, _) => format!(
                "{} stay{} on {}",
                count(n as usize),
                if n == 1 { "s" } else { "" },
                record.before.branch().unwrap_or("HEAD")
            ),
        };
        let stays = |why: anyhow::Error| {
            Some(format!(
                "The files are as they were, but {}: {why:#}. So git shows the difference as changes of yours. Commit \
                 them to undo the commits for good, or apply again.",
                what[..1].to_lowercase() + &what[1..]
            ))
        };
        let (repo, lock) = match ready {
            Ok(ready) => ready,
            Err(e) => return stays(e),
        };
        record.state = State::Undoing;
        let _ = fsx::save(&self.note(number), &record);
        if let Err(e) = self.turn_back(&repo, &record) {
            record.state = State::Applied;
            let _ = fsx::save(&self.note(number), &record);
            return stays(e);
        }
        let mut said = None;
        if let Some(lock) = lock
            && let Err(e) = lock.put()
        {
            said = Some(format!(
                "The branch is back, but the index is not: {e:#}. `git reset` puts it right."
            ));
        }
        for (name, tip) in &record.made {
            if let Err(e) = unmake(&repo, name, tip) {
                said = Some(format!("{name} stays: {e:#}."));
            }
        }
        record.state = State::Undone;
        let _ = fsx::save(&self.note(number), &record);
        self.forget_old_git(&repo);
        said
    }

    /// HEAD and the branch, all or nothing.
    fn turn_back(&self, repo: &Repo, record: &Record) -> Result<()> {
        let head = |to: &Seen| -> Result<()> {
            match to
                .name()
                .filter(|_| record.before.name() != record.after.name())
            {
                Some(name) => {
                    let args = ["symbolic-ref", "-m", "rewind: unapply", "HEAD", name];
                    say(repo.git(None).args(args), "").map(drop)
                }
                None => Ok(()),
            }
        };
        head(&record.before)?;
        if let Some(m) = &record.branch
            && let Err(e) = back(repo, m)
        {
            head(&record.after)?;
            return Err(e);
        }
        Ok(())
    }

    /// Once nothing is brought any more, all steps see the repository itself again.
    fn forget_old_git(&self, repo: &Repo) {
        if self.records().is_ok_and(|r| r.is_empty()) {
            let old = self.old_git(repo);
            let _ = fsx::remove(&match repo.inside {
                true => old.dir.join(".git"),
                false => old.dir,
            });
        }
    }

    /// After a crash: remove our lock on the index, and finish what was begun or take it back, whichever is nearer.
    pub(crate) fn mend_git(&self) -> Result<()> {
        let note = self.data.join("commits.lock");
        if let Ok(held) = fsx::load::<Held>(&note) {
            let _ = fs::remove_file(&held.temp);
            if fs::read(&held.path).is_ok_and(|data| fsx::hash(&data) == held.hash) {
                fs::remove_file(&held.path)?;
            }
            fs::remove_file(&note)?;
        }
        for id in self.backups().ids()? {
            let path = self.note(id);
            let Ok(mut record) = fsx::load::<Record>(&path) else {
                continue;
            };
            let goal = match record.state {
                State::Started => &record.after,
                State::Undoing => &record.before,
                _ => continue,
            };
            let Some(repo) = self.repo() else {
                continue;
            };
            let now = repo.state(&repo.real(), &self.indexes);
            let there = (&now.head, &now.tip) == (&goal.head, &goal.tip);
            let forward = there == (record.state == State::Started);
            let (goal, other, name) = match forward {
                true => (&record.after, &record.before, "index.after"),
                false => (&record.before, &record.after, "index.before"),
            };
            let same = (&now.head, &now.tip) == (&goal.head, &goal.tip);
            if same && now.index == other.index && goal.index != other.index {
                let new = fs::read(path.with_file_name(name)).ok();
                let old = fs::read(repo.own.join("index")).ok();
                Lock::take(&repo, &self.data, old, new)?.put()?;
            }
            if !forward {
                if !same
                    && let Some(m) = &record.branch
                    && now.head == record.before.head
                {
                    let _ = back(&repo, m);
                }
                for (name, tip) in &record.made {
                    let _ = unmake(&repo, name, tip);
                }
            }
            record.state = match forward {
                true => State::Applied,
                false => State::Undone,
            };
            fsx::save(&path, &record)?;
            self.forget_old_git(&repo);
        }
        Ok(())
    }
}

/// Moves a branch, or HEAD itself, if it is still where it was.
fn set(repo: &Repo, m: &Move, why: &str) -> Result<()> {
    let mut git = repo.git(None);
    git.args(["update-ref", "-m", why]);
    match &m.name {
        Some(name) => git.arg(name),
        None => git.args(["--no-deref", "HEAD"]),
    };
    // Zeros stand for one that must not be there yet.
    let none = "0".repeat(m.new.len());
    git.args([&m.new, m.old.as_ref().unwrap_or(&none)]);
    say(&mut git, "").map(drop)
}

fn back(repo: &Repo, m: &Move) -> Result<()> {
    match (&m.old, &m.name) {
        (Some(old), _) => {
            let there = Move {
                name: m.name.clone(),
                old: Some(m.new.clone()),
                new: old.clone(),
            };
            set(repo, &there, "rewind: unapply")
        }
        (None, Some(name)) => {
            say(repo.git(None).args(["update-ref", "-d", name, &m.new]), "").map(drop)
        }
        (None, None) => bail!("there was nothing before"),
    }
}

/// Removes a branch or tag that we made, unless somebody moved it or works on it.
fn unmake(repo: &Repo, name: &str, tip: &str) -> Result<()> {
    let args = ["for-each-ref", "--format=%(worktreepath)", name];
    let used = say(repo.git(None).args(args), "")?;
    ensure!(used.is_empty(), "it is checked out in {used}");
    say(repo.git(None).args(["update-ref", "-d", name, tip]), "").map(drop)
}

/// For `Inner`: how git outside finds the user's settings.
pub(crate) fn env(home: &Path, vars: &[(std::ffi::OsString, std::ffi::OsString)]) -> Env {
    let config = vars.iter().find(|(k, _)| k == "XDG_CONFIG_HOME");
    Env {
        home: home.into(),
        config: config.map(|(_, v)| v.clone()),
    }
}
