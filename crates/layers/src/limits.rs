//! Keeps a runaway command from taking the machine down, without any privileges.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::{process::Command, sync::OnceCell, time::timeout};

/// What one command, with all it starts, may use. 0 means no limit. The defaults are meant to stop accidents and not
/// to get in the way of a large build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Processes and threads.
    pub processes: u32,
    /// Bytes of memory, files in /dev/shm included. Where the systemd user session cannot enforce this for all processes
    /// together, it holds for each one alone.
    pub memory: u64,
    /// Bytes of new or changed files that a layer may hold, caches included. Checked many times a second, and never
    /// more than nine tenths of what is free. A step that goes over it is given up, so that its files are gone at once.
    pub disk: u64,
}

impl Default for Limits {
    fn default() -> Self {
        let info = fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let total = info
            .lines()
            .find_map(|l| l.strip_prefix("MemTotal:")?.split_whitespace().next())
            .and_then(|n| n.parse::<u64>().ok())
            .unwrap_or(0);
        Limits {
            processes: 8192,
            memory: total * 1024 / 4 * 3,
            disk: 64 << 30,
        }
    }
}

impl Limits {
    /// Shell code for inside the sandbox. A limit that is lower already stays.
    pub fn script(&self, scope: bool) -> String {
        let mut out = String::new();
        if self.processes > 0 {
            // dash calls it -p.
            let n = self.processes;
            out += &format!("ulimit -u {n} 2>/dev/null || ulimit -p {n} 2>/dev/null; ");
        }
        if self.memory > 0 && !scope {
            // Not -v: many runtimes reserve far more addresses than they use.
            out += &format!("ulimit -d {} 2>/dev/null; ", self.memory / 1024);
        }
        out
    }
}

/// The command to put in front of bwrap so that it runs in a control group of its own with `limits`. None when there
/// is no systemd user session that can do it.
pub async fn scope(limits: &Limits) -> Option<Vec<String>> {
    static WORKS: OnceCell<Option<Vec<String>>> = OnceCell::const_new();
    if limits.memory == 0 {
        return None;
    }
    let mut out = WORKS.get_or_init(probe).await.clone()?;
    out.push(format!("--property=MemoryMax={}", limits.memory));
    // Room to push out what is not in use, but not to grind the machine down.
    out.push(format!("--property=MemorySwapMax={}", limits.memory / 4));
    if limits.processes > 0 {
        // Some more for the sandbox itself, so that the shell sees its own limit first.
        out.push(format!("--property=TasksMax={}", limits.processes + 64));
    }
    out.push("--".into());
    Some(out)
}

async fn probe() -> Option<Vec<String>> {
    // The second for versions before 254, which do not expand variables in a scope.
    for extra in [Some("--expand-environment=no"), None] {
        let mut words: Vec<String> = [
            "systemd-run",
            "--user",
            "--scope",
            "--quiet",
            "--collect",
            // One process that is too large should die, not the whole command.
            "--property=OOMPolicy=continue",
        ]
        .map(String::from)
        .into();
        words.extend(extra.map(String::from));
        let show = "cat /sys/fs/cgroup$(cut -d: -f3- /proc/self/cgroup)/memory.max";
        let mut test = Command::new(&words[0]);
        test.args(&words[1..])
            .args(["--property=MemoryMax=1G", "--", "sh", "-c", show])
            .env_clear()
            .envs(environment())
            .stdin(Stdio::null())
            .kill_on_drop(true);
        if let Ok(Ok(out)) = timeout(Duration::from_secs(3), test.output()).await
            && out.stdout.trim_ascii() == b"1073741824"
        {
            return Some(words);
        }
    }
    None
}

/// All that bwrap and systemd-run get to see of our environment. Commands can read bwrap's in /proc/1.
pub fn environment() -> Vec<(&'static str, String)> {
    let mut out = vec![];
    if let Ok(path) = std::env::var("PATH") {
        out.push(("PATH", path));
    }
    let runtime = format!("/run/user/{}", rustix::process::getuid().as_raw());
    if Path::new(&runtime).is_dir() {
        out.push(("XDG_RUNTIME_DIR", runtime));
    }
    out
}

/// Watches how much the folders of a command take.
#[derive(Clone)]
pub struct Disk {
    /// All on one disk.
    dirs: Vec<PathBuf>,
    /// Free at the start.
    start: u64,
    /// The most they may hold. None for no limit.
    room: Option<u64>,
}

/// With less than this free, a fast program can fill the disk between two looks. Then no single file may be larger than
/// what there is room for.
const TIGHT: u64 = 20 << 30;

impl Disk {
    pub fn new(dirs: Vec<PathBuf>, limit: u64) -> Disk {
        let start = dirs.first().and_then(|d| free(d));
        Disk {
            dirs,
            start: start.unwrap_or(0),
            room: start.filter(|_| limit > 0).map(|s| limit.min(s / 10 * 9)),
        }
    }

    /// The largest file that the kernel lets the command write.
    pub fn largest_file(&self) -> Option<u64> {
        self.room.filter(|_| self.start < TIGHT)
    }

    /// Comes back when they hold more than they may, with the reason.
    pub async fn watch(&self) -> String {
        let Some(room) = self.room else {
            return std::future::pending().await;
        };
        // A disk with little room is full in no time.
        let (pause, share) = if self.start < TIGHT {
            (25, 4)
        } else {
            (200, 20)
        };
        let pause = Duration::from_millis(pause);
        // Adding up many files is slow, so it gets a small share of the time. When the disk says that it could be too much
        // it is done at once. It may say so late or never: on btrfs its numbers change only twice a minute, and others may
        // free as much as the command takes.
        let (mut next, mut due) = (room / 2, Instant::now());
        loop {
            tokio::time::sleep(pause).await;
            let gone = self.gone();
            let begin = Instant::now();
            if gone < next && begin < due {
                continue;
            }
            let me = self.clone();
            let found = tokio::task::spawn_blocking(move || me.look()).await;
            due = Instant::now() + begin.elapsed() * share;
            match found.unwrap_or(Err(0)) {
                Ok(why) => return why,
                Err(used) => next = gone + room.saturating_sub(used) / 2 + 1,
            }
        }
    }

    /// The same once the command is over.
    pub fn over(&self) -> Option<String> {
        self.room?;
        self.look().ok()
    }

    fn gone(&self) -> u64 {
        let now = self.dirs.first().and_then(|d| free(d));
        now.map_or(0, |n| self.start.saturating_sub(n))
    }

    /// Why it is too much, or how much it is.
    fn look(&self) -> Result<String, u64> {
        let room = self.room.unwrap_or(u64::MAX);
        let (mut used, mut largest) = (0, (0, PathBuf::new()));
        for dir in &self.dirs {
            used += size(dir, dir, &mut largest);
        }
        let left = self.start.saturating_sub(self.gone());
        // The second happens with files that were deleted while they are still being written.
        // A file that was cut at the limit is just as large.
        if used < room / 100 * 99 && left >= self.start / 50 {
            return Err(used);
        }
        let mb = |n: u64| n.div_ceil(1 << 20);
        let most = match largest {
            (n, path) if n > used / 2 => {
                format!(", most of it {} with {} MB", path.display(), mb(n))
            }
            _ => String::new(),
        };
        Ok(format!(
            "its files take more than {} MB of disk space{most}",
            mb(room)
        ))
    }
}

fn free(dir: &Path) -> Option<u64> {
    let s = rustix::fs::statvfs(dir).ok()?;
    Some(s.f_bavail * s.f_frsize)
}

/// Bytes on disk below `dir`, as far as it can be read, and the largest file with its path below `top`.
fn size(top: &Path, dir: &Path, largest: &mut (u64, PathBuf)) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let (mut total, mut todo) = (0, vec![dir.to_path_buf()]);
    while let Some(dir) = todo.pop() {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            let bytes = meta.blocks() * 512;
            total += bytes;
            if meta.is_dir() {
                todo.push(entry.path());
            } else if bytes > largest.0 {
                let path = entry.path();
                *largest = (bytes, path.strip_prefix(top).unwrap_or(&path).into());
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On btrfs the numbers of the disk change only every half a minute, so they cannot be what the limit rests on.
    #[tokio::test]
    async fn a_file_that_grows_is_noticed_whatever_the_disk_says() {
        let dir = tempfile::tempdir().unwrap();
        let disk = Disk::new(vec![dir.path().into()], 8 << 20);
        let file = dir.path().join("big");
        fs::write(&file, vec![7; 2 << 20]).unwrap();
        assert_eq!(disk.over(), None);
        let grow = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            fs::write(&file, vec![7; 12 << 20]).unwrap();
            std::future::pending::<()>().await;
        };
        let why = tokio::select! {
            why = timeout(Duration::from_secs(5), disk.watch()) => why.expect("noticed"),
            () = grow => unreachable!(),
        };
        assert!(why.contains("more than 8 MB"), "{why}");
        assert!(disk.over().is_some());
    }
}
