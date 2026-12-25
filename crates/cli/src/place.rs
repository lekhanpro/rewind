//! Where things are: the project, and its sessions in the data folder.
//!
//! <data>/projects/<name>-<hash>/path                     the project's path
//! <data>/projects/<name>-<hash>/sessions/<id>/lock       held while the session is open
//!                                            /steps.jsonl  the tree
//!                                            /files/       the layers

use crate::config::{data_dir, home};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::{self, DirBuilder, File, TryLockError},
    os::unix::{ffi::OsStrExt, fs::DirBuilderExt},
    path::{Path, PathBuf},
    time::SystemTime,
};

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
    pub fn files(&self) -> PathBuf {
        self.dir.join("files")
    }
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
        Ok(Self::at(&data_dir()?, project))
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
        private_dir(&self.sessions)?;
        let note = self.sessions.with_file_name("path");
        if !note.exists() {
            fs::write(&note, project.as_os_str().as_bytes())?;
        }
        let base = stamp(rw_core::now_ms() / 1000);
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
        ensure!(
            !id.is_empty() && !id.starts_with('.') && !id.contains('/') && file.is_file(),
            "there is no session \"{id}\" for this project; `rewind sessions` lists them"
        );
        Ok(file)
    }

    pub fn open(&self, id: &str) -> Result<Session> {
        self.steps(id)?;
        let dir = self.sessions.join(id);
        let Some(lock) = lock(&dir)? else {
            bail!(
                "session {id} is open in another Rewind. Close that one, or start another with --new."
            );
        };
        Ok(Session {
            id: id.into(),
            dir,
            _lock: lock,
        })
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

    pub fn latest(&self) -> Result<Option<String>> {
        Ok(self.list()?.into_iter().next().map(|s| s.0))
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

    pub fn is_open(&self, id: &str) -> bool {
        matches!(lock(&self.sessions.join(id)), Ok(None))
    }
}

/// Seconds since the epoch as 20261225-191500, in UTC. Sorts by time.
fn stamp(secs: u64) -> String {
    // Days to date, from "chrono-Compatible Low-Level Date Algorithms" by Howard Hinnant.
    let (days, s) = (secs / 86400 + 719_468, secs % 86400);
    let era = days / 146_097;
    let doe = days % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        s / 3600,
        s / 60 % 60,
        s % 60
    )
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
        assert_eq!(stamp(0), "19700101-000000");
        assert_eq!(stamp(951_782_400), "20000229-000000");
        assert_eq!(stamp(1_798_226_100), "20261225-191500");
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
        fs::write(one.steps(), "").unwrap();
        assert_eq!(store.latest().unwrap().as_ref(), Some(&one.id));
        assert!(store.is_open(&one.id));
        let e = store.open(&one.id).unwrap_err().to_string();
        assert!(e.contains("--new"), "{e}");
        let id = one.id.clone();
        drop(one);
        assert!(!store.is_open(&id));
        store.open(&id).unwrap();
        for bad in ["", "..", "../x", "nope", &two.id] {
            assert!(store.open(bad).is_err(), "{bad}");
        }
    }
}
