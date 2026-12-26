//! The real terminal: set up, the loop, and putting everything back whatever happens.

use crate::{
    App, Approval, Approve, Leave, Theme, UiOptions,
    app::Effect,
    clean::one_line,
    draw,
    theme::{Mode, luma, wished_light},
};
use anyhow::{Context, Result, bail};
use crossterm::{
    cursor::Show,
    event::{
        DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
        EnableFocusChange, EnableMouseCapture, Event as Input, EventStream, KeyCode, KeyEvent,
        KeyModifiers, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
        PushKeyboardEnhancementFlags,
    },
    execute,
    terminal::{
        Clear, ClearType, EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen,
        disable_raw_mode, enable_raw_mode,
    },
};
use futures::StreamExt;
use ratatui::{
    Terminal,
    backend::{Backend, ClearType as Wipe, CrosstermBackend, WindowSize},
    buffer::Cell,
    layout::{Position, Size},
    style::Color,
};
use rw_buddy::kitty;
use rw_core::{Command, Event};
use std::{
    cell::RefCell,
    collections::{HashSet, VecDeque},
    io::{self, Write, stdout},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex, Once, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    signal::unix::{Signal, SignalKind, signal},
    sync::mpsc,
};

static ACTIVE: AtomicBool = AtomicBool::new(false);
/// The cursor has a colour of ours.
static TINTED: AtomicBool = AtomicBool::new(false);

/// What panics said while the interface was up. Printed right away it would land in the middle of the picture. The
/// engine catches the panics of its runs and goes on, so they are only shown when the interface ends with an error.
static SAID: Mutex<Vec<String>> = Mutex::new(vec![]);

/// Safe to call any number of times, from anywhere.
fn restore() {
    if give_back() {
        kitty::sweep();
    }
}

/// The terminal as it was. False when it is that already.
fn give_back() -> bool {
    let ours = ACTIVE.swap(false, Ordering::SeqCst);
    if ours {
        let mut out = stdout();
        // One at a time: a failure of the first must not skip the rest.
        let _ = execute!(out, EndSynchronizedUpdate);
        if TINTED.swap(false, Ordering::SeqCst) {
            let _ = out.write_all(UNTINT).and_then(|_| out.flush());
        }
        // The title from before, where the terminal kept it.
        let _ = out.write_all(b"\x1b[23;0t").and_then(|_| out.flush());
        let _ = execute!(out, PopKeyboardEnhancementFlags);
        let _ = execute!(
            out,
            DisableMouseCapture,
            DisableBracketedPaste,
            DisableFocusChange
        );
        let _ = execute!(out, LeaveAlternateScreen, Show);
        let _ = disable_raw_mode();
    }
    ours
}

fn take_over(mouse: bool) -> Result<()> {
    ACTIVE.store(true, Ordering::SeqCst);
    enable_raw_mode().context("this needs an interactive terminal")?;
    let mut out = stdout();
    out.write_all(b"\x1b[22;0t")?;
    execute!(
        out,
        EnterAlternateScreen,
        EnableBracketedPaste,
        EnableFocusChange
    )?;
    if !matches!(std::env::var("TERM").as_deref(), Ok("linux" | "dumb")) {
        // Not asked for first: the answer may never come, and terminals that do not know this ignore it.
        execute!(
            out,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )?;
    }
    if mouse {
        execute!(out, EnableMouseCapture)?;
    }
    Ok(())
}

const UNTINT: &[u8] = b"\x1b]112\x1b\\";

fn tell_panics() {
    for said in SAID
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .drain(..)
    {
        eprintln!("{said}");
    }
}

struct Guard;

impl Guard {
    fn new(mouse: bool) -> Result<Self> {
        static HOOK: Once = Once::new();
        HOOK.call_once(|| {
            let before = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                if !ACTIVE.load(Ordering::SeqCst) {
                    return before(info);
                }
                let mut said = info.to_string();
                if std::env::var("RUST_BACKTRACE").is_ok_and(|v| v != "0") {
                    said += &format!("\n{}", std::backtrace::Backtrace::force_capture());
                }
                SAID.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(said);
            }));
        });
        let guard = Guard;
        take_over(mouse)?;
        Ok(guard)
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        restore();
        if std::thread::panicking() {
            tell_panics();
        }
    }
}

// ---------------------------------------------------------------- output

/// Collects a whole frame, so that it goes out in one piece, or not at all when it is like the one before.
#[derive(Clone, Default)]
struct Sheet(Rc<RefCell<Draft>>);

#[derive(Default)]
struct Draft {
    bytes: Vec<u8>,
    changed: bool,
    /// Where the cursor is, None while it is hidden.
    cursor: Option<Position>,
    was: Option<Position>,
}

impl Write for Sheet {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().bytes.extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The usual backend, except that it never asks the terminal where the cursor is: that waits for an answer.
struct Screen(CrosstermBackend<Sheet>, Sheet);

impl Backend for Screen {
    type Error = io::Error;
    fn draw<'a, I: Iterator<Item = (u16, u16, &'a Cell)>>(&mut self, content: I) -> io::Result<()> {
        let mut content = content.peekable();
        if content.peek().is_none() {
            return Ok(());
        }
        self.1.0.borrow_mut().changed = true;
        self.0.draw(content)
    }
    fn hide_cursor(&mut self) -> io::Result<()> {
        self.1.0.borrow_mut().cursor = None;
        self.0.hide_cursor()
    }
    fn show_cursor(&mut self) -> io::Result<()> {
        self.0.show_cursor()
    }
    fn get_cursor_position(&mut self) -> io::Result<Position> {
        Ok(Position::ORIGIN)
    }
    fn set_cursor_position<P: Into<Position>>(&mut self, p: P) -> io::Result<()> {
        let p = p.into();
        self.1.0.borrow_mut().cursor = Some(p);
        self.0.set_cursor_position(p)
    }
    fn clear(&mut self) -> io::Result<()> {
        self.1.0.borrow_mut().changed = true;
        self.0.clear()
    }
    fn clear_region(&mut self, kind: Wipe) -> io::Result<()> {
        self.1.0.borrow_mut().changed = true;
        self.0.clear_region(kind)
    }
    fn size(&self) -> io::Result<Size> {
        self.0.size()
    }
    fn window_size(&mut self) -> io::Result<WindowSize> {
        self.0.window_size()
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Sends a finished frame.
fn send(sheet: &Sheet, after: &[u8]) -> io::Result<()> {
    let frame = {
        let mut d = sheet.0.borrow_mut();
        let frame = std::mem::take(&mut d.bytes);
        let same = !std::mem::take(&mut d.changed) && d.cursor == d.was;
        d.was = d.cursor;
        if same && after.is_empty() {
            return Ok(());
        }
        frame
    };
    let mut all = Vec::with_capacity(frame.len() + after.len() + 32);
    all.extend_from_slice(b"\x1b[?2026h");
    all.extend_from_slice(&frame);
    // Pictures move the cursor; it goes back to where the frame left it.
    if !after.is_empty() {
        all.extend_from_slice(b"\x1b7");
        all.extend_from_slice(after);
        all.extend_from_slice(b"\x1b8");
    }
    all.extend_from_slice(b"\x1b[?2026l");
    let mut out = stdout().lock();
    out.write_all(&all)?;
    out.flush()
}

// ---------------------------------------------------------------- answers

/// Terminals answer questions on the same line that keys come in on, and crossterm takes these answers for typing.
/// This picks them out again. Nothing ever waits for one: the interface starts without, and changes when it comes.
#[derive(Default)]
struct Answers {
    text: Option<String>,
    held: Vec<KeyEvent>,
    since: Option<Instant>,
}

enum Heard {
    /// Keys the user pressed.
    Keys(Vec<KeyEvent>),
    Nothing,
    Said(String),
}

impl Answers {
    /// An answer arrives in one piece. Anything slower was typed by a person.
    const PATIENCE: Duration = Duration::from_millis(60);

    fn hear(&mut self, key: KeyEvent) -> Heard {
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let KeyCode::Char(c) = key.code else {
            return self.give_up(Some(key));
        };
        let Some(text) = &mut self.text else {
            if alt && !ctrl && matches!(c, ']' | '_') {
                self.text = Some(c.into());
                self.held = vec![key];
                self.since = Some(Instant::now());
                return Heard::Nothing;
            }
            return Heard::Keys(vec![key]);
        };
        if (alt && c == '\\') || (ctrl && c == 'g') {
            let text = std::mem::take(text);
            *self = Answers::default();
            return Heard::Said(text);
        }
        if alt || ctrl || text.len() > 400 {
            return self.give_up(Some(key));
        }
        text.push(c);
        self.held.push(key);
        Heard::Nothing
    }

    fn give_up(&mut self, key: Option<KeyEvent>) -> Heard {
        let mut keys = std::mem::take(&mut self.held);
        *self = Answers::default();
        keys.extend(key);
        Heard::Keys(keys)
    }

    fn waits(&self) -> Option<Duration> {
        Some(Self::PATIENCE.saturating_sub(self.since?.elapsed()))
    }
}

/// How long the interface waits to hear about pictures. Every terminal answers within a few milliseconds; one that is
/// slower is heard later, see [`Answers`].
const PATIENCE: Duration = Duration::from_millis(80);

/// Asks for the colours of the terminal.
fn ask() -> io::Result<()> {
    if matches!(std::env::var("TERM").as_deref(), Ok("linux" | "dumb")) {
        return Ok(());
    }
    let mut out = stdout().lock();
    write!(out, "\x1b]10;?\x1b\\\x1b]11;?\x1b\\")?;
    out.flush()
}

/// "rgb:1a1a/1b1b/1c1c" with one to four digits each.
fn color(text: &str) -> Option<Color> {
    let text = text.split_once(':')?.1;
    let mut parts = text.split('/').map(|p| {
        let max = 16u32.checked_pow(p.len() as u32)? - 1;
        let v = u32::from_str_radix(p, 16).ok()?;
        Some((v * 255 / max.max(1)) as u8)
    });
    Some(Color::Rgb(parts.next()??, parts.next()??, parts.next()??))
}

#[derive(Clone, Copy, Default)]
struct Known {
    ink: Option<Color>,
    ground: Option<Color>,
    /// The size of a cell in pixels, if the terminal shows pictures.
    cell: Option<(u16, u16)>,
}

impl Known {
    fn learn(&mut self, said: &str) {
        if let Some(c) = said.strip_prefix("]10;").and_then(color) {
            self.ink = Some(c);
        } else if let Some(c) = said.strip_prefix("]11;").and_then(color) {
            self.ground = Some(c);
        } else if said.starts_with("_Gi=31") && said.ends_with(";OK") && pictures_wanted() {
            // Late, but still good to know.
            self.cell = kitty::cell_size().or(Some((10, 20)));
        } else if pictures_wanted() {
            kitty::heard_late(said);
        }
    }

    /// After the window or its font changed.
    fn measure(&mut self) {
        if self.cell.is_some() {
            self.cell = kitty::cell_size().or(self.cell);
        }
    }
}

fn pictures_wanted() -> bool {
    std::env::var("REWIND_PIXELS").as_deref() != Ok("0")
}

/// Keys pressed before anybody listened, as far as they are common ones.
fn typed(bytes: &[u8]) -> Vec<KeyEvent> {
    let text = String::from_utf8_lossy(bytes);
    let mut out = vec![];
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let (code, mods) = match c {
            '\x1b' if chars.next_if(|c| matches!(c, '[' | 'O')).is_some() => {
                let code = match chars.find(|c| ('@'..='~').contains(c)) {
                    Some('A') => KeyCode::Up,
                    Some('B') => KeyCode::Down,
                    Some('C') => KeyCode::Right,
                    Some('D') => KeyCode::Left,
                    _ => continue,
                };
                (code, KeyModifiers::NONE)
            }
            '\x1b' => (KeyCode::Esc, KeyModifiers::NONE),
            '\u{fffd}' => continue,
            '\r' | '\n' => (KeyCode::Enter, KeyModifiers::NONE),
            '\t' => (KeyCode::Tab, KeyModifiers::NONE),
            '\x7f' | '\x08' => (KeyCode::Backspace, KeyModifiers::NONE),
            c if (c as u32) < 27 => (
                KeyCode::Char((c as u8 + b'a' - 1) as char),
                KeyModifiers::CONTROL,
            ),
            c if c.is_control() => continue,
            c => (KeyCode::Char(c), KeyModifiers::NONE),
        };
        out.push(KeyEvent::new(code, mods));
    }
    out
}

// ---------------------------------------------------------------- the loop

/// The terminal, taken over until this is dropped. It can show several sessions one after the other.
pub struct Ui {
    // Before the guard, so that nothing reads the keyboard any more when the terminal is given back.
    input: EventStream,
    answers: Answers,
    known: Known,
    early: Vec<KeyEvent>,
    sheet: Sheet,
    terminal: Terminal<Screen>,
    hangup: Signal,
    term: Signal,
    int: Signal,
    quit: Signal,
    /// For pictures from the clipboard and drafts in the user's editor. Gone when the interface closes.
    scratch: Option<tempfile::TempDir>,
    _guard: Guard,
}

/// What the world around the interface has to say to it.
enum News {
    Files(Vec<String>),
    Ignored(Vec<String>),
    Models(Result<Vec<crate::ModelChoice>, String>),
    Connect(crate::connect::Answer),
    Shelf(crate::shelf::Answer),
    Past(Vec<crate::SessionInfo>),
    Sizes(Vec<(String, String)>),
    Deleted(String, Result<String, String>),
    Wrote(PathBuf, io::Result<()>),
    Clip(crate::Clip),
    /// The home screen could not be remembered, and why.
    Kept(String),
}

impl Ui {
    /// Must be called inside a tokio runtime.
    pub fn open(opts: &UiOptions) -> Result<Ui> {
        // Before the terminal changes, so that no signal can leave it changed.
        let hangup = signal(SignalKind::hangup())?;
        let term = signal(SignalKind::terminate())?;
        // Not the key, which arrives as one, but a signal from elsewhere.
        let int = signal(SignalKind::interrupt())?;
        let quit = signal(SignalKind::quit())?;
        let guard = Guard::new(opts.mouse)?;
        // Before anything else reads the keyboard.
        let heard = if pictures_wanted() {
            kitty::ask(PATIENCE)
        } else {
            Default::default()
        };
        let mut known = Known {
            cell: heard.cell,
            ..Default::default()
        };
        heard.colours.iter().for_each(|c| known.learn(c));
        let sheet = Sheet::default();
        let terminal = Terminal::new(Screen(CrosstermBackend::new(sheet.clone()), sheet.clone()))?;
        execute!(stdout(), Clear(ClearType::All))?;
        if known.ground.is_none() {
            ask()?;
        }
        Ok(Ui {
            input: EventStream::new(),
            answers: Answers::default(),
            known,
            early: typed(&heard.typed),
            sheet,
            terminal,
            hangup,
            term,
            int,
            quit,
            scratch: None,
            _guard: guard,
        })
    }

    fn theme(&self, opts: &UiOptions) -> Theme {
        let base = Theme::new(opts.theme, opts.colors);
        let Some(ground) = self.known.ground.filter(|_| opts.theme == Mode::Auto) else {
            return base;
        };
        let light = luma(ground) > 128;
        if wished_light().is_some_and(|w| w != light) {
            return base;
        }
        let usual = Theme::new(if light { Mode::Light } else { Mode::Dark }, opts.colors);
        Theme::on(
            ground,
            self.known.ink.unwrap_or(usual.ink),
            light,
            base.colors,
        )
    }

    /// Shows each of `list` and waits for an answer. None where the user wants to be asked again. An error when the
    /// user would rather leave.
    pub async fn approve(
        &mut self,
        list: Vec<Approval>,
        opts: &UiOptions,
    ) -> Result<Vec<Option<bool>>> {
        let mut state = Approve::new(accent(self.theme(opts), opts), list);
        let mut last = Instant::now();
        let mut shown = 0;
        while !state.done() {
            if shown != state.answers.len() {
                shown = state.answers.len();
                self.terminal.clear()?;
            }
            self.terminal.draw(|f| state.draw(f))?;
            send(&self.sheet, &[])?;
            let wait = self.answers.waits();
            let arms = (!state.armed()).then_some(Duration::from_millis(100));
            let next = [wait, arms].into_iter().flatten().min();
            tokio::select! {
                _ = self.hangup.recv() => bail!("the terminal went away"),
                _ = self.term.recv() => bail!("asked to stop"),
                _ = self.int.recv() => bail!("asked to stop"),
                _ = self.quit.recv() => bail!("asked to stop"),
                key = self.input.next() => {
                    state.tick(last.elapsed());
                    last = Instant::now();
                    match key {
                        Some(Ok(Input::Key(k))) => match self.answers.hear(k) {
                            Heard::Keys(keys) => keys.into_iter().for_each(|k| state.on_key(k)),
                            Heard::Said(s) => {
                                self.known.learn(&s);
                                let theme = self.theme(opts);
                                if theme.ground != state.theme().ground {
                                    state.set_theme(accent(theme, opts));
                                }
                            }
                            Heard::Nothing => {}
                        },
                        Some(Ok(_)) => {}
                        Some(Err(e)) => return Err(e).context("reading the keyboard"),
                        None => bail!("the keyboard went away"),
                    }
                }
                _ = tokio::time::sleep(next.unwrap_or_default()), if next.is_some() => {
                    state.tick(last.elapsed());
                    last = Instant::now();
                    if self.answers.waits().is_some_and(|w| w.is_zero())
                        && let Heard::Keys(keys) = self.answers.give_up(None)
                    {
                        keys.into_iter().for_each(|k| state.on_key(k));
                    }
                }
            }
        }
        if state.quit {
            bail!("left before the session began");
        }
        self.terminal.clear()?;
        Ok(state.answers)
    }

    /// Runs one session until the user leaves it or the engine goes away.
    pub async fn session(
        &mut self,
        cmds: mpsc::Sender<Command>,
        events: mpsc::Receiver<Event>,
        opts: &UiOptions,
    ) -> Result<Leave> {
        let mut app = opts.app();
        app.set_theme(self.theme(opts));
        app.set_pixels(self.known.cell);
        let ready = Arc::new(tokio::sync::Notify::new());
        let ring = ready.clone();
        app.set_bell(Arc::new(move || ring.notify_one()));
        self.terminal.clear()?;
        let result = self.serve(&mut app, cmds, events, opts, &ready).await;
        let bytes = app.clear_images();
        let _ = send(&self.sheet, &bytes);
        result
    }

    async fn serve(
        &mut self,
        app: &mut App,
        cmds: mpsc::Sender<Command>,
        mut events: mpsc::Receiver<Event>,
        opts: &UiOptions,
        ready: &tokio::sync::Notify,
    ) -> Result<Leave> {
        // Commands wait here when the engine is busy, so a full channel never holds up a key.
        let mut waiting: VecDeque<Command> = VecDeque::new();
        let (tell, mut news) = mpsc::unbounded_channel::<News>();
        let mut last = Instant::now();
        let mut drawn = Instant::now();
        let mut size = self.terminal.size()?;
        // Input is shown at once. Events may come by the thousand, so those share frames.
        const FRAME: Duration = Duration::from_millis(12);
        let mut patient = false;
        let mut tinted = None;
        let mut title = String::new();

        for k in std::mem::take(&mut self.early) {
            waiting.extend(app.on_key(k));
        }

        loop {
            let hold = patient && drawn.elapsed() < FRAME;
            if !hold && app.take_dirty() {
                let now = self.terminal.size()?;
                let mut after = vec![];
                if now != size {
                    size = now;
                    after = app.clear_images();
                    self.known.measure();
                    app.set_pixels(self.known.cell);
                    app.take_dirty();
                }
                self.terminal.draw(|f| draw(app, f))?;
                after.extend(app.images());
                let tint = app.cursor_colour();
                if tint != tinted {
                    tinted = tint;
                    TINTED.store(tint.is_some(), Ordering::SeqCst);
                    match tint {
                        Some([r, g, b]) => {
                            after.extend(format!("\x1b]12;#{r:02x}{g:02x}{b:02x}\x1b\\").bytes())
                        }
                        None => after.extend(UNTINT),
                    }
                }
                send(&self.sheet, &after)?;
                drawn = Instant::now();
            } else if !hold {
                let picture = app.picture();
                if !picture.is_empty() {
                    send(&self.sheet, &picture)?;
                }
            }
            let now = app.window_title();
            if now != title {
                title = now;
                let mut out = stdout().lock();
                write!(out, "\x1b]2;{title}\x1b\\")?;
                out.flush()?;
            }
            for e in std::mem::take(&mut app.effects) {
                match e {
                    Effect::Clipboard => {
                        let (dir, tell) = (self.scratch(), tell.clone());
                        tokio::spawn(async move {
                            let _ = tell.send(News::Clip(crate::clip::read(dir).await));
                        });
                    }
                    Effect::Edit(_) | Effect::Suspend => {
                        let _ = send(&self.sheet, &app.clear_images());
                        give_back();
                        // A new one that nobody asks for keys yet; the old one would take them from the editor.
                        self.input = EventStream::new();
                        self.answers = Answers::default();
                        if let Effect::Edit(text) = e {
                            let edited = self.edit(&text, app, &mut events).await;
                            app.edited(edited);
                        } else {
                            // Without a shell that could bring it back, the system ignores this.
                            let _ = rustix::process::kill_current_process_group(
                                rustix::process::Signal::TSTP,
                            );
                        }
                        take_over(opts.mouse)?;
                        self.terminal.clear()?;
                        app.tick(app_time(&mut last));
                        app.focus(true);
                        waiting.extend(app.take_commands());
                        (tinted, title) = (None, String::new());
                    }
                    e => carry_out(e, app, opts, &tell)?,
                }
            }
            if app.quit && waiting.is_empty() {
                return Ok(app.leave.clone());
            }
            // The app counts from its last tick. The text may have been drawn long before that, while only the picture moved.
            let due = match hold {
                true => Some(FRAME.saturating_sub(drawn.elapsed())),
                false => app.next_frame().map(|n| n.saturating_sub(last.elapsed())),
            };
            patient = false;
            let due = [due, self.answers.waits()].into_iter().flatten().min();
            tokio::select! {
                biased;
                _ = self.hangup.recv() => return Ok(Leave::Quit),
                _ = self.term.recv() => return Ok(Leave::Quit),
                _ = self.int.recv() => return Ok(Leave::Quit),
                _ = self.quit.recv() => return Ok(Leave::Quit),
                key = self.input.next() => {
                    app.tick(app_time(&mut last));
                    match key {
                        Some(Ok(Input::Key(k))) => match self.answers.hear(k) {
                            Heard::Keys(keys) => keys.into_iter().for_each(|k| waiting.extend(app.on_key(k))),
                            Heard::Nothing => {}
                            Heard::Said(s) => {
                                self.known.learn(&s);
                                if let Some(g) = self.known.ground {
                                    app.set_ground(g, self.known.ink);
                                }
                                app.set_pixels(self.known.cell);
                            }
                        },
                        Some(Ok(Input::Mouse(m))) => waiting.extend(app.on_mouse(m)),
                        Some(Ok(Input::Paste(p))) => waiting.extend(app.on_paste(&p)),
                        Some(Ok(Input::Resize(..))) => app.touch(),
                        Some(Ok(Input::FocusGained)) => app.focus(true),
                        Some(Ok(Input::FocusLost)) => app.focus(false),
                        Some(Err(e)) => return Err(e).context("reading the keyboard"),
                        None => return Ok(Leave::Quit),
                    }
                }
                _ = ready.notified() => app.tick(app_time(&mut last)),
                slot = cmds.reserve(), if !waiting.is_empty() => match (slot, waiting.pop_front()) {
                    (Ok(slot), Some(c)) => slot.send(c),
                    (Err(_), _) if app.quit => return Ok(app.leave.clone()),
                    (Err(_), _) => return gone(),
                    _ => {}
                },
                Some(n) = news.recv() => {
                    app.tick(app_time(&mut last));
                    match n {
                        News::Files(f) => app.set_files(f),
                        News::Ignored(f) => app.set_ignored(f),
                        News::Models(m) => app.set_models(m),
                        News::Connect(a) => app.connected(a),
                        News::Shelf(a) => app.shelved(a),
                        News::Past(p) => app.set_past(p),
                        News::Sizes(s) => app.set_sizes(s),
                        News::Deleted(id, r) => app.deleted(&id, r),
                        News::Wrote(p, r) => app.wrote(&p, r),
                        News::Clip(c) => waiting.extend(app.on_clip(c)),
                        News::Kept(e) => app.not_kept(&e),
                    }
                    waiting.extend(app.take_commands());
                }
                event = events.recv() => {
                    app.tick(app_time(&mut last));
                    let Some(event) = event else {
                        if app.quit { return Ok(app.leave.clone()) }
                        return gone();
                    };
                    patient = true;
                    app.update(event);
                    // Take what else is there, so a burst costs one frame, but not so much that keys wait.
                    for _ in 0..256 {
                        let Ok(e) = events.try_recv() else { break };
                        app.update(e);
                    }
                    waiting.extend(app.take_commands());
                }
                _ = tokio::time::sleep(due.unwrap_or_default()), if due.is_some() => {
                    app.tick(app_time(&mut last));
                    if self.answers.waits().is_some_and(|w| w.is_zero())
                        && let Heard::Keys(keys) = self.answers.give_up(None)
                    {
                        keys.into_iter().for_each(|k| waiting.extend(app.on_key(k)));
                    }
                    waiting.extend(app.take_commands());
                }
            }
        }
    }
}

impl Ui {
    /// A folder that only this user can read, made when it is needed.
    fn scratch(&mut self) -> Option<PathBuf> {
        use std::os::unix::fs::PermissionsExt;
        if self.scratch.is_none() {
            let near = std::env::var_os("XDG_RUNTIME_DIR")
                .map(PathBuf::from)
                .filter(|d| d.is_dir());
            let mut make = tempfile::Builder::new();
            make.prefix("rewind-")
                .permissions(std::fs::Permissions::from_mode(0o700));
            let made = near
                .and_then(|d| make.tempdir_in(d).ok())
                .or_else(|| make.tempdir().ok());
            self.scratch = made;
        }
        self.scratch.as_ref().map(|d| d.path().to_path_buf())
    }

    /// Lets the user write in their own editor. What the engine says meanwhile is heard, so that it never waits.
    async fn edit(
        &mut self,
        text: &str,
        app: &mut App,
        events: &mut mpsc::Receiver<Event>,
    ) -> Result<String, String> {
        let set = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
        let editor = set("VISUAL").or(set("EDITOR")).unwrap_or("vi".into());
        let file = self
            .scratch()
            .ok_or("There is no place for the draft")?
            .join("prompt.md");
        std::fs::write(&file, text).map_err(|e| format!("The draft cannot be written: {e}"))?;
        // With arguments, as in "code --wait", which is what a shell is for.
        let mut child = tokio::process::Command::new("sh")
            .args(["-c", &format!("{editor} \"$1\""), "sh"])
            .arg(&file)
            .spawn()
            .map_err(|e| format!("{editor} cannot be started: {e}"))?;
        let mut open = true;
        let status = loop {
            tokio::select! {
                s = child.wait() => break s,
                e = events.recv(), if open => match e {
                    Some(e) => app.update(e),
                    None => open = false,
                },
            }
        };
        let text =
            std::fs::read_to_string(&file).map_err(|e| format!("The draft cannot be read: {e}"));
        let _ = std::fs::remove_file(&file);
        match status {
            Ok(s) if s.success() => text,
            Ok(_) => Err(format!(
                "{} ended with an error, so your text is as it was. $EDITOR names another one",
                one_line(&editor)
            )),
            Err(e) => Err(e.to_string()),
        }
    }
}

fn gone() -> Result<Leave> {
    restore();
    tell_panics();
    bail!("the engine stopped")
}

/// Runs until the user quits or the engine goes away.
pub async fn run(
    cmds: mpsc::Sender<Command>,
    events: mpsc::Receiver<Event>,
    opts: UiOptions,
) -> Result<Leave> {
    Ui::open(&opts)?.session(cmds, events, &opts).await
}

fn app_time(last: &mut Instant) -> Duration {
    let now = Instant::now();
    now - std::mem::replace(last, now)
}

fn carry_out(
    e: Effect,
    app: &mut App,
    opts: &UiOptions,
    tell: &mpsc::UnboundedSender<News>,
) -> Result<()> {
    match e {
        Effect::Copy(text) => {
            let mut out = stdout().lock();
            write!(out, "\x1b]52;c;{}\x1b\\", base64(text.as_bytes()))?;
            out.flush()?;
        }
        Effect::Attention(text) => {
            // One of them is what this terminal understands, or neither does harm.
            let text: String = one_line(&text).chars().take(200).collect();
            let mut out = stdout().lock();
            write!(out, "\x07\x1b]9;{}: {text}\x1b\\", opts.name)?;
            out.flush()?;
        }
        Effect::Write(path, text) => {
            let tell = tell.clone();
            tokio::task::spawn_blocking(move || {
                let result = write_new(&path, &text);
                let _ = tell.send(News::Wrote(path, result));
            });
        }
        // Those need the terminal itself.
        Effect::Clipboard | Effect::Edit(_) | Effect::Suspend => {}
        Effect::ListFiles => {
            let (root, tell) = (app.root.clone(), tell.clone());
            tokio::task::spawn_blocking(move || {
                let known = list_files(&root);
                let _ = tell.send(News::Files(known.clone()));
                let _ = tell.send(News::Ignored(list_ignored(&root, &known)));
            });
        }
        Effect::Keep(look) => {
            if let Some(h) = opts.host.clone() {
                let tell = tell.clone();
                tokio::task::spawn_blocking(move || {
                    if let Err(e) = h.keep(&look) {
                        let _ = tell.send(News::Kept(e));
                    }
                });
            }
        }
        Effect::KeepPet(id) => {
            if let Some(h) = opts.host.clone() {
                let tell = tell.clone();
                tokio::task::spawn_blocking(move || {
                    if let Err(e) = h.keep_pet(&id) {
                        let _ = tell.send(News::Kept(e));
                    }
                });
            }
        }
        Effect::ListSessions => {
            if let Some(h) = &opts.host {
                let (past, tell) = (h.past(), tell.clone());
                tokio::spawn(async move {
                    let _ = tell.send(News::Past(past.await));
                });
            }
        }
        Effect::WeighSessions => {
            if let Some(h) = &opts.host {
                let (sizes, tell) = (h.sizes(), tell.clone());
                tokio::spawn(async move {
                    let _ = tell.send(News::Sizes(sizes.await));
                });
            }
        }
        Effect::DeleteSession(id) => {
            if let Some(h) = &opts.host {
                let (gone, tell) = (h.delete(&id), tell.clone());
                tokio::spawn(async move {
                    let _ = tell.send(News::Deleted(id, gone.await));
                });
            }
        }
        Effect::Shelf(ask) => {
            if let Some(h) = &opts.host {
                let tell = tell.clone();
                h.shelf(ask, Arc::new(move |a| drop(tell.send(News::Shelf(a)))));
            }
        }
        Effect::Connect(ask) => {
            if let Some(h) = &opts.host {
                let tell = tell.clone();
                h.connect(ask, Arc::new(move |a| drop(tell.send(News::Connect(a)))));
            }
        }
        Effect::ListModels => {
            if let Some(h) = &opts.host {
                let (asked, tell) = (h.models(), tell.clone());
                tokio::spawn(async move {
                    let _ = tell.send(News::Models(asked.await));
                });
            }
        }
    }
    Ok(())
}

fn write_new(path: &Path, text: &str) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    // A conversation can hold private things.
    let mut file = std::fs::File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(text.as_bytes())
}

fn list_files(root: &Path) -> Vec<String> {
    const MOST: usize = 50_000;
    let walk = ignore::WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .filter_entry(|e| e.file_name() != ".git")
        .build();
    let mut all: Vec<String> = walk
        .flatten()
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
        .filter_map(|e| Some(e.path().strip_prefix(root).ok()?.to_str()?.to_string()))
        // A name with such characters could not be typed anyway.
        .filter(|p| !p.contains(char::is_control))
        .take(MOST)
        .collect();
    all.sort_by_key(|p| (p.matches('/').count(), p.clone()));
    all
}

/// The files that the list above leaves out, the nearest first, since a folder of packages can hold more than anybody
/// would look for.
fn list_ignored(root: &Path, known: &[String]) -> Vec<String> {
    const MOST: usize = 20_000;
    let known: HashSet<&str> = known.iter().map(String::as_str).collect();
    let (mut out, mut looked) = (vec![], 0);
    let mut folders = VecDeque::from([root.to_path_buf()]);
    while let Some(folder) = folders.pop_front() {
        for e in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            looked += 1;
            if out.len() >= MOST || looked > 10 * MOST {
                return out;
            }
            let Ok(kind) = e.file_type() else { continue };
            if kind.is_dir() && e.file_name() != ".git" {
                folders.push_back(e.path());
            } else if kind.is_file()
                && let Ok(path) = e.path().strip_prefix(root)
                && let Some(path) = path.to_str()
                && !path.contains(char::is_control)
                && !known.contains(path)
            {
                out.push(path.to_string());
            }
        }
    }
    out
}

fn base64(data: &[u8]) -> String {
    const SET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = c.iter().fold(0u32, |n, &b| n << 8 | b as u32) << (8 * (3 - c.len()));
        for i in 0..4 {
            out.push(if i <= c.len() {
                SET[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

/// Questions that come before the home screen already have its accent.
fn accent(theme: Theme, opts: &UiOptions) -> Theme {
    use rw_buddy::gallery;
    if theme.flat() || !gallery::exists(&opts.look.theme) {
        return theme;
    }
    let id = gallery::ids()
        .find(|i| *i == opts.look.theme)
        .unwrap_or("koi");
    let [r, g, b] = gallery::look_of(id, !theme.light).accent;
    theme.accented(ratatui::style::Color::Rgb(r, g, b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEventKind;

    #[test]
    fn text_for_the_clipboard() {
        for (a, b) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
        ] {
            assert_eq!(base64(a.as_bytes()), b);
        }
    }

    #[test]
    fn files_that_git_ignores_are_listed_apart() {
        let dir = tempfile::tempdir().unwrap();
        let put = |path: &str| {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x").unwrap();
        };
        std::fs::write(dir.path().join(".gitignore"), "*.log\nbuild/\n").unwrap();
        let all = [
            "src/a.rs",
            "src/a.log",
            "build/deep/out.js",
            ".env",
            ".git/config",
        ];
        all.into_iter().for_each(put);
        let known = list_files(dir.path());
        assert_eq!(known, [".env", ".gitignore", "src/a.rs"]);
        assert_eq!(
            list_ignored(dir.path(), &known),
            ["src/a.log", "build/deep/out.js"]
        );
    }

    fn key(c: char, m: KeyModifiers) -> KeyEvent {
        KeyEvent {
            kind: KeyEventKind::Press,
            ..KeyEvent::new(KeyCode::Char(c), m)
        }
    }

    #[test]
    fn answers_are_not_typing() {
        let mut a = Answers::default();
        let mut said = vec![];
        let mut keys = vec![];
        let mut hear = |k| match a.hear(k) {
            Heard::Said(s) => said.push(s),
            Heard::Keys(k) => keys.extend(k.into_iter().map(|k| k.code)),
            Heard::Nothing => {}
        };
        hear(key('h', KeyModifiers::NONE));
        hear(key(']', KeyModifiers::ALT));
        "11;rgb:ffff/8080/0000"
            .chars()
            .for_each(|c| hear(key(c, KeyModifiers::NONE)));
        hear(key('\\', KeyModifiers::ALT));
        hear(key('_', KeyModifiers::ALT));
        "Gi=31;OK"
            .chars()
            .for_each(|c| hear(key(c, KeyModifiers::NONE)));
        hear(key('g', KeyModifiers::CONTROL));
        // A person who presses alt and a bracket, and goes on writing.
        hear(key(']', KeyModifiers::ALT));
        hear(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(said, ["]11;rgb:ffff/8080/0000", "_Gi=31;OK"]);
        assert_eq!(
            keys,
            [KeyCode::Char('h'), KeyCode::Char(']'), KeyCode::Enter]
        );
        let mut k = Known::default();
        said.iter().for_each(|s| k.learn(s));
        assert_eq!(
            (k.ground, k.cell.is_some()),
            (Some(Color::Rgb(255, 128, 0)), true)
        );
        let codes: Vec<_> = typed("hé\r\x03\x1b[D\x1b[1;5C".as_bytes())
            .into_iter()
            .map(|k| (k.code, k.modifiers))
            .collect();
        assert_eq!(
            codes[2..],
            [
                (KeyCode::Enter, KeyModifiers::NONE),
                (KeyCode::Char('c'), KeyModifiers::CONTROL),
                (KeyCode::Left, KeyModifiers::NONE),
                (KeyCode::Right, KeyModifiers::NONE),
            ]
        );
        assert_eq!(color("rgb:f/0/8"), Some(Color::Rgb(255, 0, 136)));
        assert_eq!(color("rgb:zz/0/8"), None);
    }
}
