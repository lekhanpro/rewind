//! Runs bwrap and makes sure nothing it started outlives the call.

use crate::{confine::Confine, limits};
use anyhow::{Context, Result, bail};
use rustix::{
    io::{FdFlags, fcntl_setfd},
    process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal},
};
use rw_core::{CancellationToken, ExecResult, Stream};
use std::{
    collections::VecDeque,
    ffi::OsString,
    os::fd::{AsRawFd, BorrowedFd, OwnedFd},
    process::Stdio,
    sync::{OnceLock, mpsc as sync_mpsc},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, unix::AsyncFd},
    net::unix::pipe,
    process::{Child, ChildStderr, ChildStdout, Command},
    runtime::Handle,
    sync::{mpsc, oneshot},
    time::{sleep, timeout},
};

const KEEP: usize = 64 << 10;
const DEFAULT_TIMEOUT: u64 = 600;

type Job = Box<dyn FnOnce() + Send>;

/// --die-with-parent is tied to the thread that started bwrap, and the runtime may end its threads at any time.
/// So one thread that never ends starts them all.
async fn spawn(mut command: Command) -> Result<Child> {
    static SPAWNER: OnceLock<sync_mpsc::Sender<Job>> = OnceLock::new();
    let jobs = SPAWNER.get_or_init(|| {
        let (tx, rx) = sync_mpsc::channel::<Job>();
        std::thread::spawn(move || rx.into_iter().for_each(|job| job()));
        tx
    });
    let (tx, rx) = oneshot::channel();
    let runtime = Handle::current();
    let job = move || {
        let _context = runtime.enter();
        let _ = tx.send(command.spawn());
    };
    if jobs.send(Box::new(job)).is_err() {
        bail!("the thread that starts commands is gone");
    }
    rx.await?.context("cannot start bwrap; is it installed?")
}

/// The first process inside. When it dies the kernel kills everything else in there, daemons included.
struct Init(AsyncFd<OwnedFd>);

impl Init {
    fn kill(&self) {
        let _ = pidfd_send_signal(self.0.get_ref(), Signal::KILL);
    }
}

impl Drop for Init {
    fn drop(&mut self) {
        self.kill();
    }
}

pub struct Launch {
    /// Goes in front of bwrap, see `limits::scope`.
    pub prefix: Vec<String>,
    /// For bwrap.
    pub args: Vec<OsString>,
    pub confine: Confine,
}

/// `over` comes back when the command has used too much of something, with the reason.
pub async fn run(
    launch: Launch,
    over: impl Future<Output = String>,
    timeout_secs: u64,
    out: mpsc::Sender<(Stream, String)>,
    cancel: CancellationToken,
) -> Result<ExecResult> {
    let (status, theirs) = std::io::pipe()?;
    let fd = theirs.as_raw_fd();
    let scoped = !launch.prefix.is_empty();
    let mut words = launch.prefix.into_iter().chain(["bwrap".into()]);
    let mut command = Command::new(words.next().unwrap_or_default());
    let confine = launch.confine;
    command
        .args(words)
        .arg("--json-status-fd")
        .arg(fd.to_string())
        .args(launch.args)
        .env_clear()
        .envs(limits::environment())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    // SAFETY: only makes system calls, which is allowed between fork and exec. `theirs` moves into the closure,
    // so the descriptor is open whenever it runs.
    unsafe {
        command.pre_exec(move || {
            confine.enter()?;
            let fd = BorrowedFd::borrow_raw(theirs.as_raw_fd());
            Ok(fcntl_setfd(fd, FdFlags::empty())?)
        });
    }
    let mut child = spawn(command).await?;
    let mut pump = Pump {
        stdout: child.stdout.take(),
        stderr: child.stderr.take(),
        status: Some(pipe::Receiver::from_owned_fd(status.into())?),
        report: String::new(),
        init: None,
        halves: Default::default(),
        kept: Kept::default(),
        out: Some(out),
    };
    let limit = match timeout_secs {
        0 => DEFAULT_TIMEOUT,
        n => n,
    };
    let mut why = None;
    let (ended, timed_out) = tokio::select! {
        _ = pump.run() => (true, false),
        reason = over => {
            why = Some(reason);
            (false, false)
        }
        _ = cancel.cancelled() => (false, false),
        _ = sleep(Duration::from_secs(limit)) => (false, true),
    };
    if !ended {
        // bwrap names the init process as soon as it exists. Without that name it could slip away.
        let _ = timeout(Duration::from_millis(500), async {
            while pump.init.is_none() && pump.step().await {}
        })
        .await;
        if let Some(init) = &pump.init {
            init.kill();
        }
        let _ = child.start_kill();
        pump.out = None;
        let _ = timeout(Duration::from_secs(1), pump.run()).await;
    }
    let exit = timeout(Duration::from_secs(5), child.wait()).await;
    // Its overlay must be gone before the next command mounts the same layer.
    if let Some(init) = &pump.init {
        init.kill();
        let _ = timeout(Duration::from_secs(5), init.0.readable()).await;
    }
    let mut output = pump.kept.finish();
    if let Some(why) = why {
        output.push_str(&format!("\n[stopped: {why}]\n"));
    }
    if !ended {
        return Ok(ExecResult {
            code: None,
            output,
            timed_out,
        });
    }
    exit.context("bwrap did not exit")??;
    let code = pump
        .report
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .find_map(|v| v["exit-code"].as_i64());
    if code.is_none() && scoped && pump.init.is_some() {
        // The memory limit took the sandbox itself. That happens when files in /tmp fill it.
        output.push_str("\n[killed, most likely because it ran out of the memory it may use]\n");
        return Ok(ExecResult {
            code: None,
            output,
            timed_out: false,
        });
    }
    let Some(code) = code else {
        bail!("the sandbox did not start: {}", output.trim());
    };
    Ok(ExecResult {
        code: Some(code as i32),
        output,
        timed_out: false,
    })
}

struct Pump {
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
    status: Option<pipe::Receiver>,
    report: String,
    init: Option<Init>,
    /// The start of a character whose rest has not arrived.
    halves: [Vec<u8>; 2],
    kept: Kept,
    out: Option<mpsc::Sender<(Stream, String)>>,
}

impl Pump {
    /// Until every pipe is closed. That happens soon after the command ends, because bwrap takes what is left in the
    /// sandbox down with it.
    async fn run(&mut self) {
        while self.step().await {}
    }

    async fn step(&mut self) -> bool {
        let (mut a, mut b, mut c) = ([0; 16 << 10], [0; 16 << 10], [0; 1024]);
        tokio::select! {
            Some(n) = read(&mut self.stdout, &mut a) => self.emit(Stream::Out, &a[..n]).await,
            Some(n) = read(&mut self.stderr, &mut b) => self.emit(Stream::Err, &b[..n]).await,
            Some(n) = read(&mut self.status, &mut c) => {
                self.report.push_str(&String::from_utf8_lossy(&c[..n]));
                if self.init.is_none() {
                    self.init = self.find_init();
                }
            }
            else => return false,
        }
        true
    }

    fn find_init(&self) -> Option<Init> {
        let first = self.report.split_once('\n')?.0;
        let report: serde_json::Value = serde_json::from_str(first).ok()?;
        let pid = Pid::from_raw(report["child-pid"].as_i64()?.try_into().ok()?)?;
        let fd = pidfd_open(pid, PidfdFlags::empty()).ok()?;
        // SAFETY: an OwnedFd always gives the same descriptor and keeps it open until dropped.
        Some(Init(unsafe { AsyncFd::register(fd) }.ok()?))
    }

    async fn emit(&mut self, stream: Stream, data: &[u8]) {
        let half = &mut self.halves[(stream == Stream::Err) as usize];
        half.extend_from_slice(data);
        let text = decode(half, data.is_empty());
        if text.is_empty() {
            return;
        }
        self.kept.push(&text);
        // A listener that stopped listening must not hold up the command.
        if let Some(out) = &self.out
            && !matches!(
                timeout(Duration::from_secs(2), out.send((stream, text))).await,
                Ok(Ok(()))
            )
        {
            self.out = None;
        }
    }
}

/// Reads once. Gives 0 at the end, and None ever after.
async fn read<R: AsyncRead + Unpin>(from: &mut Option<R>, buf: &mut [u8]) -> Option<usize> {
    let n = from.as_mut()?.read(buf).await.unwrap_or(0);
    if n == 0 {
        *from = None;
    }
    Some(n)
}

/// Takes the whole characters out of `buf`. With `all` a broken end is taken too.
fn decode(buf: &mut Vec<u8>, all: bool) -> String {
    let whole = match std::str::from_utf8(buf) {
        Err(e) if !all && buf.len() - e.valid_up_to() < 4 && e.error_len().is_none() => {
            e.valid_up_to()
        }
        // Broken in the middle: only the last few bytes can still become a character.
        Err(_) if !all => {
            let tail = (1..4.min(buf.len()))
                .find(|n| buf[buf.len() - n] >= 0xC0)
                .filter(|n| {
                    std::str::from_utf8(&buf[buf.len() - n..])
                        .is_err_and(|e| e.error_len().is_none())
                });
            buf.len() - tail.unwrap_or(0)
        }
        _ => buf.len(),
    };
    let rest = buf.split_off(whole);
    let text = String::from_utf8_lossy(buf).into_owned();
    *buf = rest;
    text
}

/// The start and the end of the output; the middle is dropped when it is huge.
#[derive(Default)]
struct Kept {
    head: String,
    tail: VecDeque<u8>,
    dropped: usize,
}

impl Kept {
    fn push(&mut self, text: &str) {
        let mut cut = KEEP.saturating_sub(self.head.len()).min(text.len());
        if !self.tail.is_empty() || self.dropped > 0 {
            cut = 0;
        }
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        self.head.push_str(&text[..cut]);
        self.tail.extend(&text.as_bytes()[cut..]);
        let extra = self.tail.len().saturating_sub(KEEP);
        self.tail.drain(..extra);
        self.dropped += extra;
    }

    fn finish(mut self) -> String {
        // Do not start in the middle of a character.
        while self.dropped > 0 && self.tail.front().is_some_and(|b| b & 0xC0 == 0x80) {
            self.tail.pop_front();
            self.dropped += 1;
        }
        let tail = String::from_utf8_lossy(self.tail.make_contiguous()).into_owned();
        if self.dropped > 0 {
            self.head
                .push_str(&format!("\n[... {} bytes left out ...]\n", self.dropped));
        }
        self.head + &tail
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn characters_split_between_reads_survive() {
        let mut buf = "aé".as_bytes()[..2].to_vec();
        assert_eq!(decode(&mut buf, false), "a");
        buf.push(0xA9);
        assert_eq!(decode(&mut buf, false), "é");
        buf.extend(b"\xff\xffok\xe2\x82");
        assert_eq!(decode(&mut buf, false), "\u{fffd}\u{fffd}ok");
        assert_eq!(decode(&mut buf, true), "\u{fffd}");
    }

    #[test]
    fn huge_output_keeps_both_ends() {
        let mut kept = Kept::default();
        kept.push("first ");
        for _ in 0..KEEP {
            kept.push("éé");
        }
        kept.push(" last");
        let all = kept.finish();
        assert!(all.starts_with("first ") && all.ends_with(" last"));
        assert!(all.contains("bytes left out") && all.len() < 3 * KEEP);
    }
}
