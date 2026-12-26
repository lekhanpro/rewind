//! Where a script runs while we go on. In Rewind that is a process of its own: QuickJS can break off a loop, but not a
//! single search through a long text, and it is written in C. The process can do nothing but answer us, and it can be
//! killed at any moment. A program that did not call [`script_process`] runs scripts on a thread instead.

use crate::js::{Call, End, Limits, Machine};
use crate::library::Library;
use crate::script::{Script, ScriptError};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{BufRead, Write};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinHandle};
use tokio::time::Instant;

const WORD: &str = "--workflow-script";
/// What a script gets beyond its time when the engine cannot break it off, before it is ended from outside.
const GRACE: Duration = Duration::from_secs(1);

static READY: AtomicBool = AtomicBool::new(false);

/// To be called first in `main`. From then on this program runs each script in a process of its own, which is the same
/// program started again: there this call does not return.
pub fn script_process() {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|a| a == WORD) && args.next().is_none() {
        // The main thread can have a small stack.
        let thread = std::thread::Builder::new().stack_size(crate::js::THREAD_STACK);
        let served = thread.spawn(|| std::process::exit(i32::from(serve().is_err())));
        let _ = served.map(|t| t.join());
        std::process::exit(1);
    }
    READY.store(true, Ordering::Relaxed);
}

/// An answer for the script.
#[derive(Debug, Serialize, Deserialize)]
pub struct Settle {
    pub id: u32,
    pub answer: Result<Value, String>,
    pub spent: u64,
}

/// What a script did until it waited again.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Turn {
    pub calls: Vec<Call>,
    pub ignored: Vec<String>,
    pub end: Option<End>,
}

impl Turn {
    fn of(machine: &mut Machine) -> Turn {
        Turn {
            calls: machine.calls(),
            ignored: machine.ignored(),
            end: machine.end(),
        }
    }

    fn broken(error: ScriptError) -> Turn {
        Turn {
            end: Some(Err(error)),
            ..Turn::default()
        }
    }
}

/// How a script is to be run.
#[derive(Clone, Copy)]
pub struct Play<'a> {
    pub script: &'a Script,
    pub args: Option<&'a Value>,
    pub budget: Option<u64>,
    pub limits: Limits,
}

/// A script at work. It ends when this is dropped.
pub struct Player {
    file: String,
    answers: mpsc::UnboundedSender<Settle>,
    turns: mpsc::UnboundedReceiver<Turn>,
    /// Turns that are to come. While there are any, the script can still ask for more.
    due: u32,
    until: Instant,
    limits: Limits,
    stop: Stop,
}

enum Stop {
    Thread(Arc<AtomicBool>),
    Process(AbortHandle),
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Player {
    /// Has to be called inside a tokio runtime.
    pub fn start(play: Play, library: Arc<Library>) -> Result<Player> {
        Self::on(play, library, READY.load(Ordering::Relaxed))
    }

    fn on(play: Play, library: Arc<Library>, process: bool) -> Result<Player> {
        let (answers, get) = mpsc::unbounded_channel();
        let (tell, turns) = mpsc::unbounded_channel();
        let stop = match process {
            true => Stop::Process(in_process(play, library, get, tell)?),
            false => Stop::Thread(on_thread(play, library, get, tell)?),
        };
        Ok(Player {
            file: play.script.file.clone(),
            answers,
            turns,
            due: 1,
            until: Self::until(play.limits),
            limits: play.limits,
            stop,
        })
    }

    /// Later than the script is ended where it runs, so this only counts when that did not work.
    fn until(limits: Limits) -> Instant {
        Instant::now() + limits.busy + GRACE * 3
    }

    pub fn stop(&self) {
        match &self.stop {
            Stop::Thread(stop) => stop.store(true, Ordering::Relaxed),
            // The process is killed when its task is gone.
            Stop::Process(task) => task.abort(),
        }
    }

    /// The script computes, so there is a turn to come.
    pub fn busy(&self) -> bool {
        self.due > 0
    }

    pub fn settle(&mut self, id: u32, answer: Result<Value, String>, spent: u64) {
        if self.due == 0 {
            self.until = Self::until(self.limits);
        }
        self.due += 1;
        let _ = self.answers.send(Settle { id, answer, spent });
    }

    /// The next one, when there is one to come. Nothing is lost when this is dropped halfway.
    pub async fn turn(&mut self) -> Turn {
        let turn = match tokio::time::timeout_at(self.until, self.turns.recv()).await {
            Ok(Some(turn)) => turn,
            Ok(None) => Turn::broken(broken(&self.file, "it stopped by itself")),
            Err(_) => Turn::broken(late(&self.file, self.limits)),
        };
        self.due -= 1;
        self.until = Self::until(self.limits);
        turn
    }
}

fn late(file: &str, limits: Limits) -> ScriptError {
    let message = format!(
        "The script computed for more than {} seconds at one place without waiting for an agent, so it was ended. Look for \
         a search through a very long text or list.",
        limits.busy.as_secs_f32()
    );
    ScriptError::at(file, "", 0, message)
}

fn broken(file: &str, why: &str) -> ScriptError {
    let message = format!("The script engine broke off: {why}");
    ScriptError::at(file, "", 0, message)
}

fn on_thread(
    play: Play,
    library: Arc<Library>,
    mut get: mpsc::UnboundedReceiver<Settle>,
    tell: mpsc::UnboundedSender<Turn>,
) -> Result<Arc<AtomicBool>> {
    let stop = Arc::new(AtomicBool::new(false));
    let (script, args) = (play.script.clone(), play.args.cloned());
    let (budget, limits, stopped) = (play.budget, play.limits, stop.clone());
    let thread = std::thread::Builder::new()
        .name("workflow".into())
        .stack_size(crate::js::THREAD_STACK);
    thread.spawn(move || {
        let from = script.group.clone();
        let find =
            Box::new(move |which: &str, path: bool| library.inner(which, path, from.as_deref()));
        let machine = Machine::start(&script, args.as_ref(), budget, limits, find, stopped);
        let mut machine = match machine {
            Ok(machine) => machine,
            Err(e) => return drop(tell.send(Turn::broken(e))),
        };
        loop {
            let turn = Turn::of(&mut machine);
            let over = turn.end.is_some();
            if tell.send(turn).is_err() || over {
                return;
            }
            let Some(s) = get.blocking_recv() else {
                return;
            };
            machine.settle(s.id, &s.answer, s.spent);
        }
    })?;
    Ok(stop)
}

// ---------------------------------------------------------------- between the two processes: lines of JSON

#[derive(Debug, Serialize, Deserialize)]
struct Source {
    file: String,
    source: String,
    group: Option<String>,
}

impl Source {
    fn of(script: &Script) -> Source {
        Source {
            file: script.file.clone(),
            source: script.source.to_string(),
            group: script.group.clone(),
        }
    }

    fn script(self) -> Result<Script> {
        let mut script = Script::parse(&self.file, &self.source)?;
        script.group = self.group;
        Ok(script)
    }
}

/// To the process.
#[derive(Debug, Serialize, Deserialize)]
enum Tell {
    Start {
        script: Source,
        /// As text, since null is something else than nothing.
        args: Option<String>,
        budget: Option<u64>,
        limits: Limits,
    },
    Settle(Settle),
    /// The answer to `Hear::Find`.
    Found(Result<Source, String>),
}

/// From the process.
#[derive(Debug, Serialize, Deserialize)]
enum Hear {
    /// It wants an inner workflow, and cannot read files itself.
    Find {
        which: String,
        path: bool,
    },
    Turn(Turn),
}

fn in_process(
    play: Play,
    library: Arc<Library>,
    mut get: mpsc::UnboundedReceiver<Settle>,
    tell: mpsc::UnboundedSender<Turn>,
) -> Result<AbortHandle> {
    let runtime = tokio::runtime::Handle::try_current()?;
    // Still this very program when an update has replaced the file.
    let itself = Path::new("/proc/self/exe");
    let program = match itself.exists() {
        true => itself.into(),
        false => std::env::current_exe()?,
    };
    let mut child = Command::new(program)
        .arg0(std::env::args_os().next().unwrap_or_default())
        .arg(WORD)
        // Keys and other secrets are often in there.
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("The process for the script could not be started")?;
    let start = Tell::Start {
        script: Source::of(play.script),
        args: play.args.map(Value::to_string),
        budget: play.budget,
        limits: play.limits,
    };
    let (file, group) = (play.script.file.clone(), play.script.group.clone());
    let limits = play.limits;
    let task = runtime.spawn(async move {
        let find = |which: String, path: bool| {
            let (library, group) = (library.clone(), group.clone());
            tokio::task::spawn_blocking(move || library.inner(&which, path, group.as_deref()))
        };
        let why = match converse(&mut child, start, find, &mut get, &tell).await {
            Ok(true) => return,
            Ok(false) => match child.wait().await {
                Ok(status) if status.signal() == Some(libc::SIGALRM) => None,
                Ok(status) => Some(format!("its process ended with {status}")),
                Err(e) => Some(e.to_string()),
            },
            Err(e) => Some(format!("{e:#}")),
        };
        let error = why.map_or_else(|| late(&file, limits), |why| broken(&file, &why));
        let _ = tell.send(Turn::broken(error));
    });
    Ok(task.abort_handle())
}

/// Passes on what the two have to say to each other. False when the process ended before the script did.
async fn converse(
    child: &mut Child,
    start: Tell,
    find: impl Fn(String, bool) -> JoinHandle<Result<Script>>,
    get: &mut mpsc::UnboundedReceiver<Settle>,
    tell: &mpsc::UnboundedSender<Turn>,
) -> Result<bool> {
    let mut to = child.stdin.take().context("no way in")?;
    let mut from = BufReader::new(child.stdout.take().context("no way out")?);
    let mut say = start;
    loop {
        // Fails when the process is gone, which reading tells better.
        let _ = to.write_all(&json_line(&say)?).await;
        let mut line = vec![];
        if from.read_until(b'\n', &mut line).await? == 0 {
            return Ok(false);
        }
        say = match serde_json::from_slice(&line)? {
            Hear::Find { which, path } => {
                let found = find(which, path).await?;
                let found = found.map(|s| Source::of(&s));
                Tell::Found(found.map_err(|e| format!("{e:#}")))
            }
            Hear::Turn(turn) => {
                let over = turn.end.is_some();
                if tell.send(turn).is_err() || over {
                    return Ok(true);
                }
                match get.recv().await {
                    Some(s) => Tell::Settle(s),
                    None => return Ok(true),
                }
            }
        };
    }
}

fn json_line(value: &impl Serialize) -> serde_json::Result<Vec<u8>> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    Ok(line)
}

// ---------------------------------------------------------------- inside the process

/// None when Rewind is gone.
fn hear() -> Result<Option<Tell>> {
    let mut line = vec![];
    std::io::stdin().lock().read_until(b'\n', &mut line)?;
    match line.is_empty() {
        true => Ok(None),
        false => Ok(Some(serde_json::from_slice(&line)?)),
    }
}

fn tell(what: &Hear) -> Result<()> {
    let mut out = std::io::stdout().lock();
    out.write_all(&json_line(what)?)?;
    Ok(out.flush()?)
}

fn serve() -> Result<()> {
    confine();
    let Some(Tell::Start {
        script,
        args,
        budget,
        limits,
    }) = hear()?
    else {
        return Ok(());
    };
    let script = script.script()?;
    let args: Option<Value> = args.map(|a| serde_json::from_str(&a)).transpose()?;
    let find = Box::new(|which: &str, path: bool| {
        let which = which.into();
        tell(&Hear::Find { which, path })?;
        match hear()? {
            Some(Tell::Found(Ok(source))) => source.script(),
            Some(Tell::Found(Err(why))) => anyhow::bail!(why),
            _ => std::process::exit(0),
        }
    });
    // The kernel ends us when the engine did not, also when nobody is there any more to do it.
    let seconds = (limits.busy + GRACE).as_secs_f32().ceil() as u32;
    // SAFETY: takes a number and has no other effect than the signal.
    let alarm = |seconds| unsafe { libc::alarm(seconds) };
    alarm(seconds);
    let machine = Machine::start(
        &script,
        args.as_ref(),
        budget,
        limits,
        find,
        Default::default(),
    );
    let mut machine = match machine {
        Ok(machine) => machine,
        Err(e) => return tell(&Hear::Turn(Turn::broken(e))),
    };
    loop {
        let turn = Turn::of(&mut machine);
        alarm(0);
        let over = turn.end.is_some();
        tell(&Hear::Turn(turn))?;
        match hear()? {
            Some(Tell::Settle(s)) if !over => {
                alarm(seconds);
                machine.settle(s.id, &s.answer, s.spent);
            }
            _ => return Ok(()),
        }
    }
}

/// Leaves this process nothing but reading and writing what is open, which is the way to Rewind, and memory. Where the
/// kernel does not know this, it is still a process of its own.
#[doc(hidden)]
pub fn confine() {
    // SAFETY: plain system calls, and `program` points to `filter`, which lives until the end.
    unsafe {
        libc::syscall(libc::SYS_close_range, 3, libc::c_uint::MAX, 0);
        libc::signal(libc::SIGALRM, libc::SIG_DFL);
        let none = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        libc::setrlimit(libc::RLIMIT_CORE, &none);
        libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
        let filter = filter();
        if !filter.is_empty() {
            let program = libc::sock_fprog {
                len: filter.len() as u16,
                filter: filter.as_ptr().cast_mut(),
            };
            let (mode, all) = (
                libc::SECCOMP_SET_MODE_FILTER,
                libc::SECCOMP_FILTER_FLAG_TSYNC,
            );
            libc::syscall(libc::SYS_seccomp, mode, all, &program);
        }
    }
}

#[cfg(target_arch = "x86_64")]
const ARCH: Option<u32> = Some(0xC000_003E);
#[cfg(target_arch = "aarch64")]
const ARCH: Option<u32> = Some(0xC000_00B7);
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
const ARCH: Option<u32> = None;

/// Everything that is not named fails.
const ALLOWED: &[libc::c_long] = &[
    libc::SYS_read,
    libc::SYS_readv,
    libc::SYS_write,
    libc::SYS_writev,
    libc::SYS_mmap,
    libc::SYS_munmap,
    libc::SYS_mremap,
    libc::SYS_mprotect,
    libc::SYS_madvise,
    libc::SYS_brk,
    libc::SYS_futex,
    libc::SYS_getrandom,
    libc::SYS_clock_gettime,
    libc::SYS_gettimeofday,
    libc::SYS_setitimer,
    #[cfg(target_arch = "x86_64")]
    libc::SYS_alarm,
    libc::SYS_sigaltstack,
    libc::SYS_rt_sigprocmask,
    libc::SYS_rt_sigreturn,
    libc::SYS_restart_syscall,
    libc::SYS_sched_yield,
    libc::SYS_exit,
    libc::SYS_exit_group,
];

fn filter() -> Vec<libc::sock_filter> {
    let Some(arch) = ARCH else {
        return vec![];
    };
    let op = |code: u32, k: u32, jt: u8, jf: u8| libc::sock_filter {
        code: code as u16,
        jt,
        jf,
        k,
    };
    // Places in struct seccomp_data: the number of the call at 0, the kind of machine at 4.
    let load = |at: u32| op(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, at, 0, 0);
    let equal = |k, jt, jf| op(libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K, k, jt, jf);
    let ret = |k: u32| op(libc::BPF_RET | libc::BPF_K, k, 0, 0);
    let refuse = ret(libc::SECCOMP_RET_ERRNO | libc::EPERM as u32);
    let mut out = vec![load(4), equal(arch, 1, 0), refuse, load(0)];
    for call in ALLOWED {
        out.extend([equal(*call as u32, 0, 1), ret(libc::SECCOMP_RET_ALLOW)]);
    }
    out.push(refuse);
    out
}
