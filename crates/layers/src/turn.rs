//! Sessions of one project know nothing of each other, but they change the same files. So there is one note per project
//! among the user's data. A session holds it, with its name in it, while it changes the project. A note that names a
//! session and is held by nobody tells of a crash.

use crate::{apply::Backups, fsx};
use anyhow::{Result, bail};
use rustix::fs::{FlockOperation, flock};
use std::{
    ffi::{OsStr, OsString},
    fs::{self, DirBuilder, File},
    io::{Read, Seek, Write},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, MetadataExt},
    },
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// Most applies are over in less.
const PATIENCE: Duration = Duration::from_secs(1);

pub struct Turns {
    /// None where the note would lie in the project itself.
    pub note: Option<PathBuf>,
    data: PathBuf,
}

/// The right to change the project. The note stays unless `done` is called.
#[derive(Default)]
pub struct Turn {
    note: Option<(PathBuf, File)>,
    /// It tells of the crash of another session.
    keep: bool,
}

impl Turn {
    pub fn done(self) {
        if let (Some((path, _held)), false) = (self.note, self.keep) {
            let _ = fs::remove_file(path);
        }
    }
}

impl Turns {
    pub fn new(project: &Path, data: &Path, home: &Path, vars: &[(OsString, OsString)]) -> Turns {
        let set = vars.iter().find(|(k, _)| k == "XDG_DATA_HOME");
        let dir = set.map(|(_, v)| PathBuf::from(v));
        let dir = dir.filter(|d| d.is_absolute());
        let dir = dir.unwrap_or_else(|| home.join(".local/share"));
        let name = &fsx::hash(project.as_os_str().as_bytes())[..24];
        let note = dir.join("rewind/applying").join(name);
        Turns {
            note: Some(note).filter(|n| !n.starts_with(project)),
            data: data.into(),
        }
    }

    /// Wait for our turn, and refuse it when another session stopped in the middle of its own. To `repair` is always
    /// allowed. Where there can be no note, going on without is better than never applying.
    pub fn take(&self, repair: bool) -> Result<Turn> {
        let Some(path) = &self.note else {
            return Ok(Turn::default());
        };
        if let Some(dir) = path.parent() {
            let _ = DirBuilder::new().recursive(true).mode(0o700).create(dir);
        }
        let Some(mut file) = hold(path, true)? else {
            return Ok(Turn::default());
        };
        let keep = self.cut_off(&mut file)?;
        if keep && !repair {
            bail!(CUT_OFF);
        }
        if !keep {
            file.set_len(0)?;
            file.write_all(self.data.as_os_str().as_bytes())?;
        }
        Ok(Turn {
            note: Some((path.clone(), file)),
            keep,
        })
    }

    /// An error when another session stopped in the middle of an apply.
    pub fn check(&self) -> Result<()> {
        if let Some(path) = &self.note
            && let Some(mut file) = hold(path, false)?
            && self.cut_off(&mut file)?
        {
            bail!(CUT_OFF);
        }
        Ok(())
    }

    fn cut_off(&self, note: &mut File) -> Result<bool> {
        let mut data = vec![];
        note.read_to_end(&mut data)?;
        note.rewind()?;
        let data = Path::new(OsStr::from_bytes(&data));
        let backups = Backups {
            dir: data.join("backups"),
        };
        // An error means that the session was deleted, and with it the way back.
        let half = || backups.interrupted().is_ok_and(|list| !list.is_empty());
        Ok(data.is_absolute() && data != self.data && half())
    }
}

const CUT_OFF: &str = "an apply in another session was cut off half way, so this project is a mix of old and new files; \
                       put them back first with: rewind restore";

/// The note, locked. None when there is none, or it cannot be made.
fn hold(path: &Path, create: bool) -> Result<Option<File>> {
    let start = Instant::now();
    loop {
        let open = File::options()
            .read(true)
            .write(true)
            .create(create)
            .truncate(false)
            .open(path);
        let Ok(file) = open else {
            return Ok(None);
        };
        if flock(&file, FlockOperation::NonBlockingLockExclusive).is_ok() {
            // The one who had it may have removed it before we got the lock.
            let id = |m: fs::Metadata| (m.dev(), m.ino());
            if fs::symlink_metadata(path).map(id).ok() == Some(id(file.metadata()?)) {
                return Ok(Some(file));
            }
            continue;
        }
        if start.elapsed() > PATIENCE {
            bail!(
                "another session is changing the files of this project right now; try again soon"
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
