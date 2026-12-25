//! Keeps a runaway command from taking the machine down, without any privileges.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{process::Command, sync::OnceCell, time::timeout};

/// What one command, with all it starts, may use. 0 means no limit. The defaults are meant to stop accidents and not
/// to get in the way of a large build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Processes and threads.
    pub processes: u32,
    /// Bytes of memory, files in /tmp included. Where the systemd user session cannot enforce this for all processes
    /// together, it holds for each one alone.
    pub memory: u64,
    /// Bytes of new or changed files that a layer may hold, caches included. Checked a few times a second, and never
    /// more than nine tenths of what is free.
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

/// Comes back when `dirs`, all on one disk, hold more than they may, with the reason.
pub async fn disk(dirs: Vec<PathBuf>, limit: u64) -> String {
    let free = || {
        let s = rustix::fs::statvfs(&dirs[0]).ok()?;
        Some(s.f_bavail * s.f_frsize)
    };
    let (Some(start), true) = (free(), limit > 0) else {
        return std::future::pending().await;
    };
    let room = limit.min(start / 10 * 9);
    // Adding up the files is slow, so it is done only when the disk says that it could be too much.
    let mut next = room / 2;
    loop {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let Some(now) = free() else { continue };
        let gone = start.saturating_sub(now);
        if gone < next {
            continue;
        }
        let list = dirs.clone();
        let used = tokio::task::spawn_blocking(move || list.iter().map(|d| size(d)).sum::<u64>());
        let used = used.await.unwrap_or(0);
        // The second happens with files that were deleted while they are still being written.
        if used > room || now < start / 50 {
            return format!(
                "its files take more than {} MB of disk space",
                room.div_ceil(1 << 20)
            );
        }
        next = gone + (room - used) / 2 + 1;
    }
}

/// Bytes on disk below `dir`, as far as it can be read.
fn size(dir: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let (mut total, mut todo) = (0, vec![dir.to_path_buf()]);
    while let Some(dir) = todo.pop() {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            total += meta.blocks() * 512;
            if meta.is_dir() {
                todo.push(entry.path());
            }
        }
    }
    total
}
