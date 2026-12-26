//! Runs bwrap and makes sure nothing it started outlives the call.

use crate::{confine::Confine, limits, service::Net};
use anyhow::{Context, Result, bail};
use rustix::{
    io::{FdFlags, fcntl_dupfd_cloexec, fcntl_setfd},
    process::{
        Pid, PidfdFlags, Signal, WaitId, WaitIdOptions, pidfd_open, pidfd_send_signal, waitid,
    },
};
use rw_core::{CancellationToken, ExecResult, Stream};
use std::{
    collections::{HashSet, VecDeque},
    ffi::OsString,
    io::{self, Write},
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd},
        unix::process::CommandExt,
    },
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    process::Stdio,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU32, Ordering},
        mpsc as sync_mpsc,
    },
    time::{Duration, Instant, SystemTime},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, unix::AsyncFd},
    net::unix::pipe,
    process::{Child, ChildStderr, ChildStdout, Command},
    runtime::Handle,
    sync::{mpsc, oneshot},
    time::{sleep, timeout},
};

#[cfg(test)]
#[path = "process_tests.rs"]
mod lives;

const KEEP: usize = 64 << 10;
const DEFAULT_TIMEOUT: u64 = 600;

type Job = Box<dyn FnOnce() + Send>;

/// --die-with-parent is tied to the thread that started bwrap, and the runtime may end its threads at any time.
/// So one thread that never ends starts them all.
async fn spawn(mut command: Command, held: Held) -> Result<(Hold, Child)> {
    static SPAWNER: OnceLock<sync_mpsc::Sender<Job>> = OnceLock::new();
    let jobs = SPAWNER.get_or_init(|| {
        let (tx, rx) = sync_mpsc::channel::<Job>();
        std::thread::spawn(move || {
            let mut guard = None;
            for job in rx {
                watch_over(&mut guard);
                // If this thread ended, everything it has started would end with it.
                let _ = catch_unwind(AssertUnwindSafe(job));
            }
        });
        tx
    });
    let (tx, rx) = oneshot::channel();
    let runtime = Handle::current();
    let job = move || {
        let _context = runtime.enter();
        // Held before it starts, as `spawn` can fail with the process running, when the runtime is going away. And when
        // nobody waits for it any more, it is dropped right here.
        let mut hold = Hold(Some(held));
        let _ = tx.send(command.spawn().map(|child| {
            let pid = child.id().and_then(|p| Pid::from_raw(p as i32));
            if let Some(held) = &mut hold.0 {
                held.outer = pid.and_then(handle);
            }
            (hold, child)
        }));
    };
    if jobs.send(Box::new(job)).is_err() {
        bail!("the thread that starts commands is gone");
    }
    rx.await?.context("cannot start bwrap; is it installed?")
}

/// The start of a word that is in the command line of every sandbox of this process.
fn mark() -> &'static str {
    static MARK: OnceLock<String> = OnceLock::new();
    MARK.get_or_init(|| {
        let now = SystemTime::UNIX_EPOCH.elapsed().unwrap_or_default();
        format!("by-{}-{:x}-", std::process::id(), now.as_nanos())
    })
}

/// Reads the mark, waits until the other end of the pipe is closed, and kills what has the mark until there is nothing
/// for a while. The shell does all of it itself, so that it also works when the machine has no room for more.
const GUARD: &str = r#"
trap '' HUP INT QUIT TERM
IFS= read -r mark && [ -n "$mark" ] || exit
while read -r _; do :; done
clean=0 turn=0
while [ $clean -lt 3 ] && [ $turn -lt 200 ]; do
  clean=$((clean+1)) turn=$((turn+1))
  for p in /proc/[0-9]*; do
    read -r name <$p/comm || continue
    case $name in bwrap|systemd-run) ;; *) continue;; esac
    line=; IFS= read -r line <$p/cmdline
    case $line in *"$mark"*) kill -9 ${p#/proc/} && clean=0;; esac
  done
  sleep 0.1
done
"#;

/// bwrap is two processes. The outer one ends with Rewind. The inner one sees to that only when it has made all its
/// mounts; until then it would wait for the outer one for ever, or go on and run the command. After a kill -9 nothing
/// of Rewind is there to end it, so a small shell stays beside it that does.
fn watch_over(guard: &mut Option<std::process::Child>) {
    if let Some(old) = guard
        && matches!(old.try_wait(), Ok(None))
    {
        return;
    }
    let start = || {
        let path = std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into());
        let mut command = std::process::Command::new("/bin/sh");
        command
            .args(["-c", GUARD])
            .current_dir("/")
            .env_clear()
            .env("PATH", path)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: only makes system calls. Its own session, so that it does not go with the terminal.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                keep_ours();
                Ok(())
            });
        }
        let mut child = command.spawn()?;
        if let Some(pipe) = &mut child.stdin {
            pipe.write_all(format!("{}\n", mark()).as_bytes())?;
        }
        io::Result::Ok(child)
    };
    *guard = start().ok();
}

/// Between fork and exec: what Rewind got from whoever started it is not for others. Kernels before 5.11 cannot do it.
fn keep_ours() {
    // SAFETY: only sets a flag on descriptors, so that they are closed by the exec.
    unsafe {
        libc::syscall(
            libc::SYS_close_range,
            3,
            libc::c_uint::MAX,
            libc::CLOSE_RANGE_CLOEXEC,
        );
    }
}

/// A sandbox ends when this is dropped, however far it has come and whatever becomes of the runtime.
struct Hold(Option<Held>);

struct Held {
    /// A word of its command line that no other has.
    mark: String,
    /// The process that we started.
    outer: Option<(Pid, OwnedFd)>,
    /// Let go when the sandbox and its mounts are gone.
    _keep: Box<dyn Send>,
}

impl Hold {
    /// Ends it, and comes back when it is gone. That goes on when nobody waits.
    fn end(&mut self) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        if let Some(mut held) = self.0.take() {
            let work = move || {
                held.end();
                drop(held);
                drop(tx);
            };
            let _ = std::thread::Builder::new().spawn(work);
        }
        rx
    }

    /// It is gone already.
    fn over(&mut self) {
        self.0 = None;
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        drop(self.end());
    }
}

impl Held {
    /// The outer process is stopped first. So it can neither make the inner one now nor clear it away, and that is found
    /// as its child, even when it is ending already but still has its mounts.
    fn end(&mut self) {
        let until = Instant::now() + Duration::from_secs(60);
        let marked = |p| words(p).iter().any(|w| *w == self.mark.as_bytes());
        let me = Pid::from_raw(std::process::id() as i32);
        let known = self.outer.take();
        // One that nobody could tell us about is our child all the same, and nobody else clears it away.
        let lost = known.is_none();
        let find = || processes().find(|p| marked(*p) && parent(*p) == me);
        if let Some((pid, outer)) = known.or_else(|| find().and_then(handle)) {
            let _ = pidfd_send_signal(&outer, Signal::STOP);
            let look = WaitIdOptions::STOPPED | WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
            // An error means that it is gone.
            if waitid(WaitId::PidFd(outer.as_fd()), look).is_ok() {
                end_all(until, |p| parent(p) == Some(pid));
            }
            let _ = pidfd_send_signal(&outer, Signal::KILL);
            wait_until(&outer, until);
            if lost {
                let clear = WaitIdOptions::EXITED | WaitIdOptions::NOHANG;
                let _ = waitid(WaitId::PidFd(outer.as_fd()), clear);
            }
        }
        // Somebody else may have killed the outer one.
        end_all(until, marked);
    }
}

fn handle(pid: Pid) -> Option<(Pid, OwnedFd)> {
    let fd = pidfd_open(pid, PidfdFlags::empty()).ok()?;
    Some((pid, fd))
}

fn processes() -> impl Iterator<Item = Pid> {
    let all = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    all.filter_map(|e| Pid::from_raw(e.file_name().to_str()?.parse().ok()?))
}

/// The command line of a process.
fn words(pid: Pid) -> Vec<Vec<u8>> {
    let line = std::fs::read(format!("/proc/{}/cmdline", pid.as_raw_nonzero()));
    let line = line.unwrap_or_default();
    line.split(|b| *b == 0).map(Into::into).collect()
}

fn parent(pid: Pid) -> Option<Pid> {
    let about = std::fs::read(format!("/proc/{}/stat", pid.as_raw_nonzero())).ok()?;
    let about = String::from_utf8_lossy(&about);
    // The name in front may hold anything.
    let mut rest = about.rsplit_once(')')?.1.split_whitespace();
    rest.nth(1)?.parse().ok().and_then(Pid::from_raw)
}

/// Until the process is gone.
fn wait_until(process: &OwnedFd, until: Instant) {
    let left = until.saturating_duration_since(Instant::now());
    let mut poll = libc::pollfd {
        fd: process.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one descriptor, which is open.
    unsafe { libc::poll(&mut poll, 1, left.as_millis() as i32) };
}

/// Ends every process that is one of ours, and waits until they are gone and their mounts with them.
fn end_all(until: Instant, ours: impl Fn(Pid) -> bool) {
    let mut done = HashSet::new();
    loop {
        let mut found = vec![];
        for pid in processes().filter(|p| !done.contains(p) && ours(*p)) {
            // Looked at again through a handle, as the number may belong to another by now.
            if let Some((_, fd)) = handle(pid)
                && ours(pid)
            {
                let _ = pidfd_send_signal(&fd, Signal::KILL);
                found.push((pid, fd));
            }
        }
        for (pid, process) in &found {
            wait_until(process, until);
            // One that nobody clears away yet is still in the list.
            done.insert(*pid);
        }
        if found.is_empty() || Instant::now() > until {
            return;
        }
    }
}

/// The first process inside. When it dies the kernel kills everything else in there, daemons included.
pub struct Init(AsyncFd<OwnedFd>);

impl Init {
    /// None once it is gone.
    pub fn pid(&self) -> Option<i32> {
        let about = format!("/proc/self/fdinfo/{}", self.0.get_ref().as_raw_fd());
        let about = std::fs::read_to_string(about).ok()?;
        let pid = about.lines().find_map(|l| l.strip_prefix("Pid:"))?;
        pid.trim().parse().ok().filter(|p| *p > 0)
    }

    pub fn kill(&self) {
        let _ = pidfd_send_signal(self.0.get_ref(), Signal::KILL);
    }

    /// Until it is gone, and its mounts with it. False when that takes too long.
    pub async fn gone(&self) -> bool {
        let gone = timeout(Duration::from_secs(5), self.0.readable()).await;
        gone.is_ok()
    }
}

impl Drop for Init {
    fn drop(&mut self) {
        self.kill();
    }
}

/// End what an earlier Rewind left running on the session in `data`, in case nobody else could. Nothing of ours may run
/// on the session yet.
pub fn end_leftovers(data: &Path) {
    use std::os::unix::ffi::OsStrExt;
    let mut data = data.as_os_str().as_bytes().to_vec();
    data.push(b'/');
    let until = Instant::now() + Duration::from_secs(5);
    end_all(until, |pid| {
        let words = words(pid);
        words[0].ends_with(b"bwrap") && words.iter().any(|w| w.starts_with(&data))
    });
}

pub struct Launch {
    /// Goes in front of bwrap, see `limits::scope`.
    pub prefix: Vec<String>,
    /// For bwrap.
    pub args: Vec<OsString>,
    pub confine: Confine,
    /// Whether everything else on the machine goes first.
    pub nice: bool,
    /// The most bytes one file may have.
    pub largest_file: Option<u64>,
    /// The network to be in, instead of one of its own or that of the machine.
    pub net: Option<Arc<Net>>,
}

/// A sandbox that has just been started.
pub struct Started {
    pub child: Child,
    /// Where bwrap reports, first of all the init process.
    status: pipe::Receiver,
    pub scoped: bool,
    hold: Hold,
}

/// Room between the descriptors that a program is given and those that are moved there.
const HIGH: i32 = 64;

/// `fds` become 8, 9 and so on inside.
pub async fn start(launch: Launch, stdin: Stdio, fds: Vec<OwnedFd>) -> Result<Started> {
    start_with(Box::new(()), launch, stdin, fds).await
}

async fn start_with(
    keep: Box<dyn Send>,
    mut launch: Launch,
    stdin: Stdio,
    fds: Vec<OwnedFd>,
) -> Result<Started> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    if launch.net.is_some() {
        // Otherwise it would leave it for an empty one. Without it, the command does not start at all.
        let own = launch.args.iter().position(|a| a == "--unshare-net");
        launch
            .args
            .remove(own.context("this command has the network of the machine")?);
    }
    let net = launch.net;
    let (status, theirs) = std::io::pipe()?;
    let theirs = fcntl_dupfd_cloexec(theirs, HIGH)?;
    let fds: Vec<OwnedFd> = (fds.iter())
        .map(|fd| fcntl_dupfd_cloexec(fd, HIGH))
        .collect::<Result<_, _>>()?;
    let fd = theirs.as_raw_fd();
    let scoped = !launch.prefix.is_empty();
    let mut words = launch.prefix.into_iter().chain(["bwrap".into()]);
    let mut command = Command::new(words.next().unwrap_or_default());
    let confine = launch.confine;
    let nice = launch.nice;
    let largest = launch.largest_file;
    let held = Held {
        mark: format!("{}{}", mark(), COUNT.fetch_add(1, Ordering::Relaxed)),
        outer: None,
        _keep: keep,
    };
    let me = std::process::id() as i32;
    command
        .args(words)
        // bwrap forgets it at once. It is there to be found.
        .args(["--setenv", "REWIND", &held.mark, "--unsetenv", "REWIND"])
        .arg("--json-status-fd")
        .arg(fd.to_string())
        .args(launch.args)
        .env_clear()
        .envs(limits::environment())
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    // SAFETY: only makes system calls, which is allowed between fork and exec. The descriptors move into the closure,
    // so they are open whenever it runs. Those of `confine` may be closed by `dup2`, but are not needed any more.
    unsafe {
        command.pre_exec(move || {
            if let Some(net) = &net {
                net.join()?;
            }
            confine.enter()?;
            if nice {
                libc::setpriority(libc::PRIO_PROCESS, 0, 5);
            }
            if let Some(rlim) = largest {
                let limit = libc::rlimit {
                    rlim_cur: rlim,
                    rlim_max: rlim,
                };
                libc::setrlimit(libc::RLIMIT_FSIZE, &limit);
            }
            // systemd-run does not look after itself. bwrap does, but not whether it is too late.
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0);
            if libc::getppid() != me {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            keep_ours();
            for (n, fd) in fds.iter().enumerate() {
                if libc::dup2(fd.as_raw_fd(), 8 + n as i32) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            let fd = BorrowedFd::borrow_raw(theirs.as_raw_fd());
            Ok(fcntl_setfd(fd, FdFlags::empty())?)
        });
    }
    let status = pipe::Receiver::from_owned_fd(status.into())?;
    let (hold, child) = spawn(command, held).await?;
    Ok(Started {
        child,
        status,
        scoped,
        hold,
    })
}

impl Started {
    /// The process whose end takes everything in the sandbox with it. None when the sandbox did not start.
    pub async fn init(&mut self) -> Option<Init> {
        let (mut report, mut buf) = (String::new(), [0; 1024]);
        loop {
            let n = self.status.read(&mut buf).await.ok().filter(|n| *n > 0)?;
            report.push_str(&String::from_utf8_lossy(&buf[..n]));
            if report.contains('\n') {
                return find_init(&report);
            }
        }
    }

    /// Ends it, whether `init` is known already or not, and waits until its mounts are gone.
    pub async fn end(&mut self, init: Option<Init>) {
        if let Some(init) = init {
            init.kill();
            if init.gone().await {
                self.hold.over();
            }
        }
        let _ = self.child.start_kill();
        let _ = self.hold.end().await;
        let _ = timeout(Duration::from_secs(5), self.child.wait()).await;
    }
}

/// `over` comes back when the command has used too much of something, with the reason.
pub async fn run(
    launch: Launch,
    over: impl Future<Output = String>,
    timeout_secs: u64,
    out: mpsc::Sender<(Stream, String)>,
    cancel: CancellationToken,
) -> Result<ExecResult> {
    run_with((), launch, over, timeout_secs, out, cancel).await
}

/// The same, and `keep` is dropped only when the sandbox is gone, with its mounts, even if the caller stops waiting.
pub async fn run_with(
    keep: impl Send + 'static,
    launch: Launch,
    over: impl Future<Output = String>,
    timeout_secs: u64,
    out: mpsc::Sender<(Stream, String)>,
    cancel: CancellationToken,
) -> Result<ExecResult> {
    let started = start_with(Box::new(keep), launch, Stdio::null(), vec![]).await?;
    let (mut child, scoped, mut hold) = (started.child, started.scoped, started.hold);
    let mut pump = Pump {
        stdout: child.stdout.take(),
        stderr: child.stderr.take(),
        status: Some(started.status),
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
        match &pump.init {
            Some(init) => init.kill(),
            None => drop(hold.end().await),
        }
        let _ = child.start_kill();
        pump.out = None;
        let _ = timeout(Duration::from_secs(1), pump.run()).await;
    }
    let exit = timeout(Duration::from_secs(5), child.wait()).await;
    // Its overlay must be gone before the next command mounts the same layer.
    if let Some(init) = &pump.init {
        init.kill();
        if init.gone().await && exit.is_ok() {
            hold.over();
        }
    }
    let _ = hold.end().await;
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
    let exit = exit.context("bwrap did not exit")??;
    let code = pump
        .report
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .find_map(|v| v["exit-code"].as_i64());
    // It ends with 1 when it could not make the sandbox.
    if code.is_none() && scoped && pump.init.is_some() && exit.code() != Some(1) {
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
                    self.init = find_init(&self.report);
                }
            }
            else => return false,
        }
        true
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

fn find_init(report: &str) -> Option<Init> {
    let first = report.split_once('\n')?.0;
    let report: serde_json::Value = serde_json::from_str(first).ok()?;
    let pid = Pid::from_raw(report["child-pid"].as_i64()?.try_into().ok()?)?;
    let fd = pidfd_open(pid, PidfdFlags::empty()).ok()?;
    // SAFETY: an OwnedFd always gives the same descriptor and keeps it open until dropped.
    Some(Init(unsafe { AsyncFd::register(fd) }.ok()?))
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
