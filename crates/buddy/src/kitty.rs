//! Pictures by the kitty graphics protocol (<https://sw.kovidgoyal.net/kitty/graphics-protocol/>): asking whether the terminal knows it, and
//! the few commands needed here. Everything is sent quietly, so no answer ever ends up between the keys the user presses.

use flate2::{Compression, Crc, write::ZlibEncoder};
use ratatui::layout::Rect;
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::Mode,
    shm,
};
use std::{
    cell::RefCell,
    collections::VecDeque,
    fs::File,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
    process::{Command, Stdio},
    sync::{
        Mutex, Once,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

static SHARED: AtomicBool = AtomicBool::new(false);
static TMUX: AtomicBool = AtomicBool::new(false);

/// Can the terminal read our shared memory? Found out by `ask`.
pub fn shared_memory() -> bool {
    SHARED.load(Ordering::Relaxed)
}

/// Are we inside tmux with passthrough on? Found out by `ask`.
pub fn tmux() -> bool {
    TMUX.load(Ordering::Relaxed)
}

/// Decide it yourself, for tests and measurements.
pub fn set(shared_memory: bool, tmux: bool) {
    SHARED.store(shared_memory, Ordering::Relaxed);
    TMUX.store(tmux, Ordering::Relaxed);
}

// ---------------------------------------------------------------- the question

const ASK_DIRECT: u32 = 31;
const ASK_SHARED: u32 = 32;

/// What the terminal said.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Answer {
    /// The size of a cell in pixels if the terminal shows pictures: what `size` and `image` want.
    pub cell: Option<(u16, u16)>,
    /// Bytes that were not answers: keys pressed meanwhile. Do not lose them.
    pub typed: Vec<u8>,
    /// What it said about its colours, such as "]11;rgb:1a1a/1b1b/1c1c".
    pub colours: Vec<String>,
}

/// Asks the terminal whether it shows pictures. Call it once, in raw mode, before anything else reads the terminal. The last question is one that
/// every terminal answers, so this takes a few milliseconds and hardly ever the whole `timeout`; 100 ms is plenty, more over SSH.
pub fn ask(timeout: Duration) -> Answer {
    let term = std::env::var("TERM").unwrap_or_default();
    set(false, false);
    OVER.store(false, Ordering::Relaxed);
    if ["", "dumb", "linux"].contains(&term.as_str()) {
        return Answer::default();
    }
    if std::env::var_os("TMUX").is_some() {
        let cell = in_tmux(timeout);
        TMUX.store(cell.is_some(), Ordering::Relaxed);
        return Answer {
            cell,
            ..Default::default()
        };
    }
    let Ok(mut tty) = File::options().read(true).write(true).open("/dev/tty") else {
        return Answer::default();
    };
    let probe_name = "/rw-ask-".to_string() + &std::process::id().to_string();
    let shared = share(&probe_name, [&[0; 3][..]].into_iter()).is_ok();
    let mut question = format!("\x1b_Gi={ASK_DIRECT},a=q,t=d,f=24,s=1,v=1;AAAA\x1b\\");
    if shared {
        question += &format!(
            "\x1b_Gi={ASK_SHARED},a=q,t=s,f=24,s=1,v=1,S=3;{}\x1b\\",
            base64(probe_name.as_bytes())
        );
    }
    question += "\x1b]10;?\x1b\\\x1b]11;?\x1b\\\x1b[16t\x1b[c";
    let mut listener = Listener::default();
    if tty.write_all(question.as_bytes()).is_ok() {
        let end = Instant::now() + timeout;
        while !listener.done {
            let left = end.saturating_duration_since(Instant::now());
            let wait = Timespec {
                tv_sec: left.as_secs() as i64,
                tv_nsec: left.subsec_nanos() as i64,
            };
            match poll(&mut [PollFd::new(&tty, PollFlags::IN)], Some(&wait)) {
                Ok(1..) => {}
                Err(rustix::io::Errno::INTR) => continue,
                _ => break,
            }
            let mut buf = [0; 1024];
            match tty.read(&mut buf) {
                Ok(n) if n > 0 => listener.hear(&buf[..n]),
                _ => break,
            }
        }
    }
    if shared && listener.done {
        let _ = shm::unlink(&*probe_name);
    } else if shared && let Ok(mut left) = LEFT.lock() {
        // A slow terminal may still come for it; see `heard_late`.
        left.push_back(probe_name);
    }
    listener.finish();
    SHARED.store(listener.shared, Ordering::Relaxed);
    let cell = if listener.pictures {
        listener.cell.or_else(cell_size)
    } else {
        None
    };
    Answer {
        cell,
        typed: listener.typed,
        colours: listener.colours,
    }
}

/// An answer that came after `ask` had stopped waiting, such as "_Gi=32;OK". A busy machine must not mean half the pixels for good.
pub fn heard_late(said: &str) {
    if said.starts_with(&format!("_Gi={ASK_SHARED}")) && said.ends_with(";OK") {
        SHARED.store(true, Ordering::Relaxed);
    }
}

/// The size of a cell by the window size, for after a resize. It does not ask, so it never waits. None if the terminal does not tell.
pub fn cell_size() -> Option<(u16, u16)> {
    let tty = File::open("/dev/tty").ok()?;
    let s = rustix::termios::tcgetwinsize(&tty).ok()?;
    sane((
        s.ws_xpixel.checked_div(s.ws_col)?,
        s.ws_ypixel.checked_div(s.ws_row)?,
    ))
}

fn sane(cell: (u16, u16)) -> Option<(u16, u16)> {
    ((3..=200).contains(&cell.0) && (6..=400).contains(&cell.1)).then_some(cell)
}

/// tmux swallows pictures unless its user allowed them through, and then only some terminals can place them in its cells.
fn in_tmux(timeout: Duration) -> Option<(u16, u16)> {
    let mut child = Command::new("tmux")
        .args(["show-options", "-Apqv", "allow-passthrough", ";"])
        .args([
            "display-message",
            "-p",
            "#{client_termname} #{client_cell_width} #{client_cell_height}",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let end = Instant::now() + timeout;
    while child.try_wait().ok()?.is_none() {
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut said = String::new();
    child.stdout?.read_to_string(&mut said).ok()?;
    tmux_answer(&said)
}

/// `on` or `all`, then the terminal around tmux and its cell.
fn tmux_answer(said: &str) -> Option<(u16, u16)> {
    let words: Vec<_> = said.split_whitespace().collect();
    let [allow, term, w, h] = words[..] else {
        return None;
    };
    let knows = ["kitty", "ghostty"].iter().any(|k| term.contains(k));
    if !["on", "all"].contains(&allow) || !knows {
        return None;
    }
    sane((w.parse().ok()?, h.parse().ok()?))
}

/// Picks the answers out of what the terminal sends, and keeps everything else.
#[derive(Default)]
struct Listener {
    pending: Vec<u8>,
    typed: Vec<u8>,
    pictures: bool,
    shared: bool,
    cell: Option<(u16, u16)>,
    colours: Vec<String>,
    done: bool,
}

impl Listener {
    fn hear(&mut self, bytes: &[u8]) {
        self.pending.extend_from_slice(bytes);
        while let Some(n) = whole(&self.pending) {
            let part: Vec<u8> = self.pending.drain(..n).collect();
            let text = String::from_utf8_lossy(&part);
            if let Some(body) = text.strip_prefix("\x1b_G") {
                let ok = body.contains(";OK");
                let is = |id: u32| body.split([',', ';']).any(|k| k == format!("i={id}"));
                self.pictures |= ok && is(ASK_DIRECT);
                self.shared |= ok && is(ASK_SHARED);
            } else if let Some(body) = text.strip_prefix("\x1b]1") {
                self.colours.push(format!(
                    "]1{}",
                    body.trim_end_matches(['\x07', '\x1b', '\\'])
                ));
            } else if text.starts_with("\x1b[?") && text.ends_with('c') {
                self.done = true;
            } else if let Some(size) = text
                .strip_prefix("\x1b[6;")
                .and_then(|s| s.strip_suffix('t'))
            {
                let (h, w) = size.split_once(';').unwrap_or_default();
                self.cell = w.parse().ok().zip(h.parse().ok()).and_then(sane);
            } else {
                self.typed.extend(part);
            }
        }
    }

    fn finish(&mut self) {
        let rest = std::mem::take(&mut self.pending);
        if ![&b"\x1b_G"[..], b"\x1b]1"]
            .iter()
            .any(|a| rest.starts_with(a))
        {
            self.typed.extend(rest);
        }
    }
}

/// The length of the first complete key or sequence.
fn whole(b: &[u8]) -> Option<usize> {
    match b {
        [] | [0x1b] | [0x1b, b']'] => None,
        [0x1b, b'_', ..] => b.windows(2).position(|w| w == b"\x1b\\").map(|i| i + 2),
        [0x1b, b']', b'1', ..] => {
            let end = b.windows(2).position(|w| w == b"\x1b\\").map(|i| i + 2);
            b.iter()
                .position(|c| *c == 7)
                .map(|i| i + 1)
                .into_iter()
                .chain(end)
                .min()
        }
        [0x1b, b'[', rest @ ..] => rest
            .iter()
            .position(|c| (0x40..=0x7e).contains(c))
            .map(|i| i + 3),
        [0x1b, _, ..] => Some(2),
        _ => Some(1),
    }
}

// ---------------------------------------------------------------- the commands

/// Under the text, and under the background colours too: a popup over a picture just covers it.
const LAYER: i32 = -1_073_741_900;
/// Under the text, but in front of background colours.
const FRONT: i32 = -10;
const CHUNK: usize = 4096;

/// Different for every picture of this process, and very likely between the processes in one terminal.
pub fn new_id() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    if tmux() {
        // There the colour of the cells says which picture, and 256 colours always get through.
        return 64 + (std::process::id() * 7 + n) % 190;
    }
    (std::process::id() % 60_000 + 4_000) << 16 | (n & 0xffff)
}

pub enum Data<'a> {
    Png(&'a [u8]),
    /// Three bytes a pixel, not compressed: from the first of them on, and `line` bytes further the next line, so it can be a part of a
    /// larger picture. Through shared memory when there is some.
    Rgb {
        px: &'a [u8],
        line: usize,
    },
}

/// A place on the screen, to the pixel.
#[derive(Clone, Copy)]
pub struct Spot {
    area: Rect,
    col: u32,
    row: u32,
    x: u32,
    y: u32,
    layer: i32,
    /// Columns and rows to fill, whatever its size.
    fill: Option<(u16, u16)>,
}

impl Spot {
    /// `dx` and `dy` are pixels from the corner of the area.
    pub fn new(area: Rect, cell: (u16, u16), dx: u32, dy: u32) -> Self {
        let (cw, ch) = (cell.0.max(1) as u32, cell.1.max(1) as u32);
        Self {
            area,
            col: area.x as u32 + dx / cw + 1,
            row: area.y as u32 + dy / ch + 1,
            x: dx % cw,
            y: dy % ch,
            layer: LAYER,
            fill: None,
        }
    }

    /// Made larger or smaller to fill these cells.
    pub fn over(self, cols: u16, rows: u16) -> Self {
        Self {
            fill: Some((cols, rows)),
            ..self
        }
    }

    /// In front of background colours instead of behind them, for something that stands on a coloured strip.
    pub fn front(self) -> Self {
        Self {
            layer: FRONT,
            ..self
        }
    }
}

/// Collects commands; the cursor stays where it was. Write them inside the synchronized update of the frame they belong to, or the terminal
/// may show them one by one.
pub struct Out {
    buf: Vec<u8>,
    tmux: bool,
}

impl Default for Out {
    fn default() -> Self {
        Self::new()
    }
}

impl Out {
    pub fn new() -> Self {
        Self {
            buf: vec![],
            tmux: tmux(),
        }
    }

    pub fn done(self) -> Vec<u8> {
        if self.buf.is_empty() {
            return self.buf;
        }
        [b"\x1b7", &self.buf[..], b"\x1b8"].concat()
    }

    fn command(&mut self, keys: &str, payload: &[u8]) {
        if self.tmux {
            self.buf.extend_from_slice(b"\x1bPtmux;\x1b");
        }
        self.buf.extend_from_slice(b"\x1b_G");
        self.buf.extend_from_slice(keys.as_bytes());
        if !payload.is_empty() {
            self.buf.push(b';');
            self.buf.extend_from_slice(payload);
        }
        self.buf.extend_from_slice(if self.tmux {
            b"\x1b\x1b\\\x1b\\"
        } else {
            b"\x1b\\"
        });
    }

    fn go(&mut self, at: Spot) {
        let _ = write!(self.buf, "\x1b[{};{}H", at.row, at.col);
    }

    /// Sends a picture and shows it.
    pub fn send(&mut self, id: u32, data: Data, w: u32, h: u32, at: Spot) {
        let mut keys = format!("a=T,q=2,i={id}");
        if self.tmux {
            // The picture is tied to cells that hold a special character, so tmux moves and hides it like text.
            keys += &format!(",U=1,c={},r={}", at.area.width, at.area.height);
        } else {
            self.go(at);
            keys += &format!(",p=1,C=1,z={},X={},Y={}", at.layer, at.x, at.y);
            if let Some((c, r)) = at.fill {
                keys += &format!(",c={c},r={r}");
            }
        }
        let payload = match data {
            Data::Png(png) => {
                keys += ",f=100";
                base64(png)
            }
            Data::Rgb { px, line } => {
                keys += &format!(",f=24,s={w},v={h}");
                let rows = px
                    .chunks(line)
                    .map(|l| &l[..w as usize * 3])
                    .take(h as usize);
                if let Some(name) = shared_memory().then(|| leave(rows.clone())).flatten() {
                    self.command(
                        &format!("{keys},t=s,S={}", w * h * 3),
                        base64(name.as_bytes()).as_bytes(),
                    );
                    return self.cells(id, at);
                }
                keys += ",o=z";
                base64(&deflate(rows))
            }
        };
        let mut chunks = payload.as_bytes().chunks(CHUNK).peekable();
        while let Some(c) = chunks.next() {
            let more = u8::from(chunks.peek().is_some());
            self.command(
                &format!("{keys}{}m={more}", if keys.is_empty() { "" } else { "," }),
                c,
            );
            // Only the quiet mark has to be said again.
            keys = "q=2".into();
        }
        self.cells(id, at);
    }

    /// Shows a picture that was sent before, or moves it. With `crop` only its upper left part.
    pub fn place(&mut self, id: u32, at: Spot, crop: Option<(u32, u32)>) {
        if self.tmux {
            return self.cells(id, at);
        }
        self.go(at);
        let crop = crop
            .map(|(w, h)| format!(",w={w},h={h}"))
            .unwrap_or_default();
        self.command(
            &format!(
                "a=p,q=2,i={id},p=1,C=1,z={},X={},Y={}{crop}",
                at.layer, at.x, at.y
            ),
            b"",
        );
    }

    /// Takes it off the screen; the terminal keeps it for later.
    pub fn unplace(&mut self, id: u32) {
        self.command(&format!("a=d,q=2,d=i,i={id}"), b"");
    }

    pub fn delete(&mut self, id: u32) {
        self.command(&format!("a=d,q=2,d=I,i={id}"), b"");
    }

    fn cells(&mut self, id: u32, at: Spot) {
        if !self.tmux {
            return;
        }
        let a = at.area;
        for r in 0..a.height.min(ROWS.len() as u16) {
            // Each cell counts on from the one to its left; only the row has to be said.
            let mark = ROWS[r as usize];
            let _ = write!(
                self.buf,
                "\x1b[{};{}H\x1b[0;38;5;{id}m\u{10EEEE}{mark}{}",
                a.y + r + 1,
                a.x + 1,
                "\u{10EEEE}".repeat(a.width.saturating_sub(1) as usize)
            );
        }
        self.buf.extend_from_slice(b"\x1b[0m");
    }

    /// Clears the special cells. Without tmux there are none.
    pub fn blank(&mut self, a: Rect) {
        if self.tmux {
            for r in 0..a.height {
                let _ = write!(
                    self.buf,
                    "\x1b[{};{}H\x1b[0m{:w$}",
                    a.y + r + 1,
                    a.x + 1,
                    "",
                    w = a.width as usize
                );
            }
        }
    }
}

/// The first marks of kitty's list for numbering rows.
const ROWS: [char; 64] = [
    '\u{305}', '\u{30D}', '\u{30E}', '\u{310}', '\u{312}', '\u{33D}', '\u{33E}', '\u{33F}',
    '\u{346}', '\u{34A}', '\u{34B}', '\u{34C}', '\u{350}', '\u{351}', '\u{352}', '\u{357}',
    '\u{35B}', '\u{363}', '\u{364}', '\u{365}', '\u{366}', '\u{367}', '\u{368}', '\u{369}',
    '\u{36A}', '\u{36B}', '\u{36C}', '\u{36D}', '\u{36E}', '\u{36F}', '\u{483}', '\u{484}',
    '\u{485}', '\u{486}', '\u{487}', '\u{592}', '\u{593}', '\u{594}', '\u{595}', '\u{597}',
    '\u{598}', '\u{599}', '\u{59C}', '\u{59D}', '\u{59E}', '\u{59F}', '\u{5A0}', '\u{5A1}',
    '\u{5A8}', '\u{5A9}', '\u{5AB}', '\u{5AC}', '\u{5AF}', '\u{5C4}', '\u{610}', '\u{611}',
    '\u{612}', '\u{613}', '\u{614}', '\u{615}', '\u{616}', '\u{617}', '\u{657}', '\u{658}',
];

// ---------------------------------------------------------------- shared memory

/// Names the terminal may not have picked up yet. It removes each one after reading it.
static LEFT: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
/// Swept already: a thread that is still drawing leaves nothing more.
static OVER: AtomicBool = AtomicBool::new(false);

fn share<'a>(name: &str, rows: impl Iterator<Item = &'a [u8]>) -> std::io::Result<()> {
    let fd = shm::open(
        name,
        shm::OFlags::CREATE | shm::OFlags::EXCL | shm::OFlags::RDWR,
        Mode::RUSR | Mode::WUSR,
    )?;
    // The lines one after the other, because the system takes one long piece much faster than many short ones.
    thread_local!(static ALL: RefCell<Vec<u8>> = const { RefCell::new(vec![]) });
    let made = ALL.with_borrow_mut(|all| {
        all.clear();
        rows.for_each(|r| all.extend_from_slice(r));
        File::from(fd).write_all(all)
    });
    if made.is_err() {
        let _ = shm::unlink(name);
    }
    made
}

fn leave<'a>(rows: impl Iterator<Item = &'a [u8]>) -> Option<String> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let name = format!(
        "/rw-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let mut left = LEFT.lock().ok()?;
    if OVER.load(Ordering::Relaxed) {
        return None;
    }
    share(&name, rows).ok()?;
    left.push_back(name.clone());
    if left.len() > 600 {
        // Long read, or the terminal is gone.
        for old in left.drain(..300) {
            let _ = shm::unlink(&*old);
        }
    }
    Some(name)
}

/// Removes what a Rewind left behind that was killed before the terminal had read everything. In the background, and only once.
pub fn tidy() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("tidy".into())
            .spawn(|| tidy_in(Path::new("/dev/shm")));
    });
}

/// Files of ours, by name and by owner, whose process is gone. A terminal takes a picture within milliseconds; the few seconds are for one that
/// is still busy with the last ones. A number that another process has by now counts as alive.
fn tidy_in(dir: &Path) {
    let Ok(me) = std::fs::metadata("/proc/self") else {
        return;
    };
    for file in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = file.file_name();
        let Some(pid) = name.to_str().and_then(maker) else {
            continue;
        };
        let Ok(is) = file.metadata() else { continue };
        let old = is
            .modified()
            .ok()
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|a| a > Duration::from_secs(5));
        if is.is_file()
            && is.uid() == me.uid()
            && old
            && !Path::new(&format!("/proc/{pid}")).exists()
        {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

/// The process that made a file with one of our names: "rw-PID-NUMBER" or "rw-ask-PID".
fn maker(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("rw-")?;
    let pid = match rest.strip_prefix("ask-") {
        Some(pid) => pid,
        None => {
            let (pid, n) = rest.split_once('-')?;
            n.parse::<u32>().ok()?;
            pid
        }
    };
    pid.parse().ok().filter(|&p| p > 0)
}

/// Removes shared memory nobody read. Only for the very end: a terminal that lags behind may still want it.
pub fn sweep() {
    if let Ok(mut left) = LEFT.lock() {
        OVER.store(true, Ordering::Relaxed);
        for old in left.drain(..) {
            let _ = shm::unlink(&*old);
        }
    }
}

// ---------------------------------------------------------------- bytes

/// A PNG with a palette. `row` fills in the colour numbers of one line. With `clear`, number 0 is see-through.
pub fn png(
    w: u32,
    h: u32,
    palette: &[[u8; 3]],
    clear: bool,
    mut row: impl FnMut(u32, &mut [u8]),
) -> Vec<u8> {
    let mut raw = vec![0; (w as usize + 1) * h as usize];
    for (y, line) in raw.chunks_exact_mut(w as usize + 1).enumerate() {
        row(y as u32, &mut line[1..]);
    }
    png_of(w, h, palette, clear, &raw)
}

/// The same from lines that already begin with a zero for "no filter".
pub fn png_of(w: u32, h: u32, palette: &[[u8; 3]], clear: bool, raw: &[u8]) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut part = |kind: &[u8; 4], body: &[u8]| {
        out.extend((body.len() as u32).to_be_bytes());
        out.extend(kind);
        out.extend(body);
        let mut crc = Crc::new();
        crc.update(kind);
        crc.update(body);
        out.extend(crc.sum().to_be_bytes());
    };
    part(
        b"IHDR",
        &[&w.to_be_bytes()[..], &h.to_be_bytes(), &[8, 3, 0, 0, 0]].concat(),
    );
    part(b"PLTE", palette.as_flattened());
    if clear {
        part(b"tRNS", &[0]);
    }
    part(b"IDAT", &deflate([raw]));
    part(b"IEND", b"");
    out
}

fn deflate<'a>(raw: impl IntoIterator<Item = &'a [u8]>) -> Vec<u8> {
    let mut z = ZlibEncoder::new(Vec::with_capacity(8192), Compression::fast());
    for part in raw {
        let _ = z.write_all(part);
    }
    z.finish().unwrap_or_default()
}

pub fn base64(data: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() {
                ABC[(n >> (18 - 6 * i)) as usize & 63] as char
            } else {
                '='
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_told_from_keys() {
        let mut l = Listener::default();
        // In pieces, with keys in between, as it happens.
        for part in [
            "a\x1b_Gi=31;O",
            "K\x1b\\\x1b[A\x1b_Gi=32;EBADF:no\x1b\\",
            "\x1b]11;rgb:1a1a/",
            "1b1b/1c1c\x07",
            "\x1b[6;20;",
            "10tb\x1b[?62;",
            "4cq",
        ] {
            assert!(!l.done);
            l.hear(part.as_bytes());
        }
        l.finish();
        assert!(l.done && l.pictures && !l.shared);
        assert_eq!(l.colours, ["]11;rgb:1a1a/1b1b/1c1c"]);
        assert_eq!((l.cell, &l.typed[..]), (Some((10, 20)), &b"a\x1b[Abq"[..]));
        let mut l = Listener::default();
        l.hear(b"\x1b[?6c");
        assert!(l.done && !l.pictures);
    }

    #[test]
    fn tmux_has_to_allow_it() {
        assert_eq!(tmux_answer("on\nxterm-kitty 10 20\n"), Some((10, 20)));
        assert_eq!(tmux_answer("off\nxterm-kitty 10 20\n"), None);
        assert_eq!(tmux_answer("\nxterm-kitty 10 20\n"), None);
        assert_eq!(tmux_answer("all\nfoot 10 20\n"), None);
        assert_eq!(tmux_answer("all\nxterm-ghostty 0 0\n"), None);
    }

    #[test]
    fn a_late_answer_still_counts() {
        for said in ["_Gi=31;OK", "_Gi=32;EBADF:no", "]11;rgb:0/0/0"] {
            heard_late(said);
            assert!(!shared_memory(), "{said}");
        }
        heard_late("_Gi=32;OK");
        assert!(shared_memory());
        set(false, false);
    }

    #[test]
    fn only_what_the_dead_left_is_removed() {
        assert_eq!(maker("rw-12-7"), Some(12));
        assert_eq!(maker("rw-ask-12"), Some(12));
        for other in [
            "rw-12",
            "rw-x-7",
            "rw-12-x",
            "rw-",
            "rw-0-1",
            "rw-12-7-1",
            "sem.rw-12-7",
            "rewind-12-7",
        ] {
            assert_eq!(maker(other), None, "{other}");
        }
        let dir = std::env::temp_dir().join(format!("rw-tidy-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A process that has just ended, and this one.
        let mut child = Command::new("true").spawn().unwrap();
        let (dead, alive) = (child.id(), std::process::id());
        child.wait().unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(60);
        let make = |name: String, old_too: bool| {
            let f = File::create(dir.join(&name)).unwrap();
            if old_too {
                f.set_modified(old).unwrap();
            }
            name
        };
        let gone = [
            make(format!("rw-{dead}-0"), true),
            make(format!("rw-{dead}-41"), true),
            make(format!("rw-ask-{dead}"), true),
        ];
        let stay = [
            make(format!("rw-{alive}-0"), true),
            make(format!("rw-{dead}-9"), false),
            make(format!("sem.{dead}"), true),
            make(format!("rw-{dead}"), true),
        ];
        tidy_in(&dir);
        let there = |name: &String| dir.join(name).exists();
        assert!(!gone.iter().any(there) && stay.iter().all(there));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn base64_pads() {
        for (a, b) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(a.as_bytes()), b);
        }
    }
}
