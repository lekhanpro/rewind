//! A program in a terminal, for those that ask for input. It keeps one sandbox for as long as it runs, and what it has
//! changed can be copied out into a layer, as with a guest.
//!
//! This process holds the other end of the terminal and reads what the program draws into a screen of cells. Nobody is
//! ever handed the control characters themselves.

use super::*;
use crate::gate::Door;
use rw_core::{Change, Ink, Piece, Screen, Site};
use std::{
    io,
    num::NonZeroU16,
    os::fd::{AsRawFd, FromRawFd},
    time::Instant,
};
use tokio::{
    io::{Interest, unix::AsyncFd},
    sync::{mpsc, watch},
};

#[cfg(test)]
#[path = "term_tests.rs"]
mod tests;

/// Lines and columns.
const SIZE: (u16, u16) = (30, 100);
const SMALLEST: (u16, u16) = (5, 20);
const LARGEST: (u16, u16) = (200, 400);
/// All that it may print. Whoever prints more is not waiting for anybody.
const MOST: u64 = 1 << 30;
/// Keys that the program has not taken yet.
const WAITING: usize = 256;

/// The first word is the shell, the second what it runs. With `setsid`, which every Linux has, the program is in charge
/// of the terminal: ctrl+c reaches it, and it can ask for a password at `/dev/tty`.
const SIT: &str = "exec <>/proc/self/fd/9 >&0 2>&0 9>&-
export TERM=xterm-256color COLORTERM=truecolor
command -v setsid >/dev/null && exec setsid -c \"$0\" -c \"$1\"
exec \"$0\" -c \"$1\"";

/// Dropping it ends the program and everything that it started.
pub struct Term {
    host: Host,
    tty: Arc<AsyncFd<OwnedFd>>,
    parser: Arc<Mutex<vt100::Parser<Answers>>>,
    keys: mpsc::Sender<Vec<u8>>,
    /// Counts the changes of the screen.
    turn: watch::Receiver<u64>,
    /// It printed too much.
    flooded: Arc<Mutex<bool>>,
    door: Option<Door>,
}

/// What programs ask of a terminal and wait for.
#[derive(Default)]
struct Answers(Vec<u8>);

impl vt100::Callbacks for Answers {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        first: Option<u8>,
        _: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        let param = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
        match (first, param, c) {
            (None, 5, 'n') => self.0.extend(b"\x1b[0n"),
            (None, 6, 'n') => {
                let (row, column) = screen.cursor_position();
                let at = format!("\x1b[{};{}R", row + 1, column + 1);
                self.0.extend(at.bytes());
            }
            (None, 0, 'c') => self.0.extend(b"\x1b[?1;2c"),
            _ => {}
        }
    }
}

fn check(result: i32) -> io::Result<i32> {
    match result < 0 {
        true => Err(io::Error::last_os_error()),
        false => Ok(result),
    }
}

/// Both ends of a new terminal, ours first.
fn open_tty() -> io::Result<(OwnedFd, OwnedFd)> {
    let flags = libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC;
    // SAFETY: plain system calls. Each descriptor is new and gets one owner at once.
    unsafe {
        let ours = OwnedFd::from_raw_fd(check(libc::posix_openpt(flags | libc::O_NONBLOCK))?);
        let fd = ours.as_raw_fd();
        check(libc::grantpt(fd))?;
        check(libc::unlockpt(fd))?;
        let theirs = check(libc::ioctl(fd, libc::TIOCGPTPEER as _, flags))?;
        Ok((ours, OwnedFd::from_raw_fd(theirs)))
    }
}

fn set_size(tty: &OwnedFd, (rows, columns): (u16, u16)) -> io::Result<()> {
    let size = libc::winsize {
        ws_row: rows,
        ws_col: columns,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: the kernel only reads `size`.
    check(unsafe { libc::ioctl(tty.as_raw_fd(), libc::TIOCSWINSZ, &size) }).map(drop)
}

fn cells((rows, columns): (u16, u16)) -> (NonZeroU16, NonZeroU16) {
    let some = |n| NonZeroU16::new(n).unwrap_or(NonZeroU16::MIN);
    (some(rows), some(columns))
}

impl Layers {
    /// Runs `command` in a terminal, on the files at the end of `chain`, which are committed layers, root first. It is in
    /// `net`, or when it may reach `hosts`, in a network of its own with nothing but the way to them. It ends when the
    /// project changes.
    pub async fn term(
        &self,
        net: Option<&Arc<Net>>,
        chain: &[LayerId],
        command: &str,
        hosts: &[Site],
    ) -> Result<Term> {
        let (ours, theirs) = open_tty().context("cannot open a terminal")?;
        set_size(&ours, SIZE)?;
        let mut stay = Stay {
            limits: self.beside(),
            ..Stay::default()
        };
        let mut script = String::new();
        let (net, door) = match hosts.is_empty() {
            true => (net.cloned(), None),
            // What else is in the network of the run was not agreed to.
            false => {
                let net = Net::new().await?;
                let door = self.open_door(&net, hosts).await?;
                let all = door.variables().into_iter();
                stay.env = all.map(|(name, value)| (name.into(), value)).collect();
                script.push_str("unset CARGO_NET_OFFLINE GOPROXY\n");
                (Some(net), Some(door))
            }
        };
        script.push_str(command);
        let shell = ["/usr/bin/bash", "/bin/bash"].into_iter();
        let shell = shell.into_iter().find(|s| Path::new(s).exists());
        let shell = shell.unwrap_or("/bin/sh");
        stay.command = [shell, "-c", SIT, shell, &script].map(String::from).into();
        let host = self.host_in(chain, stay, vec![theirs], net).await?;
        let (rows, columns) = cells(SIZE);
        let parser = vt100::Parser::new_with_callbacks(rows, columns, 0, Answers::default());
        let parser = Arc::new(Mutex::new(parser));
        let both = Interest::READABLE | Interest::WRITABLE;
        // SAFETY: an OwnedFd always gives the same descriptor and keeps it open until dropped.
        let tty = Arc::new(unsafe { AsyncFd::register_with_interest(ours, both) }?);
        let (keys, typed) = mpsc::channel(WAITING);
        let (tick, turn) = watch::channel(0);
        let flooded = Arc::new(Mutex::new(false));
        tokio::spawn(type_in(tty.clone(), typed));
        let answers = keys.downgrade();
        let look = look_on(tty.clone(), parser.clone(), tick, answers);
        let (stop, too_much) = (host.running.clone(), flooded.clone());
        tokio::spawn(async move {
            if look.await {
                *lock(&too_much) = true;
                stop.stop.cancel();
            }
        });
        Ok(Term {
            host,
            tty,
            parser,
            keys,
            turn,
            flooded,
            door,
        })
    }
}

/// Hands on what is typed as fast as the program takes it.
async fn type_in(tty: Arc<AsyncFd<OwnedFd>>, mut typed: mpsc::Receiver<Vec<u8>>) {
    while let Some(keys) = typed.recv().await {
        let mut rest = &keys[..];
        while !rest.is_empty() {
            let write = |fd: &AsyncFd<OwnedFd>| Ok(rustix::io::write(fd.get_ref(), rest)?);
            let done = async {
                loop {
                    let mut ready = tty.writable().await?;
                    if let Ok(done) = ready.try_io(write) {
                        return done;
                    }
                }
            };
            match done.await {
                Ok(n) => rest = &rest[n..],
                Err(_) => return,
            }
        }
    }
}

/// Until nobody has the other end any more. True when there was too much.
async fn look_on(
    tty: Arc<AsyncFd<OwnedFd>>,
    parser: Arc<Mutex<vt100::Parser<Answers>>>,
    tick: watch::Sender<u64>,
    answers: mpsc::WeakSender<Vec<u8>>,
) -> bool {
    let mut buf = vec![0; 16 << 10];
    let (mut since, mut much, mut total) = (Instant::now(), 0, 0);
    loop {
        let read = |fd: &AsyncFd<OwnedFd>| Ok(rustix::io::read(fd.get_ref(), &mut buf[..])?);
        let n = match tty.readable().await {
            Ok(mut ready) => match ready.try_io(read) {
                Err(_) => continue,
                Ok(Ok(n @ 1..)) => n,
                Ok(Err(e)) if e.kind() == io::ErrorKind::Interrupted => continue,
                _ => return false,
            },
            Err(_) => return false,
        };
        let asked = {
            let mut parser = lock(&parser);
            parser.process(&buf[..n]);
            std::mem::take(&mut parser.callbacks_mut().0)
        };
        if let Some(keys) = answers.upgrade().filter(|_| !asked.is_empty()) {
            let _ = keys.try_send(asked);
        }
        tick.send_modify(|n| *n += 1);
        total += n as u64;
        if total > MOST {
            return true;
        }
        much += n;
        let second = Duration::from_secs(1);
        if since.elapsed() > second {
            (since, much) = (Instant::now(), 0);
        } else if much > job::FLOOD {
            tokio::time::sleep(second.saturating_sub(since.elapsed())).await;
        }
    }
}

fn ink(color: vt100::Color) -> Option<Ink> {
    match color {
        vt100::Color::Default => None,
        vt100::Color::Idx(n) => Some(Ink::Known(n)),
        vt100::Color::Rgb(r, g, b) => Some(Ink::Rgb(r, g, b)),
    }
}

fn piece(cell: &vt100::Cell) -> Piece {
    let text: String = cell
        .contents()
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    Piece {
        // The second half of a wide one takes no place of its own.
        text: match text.is_empty() && !cell.is_wide_continuation() {
            true => " ".into(),
            false => text,
        },
        fg: ink(cell.fgcolor()),
        bg: ink(cell.bgcolor()),
        bold: cell.bold(),
        dim: cell.dim(),
        italic: cell.italic(),
        underline: cell.underline(),
        inverse: cell.inverse(),
    }
}

/// Programs that want it are told of arrows in another way.
fn fit(keys: &str, screen: &vt100::Screen) -> String {
    if !screen.application_cursor() {
        return keys.into();
    }
    ['A', 'B', 'C', 'D', 'H', 'F']
        .iter()
        .fold(keys.to_string(), |keys, c| {
            keys.replace(&format!("\x1b[{c}"), &format!("\x1bO{c}"))
        })
}

impl Term {
    /// What it shows now.
    pub fn screen(&self) -> Screen {
        let parser = lock(&self.parser);
        let screen = parser.screen();
        let (rows, columns) = screen.size();
        let row = |y: u16| {
            let mut out: Vec<Piece> = vec![];
            let cells = (0..columns.get()).filter_map(|x| screen.cell(y, x));
            for next in cells.map(piece) {
                let same = |p: &&mut Piece| {
                    let text = p.text.clone();
                    **p == Piece {
                        text,
                        ..next.clone()
                    }
                };
                match out.last_mut().filter(same) {
                    Some(last) => last.text.push_str(&next.text),
                    None => out.push(next),
                }
            }
            let plain = |p: &Piece| {
                let text = p.text.clone();
                *p == Piece {
                    text,
                    ..Piece::default()
                }
            };
            if let Some(last) = out.last_mut().filter(|p| plain(p)) {
                last.text.truncate(last.text.trim_end().len());
                if last.text.is_empty() {
                    out.pop();
                }
            }
            out
        };
        Screen {
            rows: (0..rows.get()).map(row).collect(),
            cursor: (!screen.hide_cursor()).then(|| screen.cursor_position()),
        }
    }

    /// Ticks whenever the screen changes.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.turn.clone()
    }

    /// As a terminal sends them: `\r` for enter, `\x1b[A` for the arrow up.
    pub fn send(&self, keys: &str) -> Result<()> {
        ensure!(!self.has_ended(), "the program has ended");
        let keys = fit(keys, lock(&self.parser).screen());
        let sent = self.keys.try_send(keys.into_bytes());
        sent.ok().context("the program does not read what is typed")
    }

    pub fn resize(&self, rows: u16, columns: u16) -> Result<()> {
        let size = (
            rows.clamp(SMALLEST.0, LARGEST.0),
            columns.clamp(SMALLEST.1, LARGEST.1),
        );
        let (rows, columns) = cells(size);
        lock(&self.parser).screen_mut().set_size(rows, columns);
        Ok(set_size(self.tty.get_ref(), size)?)
    }

    /// Hosts that it asked for and may not reach, for whoever wants to know.
    pub fn refused(&self) -> Option<String> {
        self.door.as_ref()?.refused()
    }

    pub fn has_ended(&self) -> bool {
        self.host.has_ended()
    }

    /// Why it ended by itself. Empty when it was stopped, also for a change of the project.
    pub fn why(&self) -> String {
        match *lock(&self.flooded) {
            true => "it printed without end".into(),
            false => self.host.why(),
        }
    }

    pub async fn ended(&self) {
        self.host.running.ended.cancelled().await;
    }

    /// Ends the program. What it changed can still be kept.
    pub async fn end(&self) {
        self.host.running.stop.cancel();
        self.ended().await;
    }

    /// See `Host::keep`. Dropping it removes the files that are not kept.
    pub async fn keep(&self, layer: LayerId) -> Result<Option<(Vec<Change>, Vec<PathBuf>)>> {
        self.host.keep(layer).await
    }
}
