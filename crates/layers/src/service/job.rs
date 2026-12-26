//! Programs that a run starts and leaves running, such as a development server, and the network they share with the
//! commands of that run.
//!
//! The network is one of its own: it reaches nothing but the programs in it, so two runs can use the same port at the
//! same time. It is kept by the two descriptors alone and is gone with this process. Nothing outside gets in, except
//! through a port that `Net::open` offers on this machine. Nothing gets out, except through a `gate::Door`.

use super::*;
use rustix::process::getpid;
use std::{
    collections::{HashSet, VecDeque},
    io,
    os::fd::{AsRawFd, FromRawFd, RawFd},
    sync::{OnceLock, Weak},
    time::Instant,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, copy_bidirectional},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
};

#[cfg(test)]
#[path = "job_tests.rs"]
mod tests;

/// What is kept of the output of one program.
const KEEP: usize = 256 << 10;
/// More than this in a second and the program has to wait before it can print more.
pub(super) const FLOOD: usize = 8 << 20;
/// What one such program may use, if that is not less already.
const MEMORY: u64 = 4 << 30;
const DISK: u64 = 8 << 30;
const PROCESSES: u32 = 2048;
/// Sockets of each kind that are made at once.
const SOCKETS: usize = 8;
/// Connections through one open port at the same time.
const CONNECTIONS: usize = 256;

/// It waits until its files are right. Then everything goes into one pipe, in the order it was printed.
const HOLD: &str = "IFS= read -r _ || exit 1\nexec </dev/null 2>&1\nexport PYTHONUNBUFFERED=1\n";

/// A network with nothing in it but what is started in it.
pub struct Net {
    /// The user namespace that it belongs to.
    user: OwnedFd,
    net: OwnedFd,
    /// Ready to be connected in there, for the old and the new kind of address.
    spare: Mutex<[Vec<OwnedFd>; 2]>,
}

/// A port of a `Net` that is offered on this machine for as long as this lives.
pub struct Opened {
    pub port: u16,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Opened {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Net {
    pub async fn new() -> Result<Arc<Net>> {
        let words = [
            "--unshare-user",
            "--unshare-net",
            "--unshare-pid",
            "--die-with-parent",
            "--new-session",
            "--ro-bind",
            "/",
            "/",
            "--",
            "/bin/sh",
            "-c",
            // By the time it answers, the network is ready.
            "read -r x; echo ready; read -r x",
        ];
        let launch = Launch {
            prefix: vec![],
            args: words.iter().map(Into::into).collect(),
            confine: Confine::new(false),
            nice: false,
            largest_file: None,
            net: None,
        };
        let mut started = process::start(launch, Stdio::piped(), vec![]).await?;
        let init = timeout(PATIENCE, started.init()).await.ok().flatten();
        let made = async {
            let init = init.as_ref().context("the sandbox did not start")?;
            let (to, from) = (started.child.stdin.as_mut(), started.child.stdout.as_mut());
            let (to, from) = to.zip(from).context("internal error: it has no pipes")?;
            to.write_all(b"\n").await?;
            let mut answer = String::new();
            let read = async { BufReader::new(from).read_line(&mut answer).await };
            timeout(PATIENCE, read)
                .await
                .context("it takes too long")??;
            ensure!(answer == "ready\n", "it ended too early");
            let pid = init.pid().context("it is gone")?;
            let net: OwnedFd = std::fs::File::open(format!("/proc/{pid}/ns/net"))?.into();
            const NS_GET_USERNS: libc::Ioctl = 0xb701;
            // SAFETY: it takes no argument and gives a new descriptor or -1.
            let user = unsafe { libc::ioctl(net.as_raw_fd(), NS_GET_USERNS) };
            check(user)?;
            Ok(Net {
                // SAFETY: just made, and nobody else has it. It is closed on exec, as the kernel sees to.
                user: unsafe { OwnedFd::from_raw_fd(user) },
                net,
                spare: Mutex::default(),
            })
        };
        let made = made.await;
        started.end(init).await;
        let made: Result<Net> = made;
        Ok(Arc::new(made.context(
            "cannot make a network for programs that keep running",
        )?))
    }

    /// Moves this process into it, for good. Runs between fork and exec: system calls only.
    pub fn join(&self) -> io::Result<()> {
        // The namespace of users first, as only there one may do the second.
        for (fd, kind) in [
            (&self.user, libc::CLONE_NEWUSER),
            (&self.net, libc::CLONE_NEWNET),
        ] {
            // SAFETY: a plain system call on a descriptor that we hold.
            check(unsafe { libc::setns(fd.as_raw_fd(), kind) })?;
        }
        Ok(())
    }

    /// A socket belongs to the network it was made in, and this process, which has threads, cannot go there. So a copy of
    /// it goes, makes some and hands them over.
    fn make_sockets(&self) -> Result<[Vec<OwnedFd>; 2]> {
        let mut pair = [0; 2];
        let kind = libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC;
        // SAFETY: the kernel fills in two descriptors.
        check(unsafe { libc::socketpair(libc::AF_UNIX, kind, 0, pair.as_mut_ptr()) })?;
        // SAFETY: just made.
        let (ours, theirs) =
            unsafe { (OwnedFd::from_raw_fd(pair[0]), OwnedFd::from_raw_fd(pair[1])) };
        // SAFETY: the child makes system calls only and ends without running anything of this program.
        let child = unsafe { libc::fork() };
        if child == 0 {
            let done = self.join().is_ok() && send_sockets(theirs.as_raw_fd());
            // SAFETY: ends the child at once.
            unsafe { libc::_exit(!done as i32) }
        }
        check(child)?;
        drop(theirs);
        let got = receive_sockets(ours.as_raw_fd());
        let mut status = 0;
        // SAFETY: waits for our own child, which nobody else knows of.
        while unsafe { libc::waitpid(child, &mut status, 0) } < 0
            && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
        {}
        let mut got = got.context("cannot reach the network of the program")?;
        ensure!(
            got.len() == 2 * SOCKETS,
            "cannot reach the network of the program"
        );
        let new = got.split_off(SOCKETS);
        Ok([got, new])
    }

    async fn socket(self: &Arc<Self>, new: bool) -> Result<OwnedFd> {
        if let Some(socket) = lock(&self.spare)[new as usize].pop() {
            return Ok(socket);
        }
        let me = self.clone();
        let made = tokio::task::spawn_blocking(move || me.make_sockets()).await??;
        let mut spare = lock(&self.spare);
        for (all, more) in spare.iter_mut().zip(made) {
            all.extend(more);
        }
        spare[new as usize].pop().context("there is no socket")
    }

    /// To a program in there. Many listen only on the new kind of address, as `localhost` is that first.
    pub async fn connect(self: &Arc<Self>, port: u16) -> Result<TcpStream> {
        let mut result = Err(anyhow::anyhow!("nothing listens"));
        for (new, ip) in [(false, "127.0.0.1"), (true, "::1")] {
            let socket = self.socket(new).await?;
            let socket = tokio::net::TcpSocket::from_std_stream(socket.into());
            let ip: std::net::IpAddr = ip.parse()?;
            match timeout(PATIENCE, socket.connect((ip, port).into())).await? {
                Ok(stream) => return Ok(stream),
                Err(e) => result = Err(e.into()),
            }
        }
        result
    }

    /// Listens in there at 127.0.0.1, for this process.
    pub async fn listen(self: &Arc<Self>) -> Result<TcpListener> {
        let socket = tokio::net::TcpSocket::from_std_stream(self.socket(false).await?.into());
        socket.bind(([127, 0, 0, 1], 0).into())?;
        Ok(socket.listen(128)?)
    }

    /// Offers `port` at 127.0.0.1, under the same number when that is free here. The caller has asked the user.
    pub async fn open(self: &Arc<Self>, port: u16) -> Result<Opened> {
        let listener = match TcpListener::bind(("127.0.0.1", port)).await {
            Ok(listener) => listener,
            Err(_) => TcpListener::bind(("127.0.0.1", 0)).await?,
        };
        let here = listener.local_addr()?.port();
        let me = Arc::downgrade(self);
        let task = tokio::spawn(async move { offer(listener, me, port).await });
        Ok(Opened { port: here, task })
    }
}

async fn offer(listener: TcpListener, net: Weak<Net>, port: u16) {
    let places = Arc::new(Semaphore::new(CONNECTIONS));
    // Ends all connections when this is dropped.
    let mut all = tokio::task::JoinSet::new();
    loop {
        while all.try_join_next().is_some() {}
        let Ok(place) = places.clone().acquire_owned().await else {
            return;
        };
        let Ok((mut here, _)) = listener.accept().await else {
            // Too many open files, for example.
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        let Some(net) = net.upgrade() else { return };
        all.spawn(async move {
            let _place = place;
            if let Ok(mut there) = net.connect(port).await {
                drop(net);
                let _ = here.set_nodelay(true);
                let _ = there.set_nodelay(true);
                let _ = copy_bidirectional(&mut here, &mut there).await;
            }
        });
    }
}

fn check(result: i32) -> io::Result<()> {
    match result < 0 {
        true => Err(io::Error::last_os_error()),
        false => Ok(()),
    }
}

/// Room for the head of a message with all the descriptors, aligned as the kernel wants it.
type Room = [u64; 32];

const FDS: usize = 2 * SOCKETS * size_of::<RawFd>();

fn message(room: &mut Room, iov: &mut libc::iovec) -> libc::msghdr {
    // SAFETY: all zeros is an empty message.
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = iov;
    message.msg_iovlen = 1;
    message.msg_control = room.as_mut_ptr().cast();
    // SAFETY: only computes a size, which is far below that of `Room`.
    message.msg_controllen = unsafe { libc::CMSG_SPACE(FDS as u32) } as _;
    message
}

/// In the child after a fork: no memory is allocated.
fn send_sockets(to: RawFd) -> bool {
    let mut fds = [0; 2 * SOCKETS];
    let (mut room, mut byte): (Room, u8) = ([0; 32], 1);
    let mut iov = libc::iovec {
        iov_base: (&raw mut byte).cast(),
        iov_len: 1,
    };
    // SAFETY: system calls, and writes into `room`, which is large enough for the head and `FDS` bytes.
    unsafe {
        for (n, fd) in fds.iter_mut().enumerate() {
            let family = match n < SOCKETS {
                true => libc::AF_INET,
                false => libc::AF_INET6,
            };
            let kind = libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC;
            *fd = libc::socket(family, kind, 0);
            if *fd < 0 {
                // Without the new kind of address, one of the old kind takes its place and finds nothing.
                *fd = libc::socket(libc::AF_INET, kind, 0);
            }
            if *fd < 0 {
                return false;
            }
        }
        let message = message(&mut room, &mut iov);
        let head = libc::CMSG_FIRSTHDR(&message);
        (*head).cmsg_level = libc::SOL_SOCKET;
        (*head).cmsg_type = libc::SCM_RIGHTS;
        (*head).cmsg_len = libc::CMSG_LEN(FDS as u32) as _;
        std::ptr::copy_nonoverlapping(fds.as_ptr().cast(), libc::CMSG_DATA(head), FDS);
        libc::sendmsg(to, &message, 0) == 1
    }
}

fn receive_sockets(from: RawFd) -> io::Result<Vec<OwnedFd>> {
    let (mut room, mut byte): (Room, u8) = ([0; 32], 0);
    let mut iov = libc::iovec {
        iov_base: (&raw mut byte).cast(),
        iov_len: 1,
    };
    let mut out = vec![];
    // SAFETY: the kernel writes no more than the message has room for, and each descriptor in it is new and ours.
    unsafe {
        let mut message = message(&mut room, &mut iov);
        loop {
            match check(libc::recvmsg(from, &mut message, libc::MSG_CMSG_CLOEXEC) as i32) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                done => break done?,
            }
        }
        let head = libc::CMSG_FIRSTHDR(&message);
        if head.is_null() || (*head).cmsg_type != libc::SCM_RIGHTS {
            return Ok(out);
        }
        let bytes = (*head).cmsg_len as usize - libc::CMSG_LEN(0) as usize;
        for n in 0..bytes / size_of::<RawFd>() {
            let at = libc::CMSG_DATA(head).cast::<RawFd>().add(n);
            out.push(OwnedFd::from_raw_fd(at.read_unaligned()));
        }
    }
    Ok(out)
}

/// The newest output of a program.
#[derive(Default)]
struct Printed {
    kept: VecDeque<u8>,
    total: u64,
}

/// Dropping it ends the program and everything that it started.
pub struct Job {
    service: Service,
    printed: Arc<Mutex<Printed>>,
}

impl Layers {
    /// Commands in the open `layer` that have no other network are in this one from now on.
    pub fn share(&self, layer: LayerId, net: &Arc<Net>) {
        let mut nets = lock(&self.inner.nets);
        nets.retain(|_, n| n.strong_count() > 0);
        nets.insert(layer, Arc::downgrade(net));
    }

    /// What a program that stays beside the commands may use.
    pub(super) fn beside(&self) -> Limits {
        let most = |mine: u64, most: u64| if mine == 0 { most } else { mine.min(most) };
        let user = &self.inner.limits;
        let share = Limits::default().memory / 2;
        Limits {
            processes: most(user.processes.into(), PROCESSES.into()) as u32,
            memory: most(user.memory, most(share, MEMORY)),
            disk: most(user.disk, DISK),
        }
    }

    /// Starts `command` in `net`, on the files at the committed layer `at`, with what the open layer `now` adds to them.
    /// What it writes itself is thrown away in the end. None when `now` adds too much; then it has to be committed first.
    pub async fn job(
        &self,
        net: &Arc<Net>,
        at: Option<LayerId>,
        now: Option<LayerId>,
        command: &str,
    ) -> Result<Option<Job>> {
        let command = format!("{HOLD}{command}\n");
        let mut service = self
            .serve_in(at, &command, self.beside(), Some(net.clone()))
            .await?;
        let printed = Arc::new(Mutex::new(Printed::default()));
        for pipe in [
            service
                .stdout
                .take()
                .map(|p| Box::new(p) as Box<dyn AsyncRead + Send + Unpin>),
            service.stderr.take().map(|p| Box::new(p) as _),
        ] {
            tokio::spawn(take_down(pipe, printed.clone()));
        }
        if now.is_some() && service.go(now).await?.is_none() {
            service.stop().await;
            return Ok(None);
        }
        let go = service.stdin.take();
        let mut go = go.context("internal error: the program has no input")?;
        // When it is gone already, the caller sees why.
        let _ = go.write_all(b"\n").await;
        Ok(Some(Job { service, printed }))
    }
}

async fn take_down(pipe: Option<Box<dyn AsyncRead + Send + Unpin>>, to: Arc<Mutex<Printed>>) {
    let Some(mut pipe) = pipe else { return };
    let mut buf = vec![0; 16 << 10];
    let (mut since, mut much) = (Instant::now(), 0);
    while let Ok(n @ 1..) = pipe.read(&mut buf).await {
        {
            let mut to = lock(&to);
            to.kept.extend(&buf[..n]);
            let extra = to.kept.len().saturating_sub(KEEP);
            to.kept.drain(..extra);
            to.total += n as u64;
        }
        much += n;
        let second = Duration::from_secs(1);
        if since.elapsed() > second {
            (since, much) = (Instant::now(), 0);
        } else if much > FLOOD {
            tokio::time::sleep(second.saturating_sub(since.elapsed())).await;
        }
    }
}

impl Job {
    /// Show it other files, as `Service::go`. False when that is too much; then it has to be started again there.
    pub async fn go(&self, layer: Option<LayerId>) -> Result<bool> {
        Ok(self.service.go(layer).await?.is_some())
    }

    /// What it printed after the first `from` bytes, as far as that is kept, and how much it has printed by now.
    pub fn output(&self, from: u64) -> (String, u64) {
        let printed = lock(&self.printed);
        let first = printed.total - printed.kept.len() as u64;
        let skip = from.saturating_sub(first).min(printed.kept.len() as u64) as usize;
        let bytes: Vec<u8> = printed.kept.iter().skip(skip).copied().collect();
        (String::from_utf8_lossy(&bytes).into_owned(), printed.total)
    }

    /// Where its processes listen, lowest first.
    pub async fn ports(&self) -> Vec<u16> {
        let Some(pid) = self.service.running.pid.get().copied() else {
            return vec![];
        };
        if self.has_ended() {
            return vec![];
        }
        let look = tokio::task::spawn_blocking(move || listening(pid));
        look.await.ok().flatten().unwrap_or_default()
    }

    pub fn has_ended(&self) -> bool {
        self.service.has_ended()
    }

    /// Why it ended by itself. Empty when it was stopped, also for a change of the project.
    pub fn why(&self) -> String {
        self.service.why()
    }

    pub async fn ended(&self) {
        self.service.ended().await;
    }

    pub async fn stop(&self) {
        self.service.stop().await;
    }
}

/// The ports on which the processes in the sandbox of `pid` listen.
fn listening(pid: i32) -> Option<Vec<u16>> {
    let space = |pid: &str| std::fs::read_link(format!("/proc/{pid}/ns/pid")).ok();
    let theirs = space(&pid.to_string())?;
    // One that is over could have left its number to any other process.
    if Some(&theirs) == space(&getpid().as_raw_nonzero().to_string()).as_ref() {
        return None;
    }
    let mut open = HashSet::new();
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(|c: char| c.is_ascii_digit()) || space(&name).as_ref() != Some(&theirs)
        {
            continue;
        }
        let fds = std::fs::read_dir(entry.path().join("fd"));
        for fd in fds.into_iter().flatten().flatten() {
            if let Ok(to) = std::fs::read_link(fd.path())
                && let Some(n) = to.to_string_lossy().strip_prefix("socket:[")
            {
                open.insert(n.trim_end_matches(']').to_string());
            }
        }
    }
    let mut out = BTreeSet::new();
    for table in ["tcp", "tcp6"] {
        let text = std::fs::read_to_string(format!("/proc/{pid}/net/{table}")).unwrap_or_default();
        out.extend(text.lines().filter_map(|l| {
            let parts: Vec<&str> = l.split_whitespace().collect();
            let (at, state, inode) = (parts.get(1)?, parts.get(3)?, parts.get(9)?);
            let port = u16::from_str_radix(at.rsplit(':').next()?, 16).ok()?;
            (*state == "0A" && open.contains(*inode)).then_some(port)
        }));
    }
    Some(out.into_iter().collect())
}

/// Set once the sandbox has said which process is its first.
pub(super) type FirstPid = OnceLock<i32>;
