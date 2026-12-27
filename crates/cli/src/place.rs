//! Where things are: the project, and its sessions in the data folder.
//!
//! <data>/projects/<name>-<hash>/path                     the project's path
//!                              /folder                   what stays the same when it is moved
//! <data>/projects/<name>-<hash>/sessions/<id>/lock       held while the session is open
//!                                            /steps.jsonl  the tree
//!                                            /files/       the layers
//!                                            /model.json   who worked in it last
//!                                            /name         what the user calls it

use crate::config::{data_dir, home};
use anyhow::{Context, Result, bail, ensure};
use rw_core::{ROOT, Step, StepKind, Tree, by_user};
use std::{
    collections::HashSet,
    ffi::OsStr,
    fs::{self, DirBuilder, File, TryLockError},
    io::{BufRead, BufReader, Read},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt},
    },
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// A folder without steps that is younger may be about to be used by another Rewind.
const FRESH: Duration = Duration::from_secs(60);
/// How the name of a session begins that is being deleted. Nobody can open it any more.
const GONE: &str = ".gone-";
const LONGEST_NAME: usize = 80;

/// The folder to work on, or why it is not a good one.
pub fn project(asked: Option<&Path>) -> Result<PathBuf> {
    let asked = asked.unwrap_or(Path::new("."));
    let dir = asked
        .canonicalize()
        .with_context(|| format!("cannot open the project folder {}", asked.display()))?;
    ensure!(dir.is_dir(), "{} is not a folder", dir.display());
    let home = home()?;
    refuse(&dir, &home.canonicalize().unwrap_or(home))?;
    let data = data_dir()?;
    let data = data.canonicalize().unwrap_or(data);
    // Checked here so that no session folder is made in the project first.
    ensure!(
        !data.starts_with(&dir) && !dir.starts_with(&data),
        "{} and Rewind's own data in {} lie inside each other; choose another project folder",
        dir.display(),
        data.display()
    );
    Ok(dir)
}

/// The same folder in the words of the user: a shell that went there through a link keeps the name of the link.
pub fn spelled(asked: Option<&Path>, project: &Path) -> PathBuf {
    let shell = || std::env::var_os("PWD").map(PathBuf::from);
    let named = match asked {
        Some(p) => std::path::absolute(p).ok(),
        None => shell().filter(|p| p.is_absolute()),
    };
    named
        .filter(|p| p.canonicalize().is_ok_and(|real| real == project))
        .unwrap_or(project.into())
}

fn refuse(dir: &Path, home: &Path) -> Result<()> {
    let what = if dir == Path::new("/") {
        "the root of the whole system"
    } else if dir == home {
        "your home folder"
    } else if home.starts_with(dir) {
        "a folder that holds your home folder"
    } else {
        return Ok(());
    };
    bail!(
        "{} is {what}, which is too much to hand to an agent. Go to a project folder first, or name one with --project.",
        dir.display()
    )
}

pub struct Store {
    pub sessions: PathBuf,
}

/// An open session. The lock goes when this is dropped, or when the process dies.
#[derive(Debug)]
pub struct Session {
    pub id: String,
    pub dir: PathBuf,
    _lock: File,
}

impl Session {
    pub fn steps(&self) -> PathBuf {
        self.dir.join("steps.jsonl")
    }
    /// Something was said in it before.
    pub fn goes_on(&self) -> bool {
        fs::metadata(self.steps()).is_ok_and(|m| m.len() > 0)
    }
    pub fn files(&self) -> PathBuf {
        self.dir.join("files")
    }
}

/// Survives a new name and a new place on the same disk: the number of the folder there and when it was made.
fn identity(project: &Path) -> Option<String> {
    let meta = project.metadata().ok()?;
    let made = meta.created().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some(format!("{} {}", meta.ino(), made.as_nanos()))
}

/// What a list of sessions shows.
#[derive(Debug, Default)]
pub struct Seen {
    /// As the user called it, or from the first thing they asked for. Empty when nothing was said.
    pub title: String,
    /// Other conversations in it, begun with /new or from the start of the tape.
    pub also: Vec<String>,
    /// Without the root.
    pub steps: usize,
    /// What the user said, oldest first.
    pub prompts: Vec<String>,
}

fn short(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty());
    line.unwrap_or_default().chars().take(60).collect()
}

/// What the user calls the session in this folder.
fn name_of(dir: &Path) -> Option<String> {
    let mut text = String::new();
    let file = File::open(dir.join("name")).ok()?;
    file.take(1024).read_to_string(&mut text).ok()?;
    Some(plain(&text)).filter(|n| !n.is_empty())
}

/// One line without control characters, and not too long for a list.
fn plain(name: &str) -> String {
    let words: Vec<_> = name.split_whitespace().collect();
    let line = rw_tui::clean(&words.join(" "));
    line.chars()
        .take(LONGEST_NAME)
        .collect::<String>()
        .trim()
        .into()
}

/// What a folder takes on the disk. Links count as themselves, and a file with several names counts once.
pub fn size(dir: &Path) -> u64 {
    let (mut total, mut seen) = (0, HashSet::new());
    let mut left = vec![dir.to_path_buf()];
    while let Some(dir) = left.pop() {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            // Does not follow links.
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                left.push(entry.path());
            } else if meta.nlink() > 1 && !seen.insert((meta.dev(), meta.ino())) {
                continue;
            }
            total += meta.blocks() * 512;
        }
    }
    total
}

fn private_dir(path: &Path) -> Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .with_context(|| format!("cannot create {}", path.display()))
}

/// None if another process holds it.
fn lock(dir: &Path) -> Result<Option<File>> {
    let path = dir.join("lock");
    let open = File::options().create(true).append(true).open(&path);
    let file = open.with_context(|| format!("cannot open {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => {
            Err(e).with_context(|| format!("cannot lock {}", path.display()))
        }
    }
}

impl Store {
    pub fn of(project: &Path) -> Result<Self> {
        let data = data_dir()?;
        let store = Self::at(&data, project);
        if !store.dir().exists()
            && let Some(old) = store.moved_from(&data, project)
        {
            eprintln!(
                "This folder was {} before. Its sessions came along.",
                rw_tui::clean(&old.display().to_string())
            );
        }
        Ok(store)
    }

    fn dir(&self) -> &Path {
        self.sessions.parent().unwrap_or(&self.sessions)
    }

    /// Takes over the sessions of a folder that is gone and was this very one. Gives its old path.
    fn moved_from(&self, data: &Path, project: &Path) -> Option<PathBuf> {
        let me = identity(project)?;
        let was = |(dir, _): &(PathBuf, PathBuf)| {
            fs::read_to_string(dir.join("folder")).is_ok_and(|f| f.trim() == me)
        };
        let (dir, path) = gone(data).into_iter().find(was)?;
        self.adopt(&dir, project).ok()?;
        Some(path)
    }

    /// Makes the sessions in `dir` those of this project, which has none.
    fn adopt(&self, dir: &Path, project: &Path) -> Result<()> {
        let theirs = Store {
            sessions: dir.join("sessions"),
        };
        let open = theirs.ids().into_iter().find(|id| theirs.is_open(id));
        if let Some(id) = open {
            bail!("session {id} is open in another Rewind. Close that one first.");
        }
        // Fails when there is something in the new place already.
        fs::rename(dir, self.dir())
            .with_context(|| format!("cannot move the sessions to {}", self.dir().display()))?;
        self.sign(project, true)
    }

    /// `rewind sessions --from`: the user says that this project is the one that was at `old`.
    pub fn take_from(&self, data: &Path, old: &Path, project: &Path) -> Result<()> {
        let old = std::path::absolute(old)?;
        ensure!(
            !old.exists(),
            "{} is still there, and its sessions stay with it",
            old.display()
        );
        let found = gone(data).into_iter().find(|(_, path)| *path == old);
        let (dir, _) =
            found.with_context(|| format!("there are no sessions of {}", old.display()))?;
        ensure!(
            self.ids().is_empty(),
            "this project has sessions of its own already"
        );
        // Without any session there is nothing in it but the notes about the folder.
        let _ = fs::remove_dir_all(self.dir());
        self.adopt(&dir, project)
    }

    /// Notes which folder this is about.
    fn sign(&self, project: &Path, anew: bool) -> Result<()> {
        let write = |name: &str, text: &[u8]| -> Result<()> {
            let file = self.dir().join(name);
            if anew || !file.exists() {
                fs::write(&file, text)
                    .with_context(|| format!("cannot write {}", file.display()))?;
            }
            Ok(())
        };
        write("path", project.as_os_str().as_bytes())?;
        match identity(project) {
            Some(me) => write("folder", me.as_bytes()),
            None => Ok(()),
        }
    }

    pub fn at(data: &Path, project: &Path) -> Self {
        let name: String = project
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || "-_.".contains(c) {
                    c
                } else {
                    '_'
                }
            })
            .take(40)
            .collect();
        let hash = blake3::hash(project.as_os_str().as_bytes()).to_hex();
        let dir = data
            .join("projects")
            .join(format!("{name}-{}", &hash[..16]));
        Self {
            sessions: dir.join("sessions"),
        }
    }

    pub fn create(&self, project: &Path) -> Result<Session> {
        rw_layers::Layers::may_open(project)?;
        private_dir(&self.sessions)?;
        self.sign(project, false)?;
        let base = stamp();
        for n in 1..1000 {
            let id = if n == 1 {
                base.clone()
            } else {
                format!("{base}-{n}")
            };
            let dir = self.sessions.join(&id);
            match DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => {
                    let lock = lock(&dir)?.context("another Rewind took the new session")?;
                    return Ok(Session {
                        id,
                        dir,
                        _lock: lock,
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(e).with_context(|| format!("cannot create {}", dir.display()));
                }
            }
        }
        bail!(
            "cannot find a free session name in {}",
            self.sessions.display()
        )
    }

    /// The file with the steps of a session that exists.
    pub fn steps(&self, id: &str) -> Result<PathBuf> {
        let file = self.sessions.join(id).join("steps.jsonl");
        let good = !id.is_empty() && !id.starts_with('.') && !id.contains('/');
        if !good || !file.is_file() {
            if good && let Some((path, there)) = self.elsewhere(id) {
                let path = path.display();
                bail!(match there {
                    true =>
                        format!("session {id} belongs to another project. Open it there: cd {path}"),
                    false => format!(
                        "session {id} was made in {path}, which is gone. If this is the same project in a new place, take \
                         its sessions over with: rewind sessions --from {path}"
                    ),
                });
            }
            bail!("there is no session \"{id}\" for this project; `rewind sessions` lists them");
        }
        Ok(file)
    }

    /// The folder of another project with this session, and whether it is still there.
    fn elsewhere(&self, id: &str) -> Option<(PathBuf, bool)> {
        let projects = self.dir().parent()?;
        let has = |(dir, _): &(PathBuf, PathBuf)| {
            dir.join("sessions").join(id).join("steps.jsonl").is_file()
        };
        let (_, path) = all(projects).into_iter().find(has)?;
        let there = path.exists();
        Some((path, there))
    }

    pub fn open(&self, id: &str) -> Result<Session> {
        self.steps(id)?;
        let dir = self.sessions.join(id);
        let Some(lock) = lock(&dir)? else {
            bail!(
                "session {id} is open in another Rewind. Close that one, or start a new session with: rewind"
            );
        };
        Ok(Session {
            id: id.into(),
            dir,
            _lock: lock,
        })
    }

    /// Gives a session a name of the user's own, or takes it away with an empty one. Says what it is called now.
    pub fn rename(&self, id: &str, name: &str) -> Result<String> {
        self.steps(id)?;
        let dir = self.sessions.join(id);
        let (file, new) = (dir.join("name"), dir.join("name.new"));
        let name = plain(name);
        let done = match name.is_empty() {
            true => match fs::remove_file(&file) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                other => other,
            },
            false => fs::write(&new, &name).and_then(|()| fs::rename(&new, &file)),
        };
        done.with_context(|| format!("cannot write {}", file.display()))?;
        Ok(self.look(id)?.title)
    }

    /// Why a session has to stay. None when it can be deleted.
    pub fn stays(&self, id: &str) -> Option<&'static str> {
        if self.is_open(id) {
            return Some("it is open in another Rewind");
        }
        let backups = fs::read_dir(self.sessions.join(id).join("files/backups"));
        let applied = backups.is_ok_and(|mut d| d.next().is_some());
        // The old files of the project are in it.
        (applied && !self.all_applies_ended(id)).then_some(
            "an apply in it was cut off halfway. Put the files back first, with: rewind restore",
        )
    }

    /// Deletes a session with everything in it, and says how much room that made. Nothing outside its folder is touched,
    /// whatever links there are in it.
    pub fn delete(&self, id: &str) -> Result<u64> {
        self.steps(id)?;
        let dir = self.sessions.join(id);
        let is_link = |p: &Path| p.symlink_metadata().is_ok_and(|m| m.is_symlink());
        ensure!(
            !is_link(&dir) && !is_link(&dir.join("lock")),
            "session {id} is a link to somewhere else, so it was left alone"
        );
        if let Some(why) = self.stays(id) {
            bail!("session {id} was not deleted: {why}");
        }
        // Held until it is gone, so that nobody begins to use it.
        let Some(_lock) = lock(&dir)? else {
            bail!("session {id} was not deleted: it is open in another Rewind");
        };
        let room = size(&dir);
        // All at once for everybody else, also when removing takes a while or is cut off.
        let gone = self.sessions.join(format!("{GONE}{id}"));
        fs::rename(&dir, &gone).with_context(|| format!("cannot delete session {id}"))?;
        rw_layers::remove_folder(&gone)
            .with_context(|| format!("session {id} is deleted, but something of it is left"))?;
        Ok(room)
    }

    /// What was said in a session, read only as far as its prompts.
    pub fn look(&self, id: &str) -> Result<Seen> {
        let file = File::open(self.sessions.join(id).join("steps.jsonl"))?;
        let mut reader = BufReader::with_capacity(1 << 16, file);
        let mut seen = Seen::default();
        let mut said = Tree::default();
        let mut talks: Vec<String> = vec![];
        let (mut lines, mut line) = (0, vec![]);
        while {
            line.clear();
            reader.read_until(b'\n', &mut line)? > 0
        } {
            lines += 1;
            // The kind comes near the start; other steps can be large and are not taken apart.
            let head = &line[..line.len().min(200)];
            if !head.windows(13).any(|w| w == b"\"kind\":\"user\"") {
                continue;
            }
            let Ok(step) = serde_json::from_slice::<Step>(&line) else {
                continue;
            };
            if step.kind != StepKind::User {
                continue;
            }
            if step.layer.is_none()
                && let Some(text) = step.asked()
                && by_user(text)
            {
                seen.prompts.push(text.into());
            }
            if step.parent == Some(ROOT) {
                let steps = vec![step.clone()];
                let name = rw_engine::session_name(&Tree { steps });
                talks.push(name.unwrap_or_else(|| short(&step.title)));
            }
            said.steps.push(step);
        }
        seen.steps = lines - 1.min(lines);
        let first = || talks.iter().find(|t| !t.is_empty()).cloned();
        seen.title = rw_engine::session_name(&said)
            .or_else(first)
            .unwrap_or_default();
        if let Some(name) = name_of(&self.sessions.join(id)) {
            seen.title = name;
        }
        for talk in talks {
            if !talk.is_empty() && talk != seen.title && !seen.also.contains(&talk) {
                seen.also.push(talk);
            }
        }
        Ok(seen)
    }

    /// Ids with the time they were last written to, newest first.
    pub fn list(&self) -> Result<Vec<(String, SystemTime)>> {
        let entries = match fs::read_dir(&self.sessions) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => {
                return Err(e).with_context(|| format!("cannot read {}", self.sessions.display()));
            }
        };
        let mut all: Vec<_> = entries
            .flatten()
            .filter(|e| !e.file_name().as_bytes().starts_with(b"."))
            .filter_map(|e| {
                let at = e
                    .path()
                    .join("steps.jsonl")
                    .metadata()
                    .ok()?
                    .modified()
                    .ok()?;
                Some((e.file_name().into_string().ok()?, at))
            })
            .collect();
        all.sort_by(|a, b| (b.1, &b.0).cmp(&(a.1, &a.0)));
        Ok(all)
    }

    /// The newest session in which something was said.
    pub fn latest(&self) -> Result<Option<String>> {
        Ok(self.used()?.into_iter().next())
    }

    /// Those in which something was said, newest first.
    pub fn used(&self) -> Result<Vec<String>> {
        let all = self.list()?.into_iter().map(|s| s.0);
        Ok(all
            .filter(|id| self.lines(id).is_none_or(|n| n > 1))
            .collect())
    }

    /// 0, 1 for the root alone, or 2 for more. None when it cannot be read.
    fn lines(&self, id: &str) -> Option<usize> {
        let file = File::open(self.sessions.join(id).join("steps.jsonl")).ok()?;
        let mut reader = BufReader::new(file);
        let mut count = 0;
        while count < 2 {
            if reader.skip_until(b'\n').ok()? == 0 {
                break;
            }
            count += 1;
        }
        Some(count)
    }

    fn ids(&self) -> Vec<String> {
        let entries = fs::read_dir(&self.sessions).into_iter().flatten().flatten();
        entries
            .filter_map(|e| e.file_name().into_string().ok())
            .collect()
    }

    /// Removes sessions that a crash left behind before anything was said in them.
    pub fn sweep(&self) {
        for id in self.ids() {
            let dir = self.sessions.join(&id);
            let steps = dir.join("steps.jsonl");
            let old = |p: &Path| {
                let at = p.metadata().and_then(|m| m.modified());
                at.is_ok_and(|t| t.elapsed().is_ok_and(|age| age > FRESH))
            };
            if id.starts_with(GONE) {
                // Deleting it was cut off.
                if old(&dir) {
                    let _ = rw_layers::remove_folder(&dir);
                }
                continue;
            }
            let nothing = match steps.metadata() {
                Ok(m) => m.len() < 4096 && self.lines(&id).is_some_and(|n| n < 2) && old(&steps),
                Err(e) => e.kind() == std::io::ErrorKind::NotFound && old(&dir),
            };
            // The lock is held until it is gone, so that nobody begins to use it.
            if nothing
                && !holds_damaged(&dir)
                && let Ok(Some(_lock)) = lock(&dir)
            {
                let _ = fs::remove_dir_all(&dir);
            }
        }
    }

    /// Sessions that ever applied anything, newest first. Only these can hold an apply that was cut off.
    pub fn with_applies(&self) -> Result<Vec<String>> {
        let applied = |id: &String| {
            let backups = self.sessions.join(id).join("files/backups");
            fs::read_dir(backups).is_ok_and(|mut d| d.next().is_some())
        };
        let all = self.list()?.into_iter().map(|s| s.0);
        Ok(all.filter(applied).collect())
    }

    /// Whether the notes of every apply say that it came to an end, which saves opening the whole session to look. Not
    /// sure counts as no.
    pub fn all_applies_ended(&self, id: &str) -> bool {
        let Ok(backups) = fs::read_dir(self.sessions.join(id).join("files/backups")) else {
            return false;
        };
        backups.into_iter().all(|b| {
            let read = || {
                let text = match fs::read(b.ok()?.path().join("manifest.json")) {
                    // It is written before the first change, so that one never began.
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(true),
                    text => text.ok()?,
                };
                let note: serde_json::Value = serde_json::from_slice(&text).ok()?;
                Some(matches!(note["state"].as_str()?, "Applied" | "Undone"))
            };
            read().unwrap_or(false)
        })
    }

    pub fn is_open(&self, id: &str) -> bool {
        matches!(lock(&self.sessions.join(id)), Ok(None))
    }
}

/// Whether the steps of a session were damaged once, and a copy of all of them is kept in its folder.
pub fn holds_damaged(session: &Path) -> bool {
    let names = fs::read_dir(session).into_iter().flatten().flatten();
    names.into_iter().any(|e| {
        e.file_name()
            .as_bytes()
            .starts_with(b"steps.jsonl.damaged-")
    })
}

/// All projects that ever had a session: where Rewind keeps them, and where they were.
fn all(projects: &Path) -> Vec<(PathBuf, PathBuf)> {
    let entries = fs::read_dir(projects).into_iter().flatten().flatten();
    entries
        .filter_map(|e| {
            let path = fs::read(e.path().join("path")).ok()?;
            Some((e.path(), PathBuf::from(OsStr::from_bytes(&path))))
        })
        .collect()
}

/// Those whose folder is not there any more.
pub fn gone(data: &Path) -> Vec<(PathBuf, PathBuf)> {
    let mut all = all(&data.join("projects"));
    all.retain(|(_, path)| {
        matches!(path.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    });
    all
}

/// Now, as 20261225-191500 on the clock of the user.
fn stamp() -> String {
    jiff::Zoned::now().strftime("%Y%m%d-%H%M%S").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_too_much() {
        let home = Path::new("/home/me");
        for bad in ["/", "/home", "/home/me"] {
            assert!(refuse(Path::new(bad), home).is_err(), "{bad}");
        }
        for good in ["/home/me/x", "/home/meg", "/srv/x"] {
            refuse(Path::new(good), home).unwrap();
        }
    }

    #[test]
    fn stamps() {
        let s = stamp();
        let digits = s.bytes().filter(u8::is_ascii_digit).count();
        assert!(s.len() == 15 && digits == 14 && &s[8..9] == "-", "{s}");
    }

    const ROOT: &str = "{\"id\":0}\n";

    fn session(store: &Store, project: &Path, text: &str) -> String {
        let s = store.create(project).unwrap();
        fs::write(s.steps(), text).unwrap();
        s.id.clone()
    }

    #[test]
    fn sessions_without_a_word_are_not_the_latest() {
        let tmp = tempfile::tempdir().unwrap();
        let project = Path::new("/x/app");
        let store = Store::at(tmp.path(), project);
        let work = session(&store, project, &format!("{ROOT}{ROOT}"));
        let empty = session(&store, project, ROOT);
        let none = store.create(project).unwrap();
        assert_eq!(store.latest().unwrap(), Some(work.clone()));
        // Too young, and one is open.
        store.sweep();
        assert_eq!(store.ids().len(), 3);
        let long_ago = SystemTime::now() - Duration::from_secs(600);
        for id in store.ids() {
            for name in [".", "steps.jsonl"] {
                if let Ok(f) = File::open(store.sessions.join(&id).join(name)) {
                    f.set_modified(long_ago).unwrap();
                }
            }
        }
        // Cut back to nothing, as it was damaged.
        let damaged = session(&store, project, ROOT);
        let dir = store.sessions.join(&damaged);
        fs::write(dir.join("steps.jsonl.damaged-17"), "all of it").unwrap();
        let steps = File::open(dir.join("steps.jsonl")).unwrap();
        steps.set_modified(long_ago).unwrap();
        store.sweep();
        assert!(dir.exists());
        fs::remove_dir_all(dir).unwrap();
        let mut left = store.ids();
        left.sort();
        let mut want = vec![work.clone(), none.id.clone()];
        want.sort();
        assert_eq!(left, want, "{empty} should be gone");
        let dir = none.dir.clone();
        drop(none);
        store.sweep();
        assert!(!dir.exists());
        assert_eq!(store.ids(), [work]);
    }

    #[test]
    fn deleting_stays_in_the_folder_of_the_session() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let tmp = tempfile::tempdir().unwrap();
        let project = Path::new("/x/app");
        let store = Store::at(tmp.path(), project);
        let text = format!("{ROOT}{ROOT}");
        let id = session(&store, project, &text);
        let dir = store.sessions.join(&id);
        let mine = tmp.path().join("mine");
        fs::create_dir(&mine).unwrap();
        fs::write(mine.join("letter"), "dear").unwrap();
        symlink(&mine, dir.join("files")).unwrap();
        symlink(mine.join("letter"), dir.join("one")).unwrap();
        fs::create_dir(dir.join("deep")).unwrap();
        fs::write(dir.join("deep/big"), vec![1; 300_000]).unwrap();
        // As the kernel leaves them.
        fs::set_permissions(dir.join("deep"), fs::Permissions::from_mode(0o000)).unwrap();

        let open = store.open(&id).unwrap();
        let e = format!("{:#}", store.delete(&id).unwrap_err());
        assert!(e.contains("open in another"), "{e}");
        drop(open);
        store.delete(&id).unwrap();
        assert!(store.ids().is_empty(), "{:?}", store.ids());
        assert_eq!(fs::read_to_string(mine.join("letter")).unwrap(), "dear");

        // A session that is itself a link, one with a cut off apply, and names that lead elsewhere.
        fs::write(mine.join("steps.jsonl"), &text).unwrap();
        symlink(&mine, store.sessions.join("away")).unwrap();
        let half = session(&store, project, &text);
        let backup = store.sessions.join(&half).join("files/backups/1");
        fs::create_dir_all(&backup).unwrap();
        fs::write(backup.join("manifest.json"), "{\"state\":\"Applying\"}").unwrap();
        for (id, why) in [
            ("away", "is a link"),
            (half.as_str(), "rewind restore"),
            ("..", "there is no session"),
            ("../sessions", "there is no session"),
            ("nope", "there is no session"),
        ] {
            let e = format!("{:#}", store.delete(id).unwrap_err());
            assert!(e.contains(why), "{id}: {e}");
        }
        assert!(mine.join("letter").exists() && mine.join("steps.jsonl").exists());
        fs::write(backup.join("manifest.json"), "{\"state\":\"Applied\"}").unwrap();
        // One that was cut off while the old files were copied has changed nothing.
        fs::create_dir(backup.with_file_name("2")).unwrap();
        fs::write(backup.with_file_name("2").join("0"), "old").unwrap();
        store.delete(&half).unwrap();
    }

    #[test]
    fn a_name_of_ones_own_wins_until_it_is_taken_away() {
        let tmp = tempfile::tempdir().unwrap();
        let project = Path::new("/x/app");
        let store = Store::at(tmp.path(), project);
        let step = |id: u32, kind: &str, text: &str| {
            let messages = serde_json::json!([{"role": "user", "text": text}]);
            let parent = id.checked_sub(1);
            serde_json::json!({
                "id": id, "parent": parent, "run": 1, "kind": kind, "title": text, "messages": messages, "layer": null,
                "changes": [], "usage": {"input": 0, "output": 0, "cached": 0}, "at": 0, "took_ms": 0,
            })
            .to_string()
                + "\n"
        };
        let text = step(0, "root", "") + &step(1, "user", "fix the parser");
        let id = session(&store, project, &text);
        assert_eq!(store.look(&id).unwrap().title, "Fix the parser");
        let named = store.rename(&id, " The\n new\x1b[2J parser ").unwrap();
        assert!(
            named.starts_with("The new") && !named.contains(['\n', '\x1b']),
            "{named:?}"
        );
        assert_eq!(store.look(&id).unwrap().title, named);
        assert_eq!(store.look(&id).unwrap().also, ["Fix the parser"]);
        assert_eq!(
            store.rename(&id, "x".repeat(500).as_str()).unwrap().len(),
            LONGEST_NAME
        );
        assert_eq!(store.rename(&id, " ").unwrap(), "Fix the parser");
        assert!(store.rename("nope", "x").is_err());
    }

    #[test]
    fn a_project_that_moved_keeps_its_sessions() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let place = |name: &str| tmp.path().join(name);
        fs::create_dir(place("one")).unwrap();
        let id = session(&Store::at(&data, &place("one")), &place("one"), ROOT);
        // A copy is another project as long as the first one is there.
        fs::create_dir(place("copy")).unwrap();
        let copy = Store::at(&data, &place("copy"));
        assert_eq!(copy.moved_from(&data, &place("copy")), None);
        let e = format!("{:#}", copy.steps(&id).unwrap_err());
        assert!(e.contains("Open it there: cd") && e.contains("/one"), "{e}");
        assert!(
            copy.take_from(&data, &place("one"), &place("copy"))
                .is_err()
        );

        fs::rename(place("one"), place("two")).unwrap();
        assert_eq!(copy.moved_from(&data, &place("copy")), None);
        let e = format!("{:#}", copy.steps(&id).unwrap_err());
        assert!(e.contains("rewind sessions --from"), "{e}");
        let two = Store::at(&data, &place("two"));
        assert_eq!(two.moved_from(&data, &place("two")), Some(place("one")));
        two.open(&id).unwrap();
        assert!(gone(&data).is_empty());

        // To another disk, where nothing tells that it is the same.
        fs::remove_dir(place("two")).unwrap();
        copy.take_from(&data, &place("two"), &place("copy"))
            .unwrap();
        copy.open(&id).unwrap();
        assert!(
            copy.take_from(&data, &place("two"), &place("copy"))
                .is_err()
        );
    }

    #[test]
    fn sessions_are_apart_and_locked() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (Path::new("/x/app"), Path::new("/y/app"));
        let store = Store::at(tmp.path(), a);
        assert_ne!(store.sessions, Store::at(tmp.path(), b).sessions);
        assert_eq!(store.latest().unwrap(), None);

        let one = store.create(a).unwrap();
        let two = store.create(a).unwrap();
        assert_ne!(one.id, two.id);
        fs::write(one.steps(), "{}\n{}\n").unwrap();
        assert_eq!(store.latest().unwrap().as_ref(), Some(&one.id));
        assert!(store.is_open(&one.id));
        let e = store.open(&one.id).unwrap_err().to_string();
        assert!(e.contains("open in another"), "{e}");
        let id = one.id.clone();
        drop(one);
        assert!(!store.is_open(&id));
        store.open(&id).unwrap();
        for bad in ["", "..", "../x", "nope", &two.id] {
            assert!(store.open(bad).is_err(), "{bad}");
        }
    }
}
