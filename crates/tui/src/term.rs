//! The real terminal: set up, the loop, and putting everything back whatever happens.

use crate::{UiOptions, draw};
use anyhow::{Context, Result, bail};
use crossterm::{
    cursor::Show,
    event::{
        DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event as Input, EventStream, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
        PushKeyboardEnhancementFlags,
    },
    execute,
    terminal::{
        BeginSynchronizedUpdate, Clear, ClearType, EndSynchronizedUpdate, EnterAlternateScreen,
        LeaveAlternateScreen, disable_raw_mode, enable_raw_mode, supports_keyboard_enhancement,
    },
};
use futures::StreamExt;
use ratatui::{Terminal, backend::CrosstermBackend};
use rw_core::{Command, Event};
use std::{
    collections::VecDeque,
    io::stdout,
    sync::{
        Mutex, Once, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::ThreadId,
    time::{Duration, Instant},
};
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::{Notify, mpsc},
};

static ACTIVE: AtomicBool = AtomicBool::new(false);

/// The thread that draws. Only a panic there ends the interface; the engine catches its own.
static DRAWS: Mutex<Option<ThreadId>> = Mutex::new(None);

/// Wakes a loop that has nothing to draw, so it notices the panic at once.
static BROKEN: Notify = Notify::const_new();

/// Safe to call any number of times, from anywhere.
fn restore() {
    if ACTIVE.swap(false, Ordering::SeqCst) {
        let mut out = stdout();
        // One at a time: a failure of the first must not skip the rest.
        let _ = execute!(out, EndSynchronizedUpdate);
        let _ = execute!(out, PopKeyboardEnhancementFlags);
        let _ = execute!(out, DisableMouseCapture, DisableBracketedPaste);
        let _ = execute!(out, LeaveAlternateScreen, Show);
        let _ = disable_raw_mode();
    }
}

struct Guard;

impl Guard {
    fn new(mouse: bool) -> Result<Self> {
        static HOOK: Once = Once::new();
        HOOK.call_once(|| {
            let before = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                if *DRAWS.lock().unwrap_or_else(PoisonError::into_inner)
                    == Some(std::thread::current().id())
                {
                    restore();
                    BROKEN.notify_one();
                }
                before(info);
            }));
        });
        ACTIVE.store(true, Ordering::SeqCst);
        let guard = Guard;
        enable_raw_mode().context("this needs an interactive terminal")?;
        let keys = supports_keyboard_enhancement().unwrap_or(false);
        execute!(stdout(), EnterAlternateScreen, EnableBracketedPaste)?;
        if keys {
            execute!(
                stdout(),
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            )?;
        }
        if mouse {
            execute!(stdout(), EnableMouseCapture)?;
        }
        Ok(guard)
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        restore();
    }
}

/// Runs until the user quits or the engine goes away.
pub async fn run(
    cmds: mpsc::Sender<Command>,
    mut events: mpsc::Receiver<Event>,
    opts: UiOptions,
) -> Result<()> {
    let mut app = opts.app();
    // Before the terminal changes, so that no signal can leave it changed.
    let mut hangup = signal(SignalKind::hangup())?;
    let mut term = signal(SignalKind::terminate())?;
    let _guard = Guard::new(opts.mouse)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout()))?;
    // Not `terminal.clear()`: it asks for the cursor position and fails where nobody answers.
    execute!(stdout(), Clear(ClearType::All))?;
    let mut input = EventStream::new();
    // Commands wait here when the engine is busy, so a full channel never holds up a key.
    let mut waiting: VecDeque<Command> = VecDeque::new();
    let mut last = Instant::now();
    let mut drawn = Instant::now();
    if opts.intro {
        app.play_intro();
    }

    // Input is shown at once. Events may come by the thousand, so those share frames.
    const FRAME: Duration = Duration::from_millis(12);
    let mut patient = false;

    loop {
        *DRAWS.lock().unwrap_or_else(PoisonError::into_inner) = Some(std::thread::current().id());
        let hold = patient && drawn.elapsed() < FRAME;
        if !hold && app.take_dirty() {
            execute!(stdout(), BeginSynchronizedUpdate)?;
            terminal.draw(|f| draw(&mut app, f))?;
            execute!(stdout(), EndSynchronizedUpdate)?;
            drawn = Instant::now();
        }
        if app.quit && waiting.is_empty() {
            return Ok(());
        }
        let next = if hold { Some(FRAME) } else { app.next_frame() };
        patient = false;
        let sleep = tokio::time::sleep(
            next.unwrap_or(Duration::ZERO)
                .saturating_sub(drawn.elapsed()),
        );
        let mut now = || app_time(&mut last);
        tokio::select! {
            biased;
            // A task on this thread panicked and the hook gave the terminal back.
            _ = BROKEN.notified() => bail!("stopped after a panic"),
            _ = hangup.recv() => return Ok(()),
            _ = term.recv() => return Ok(()),
            key = input.next() => {
                app.tick(now());
                match key {
                    Some(Ok(Input::Key(k))) => waiting.extend(app.on_key(k)),
                    Some(Ok(Input::Mouse(m))) => waiting.extend(app.on_mouse(m)),
                    Some(Ok(Input::Paste(p))) => waiting.extend(app.on_paste(&p)),
                    Some(Ok(Input::Resize(..))) => app.touch(),
                    Some(Ok(_)) => {}
                    Some(Err(e)) => return Err(e).context("reading the keyboard"),
                    None => return Ok(()),
                }
            }
            slot = cmds.reserve(), if !waiting.is_empty() => match (slot, waiting.pop_front()) {
                (Ok(slot), Some(c)) => slot.send(c),
                (Err(_), _) if app.quit => return Ok(()),
                (Err(_), _) => bail!("the engine stopped"),
                _ => {}
            },
            event = events.recv() => {
                app.tick(now());
                let Some(event) = event else {
                    if app.quit { return Ok(()) }
                    bail!("the engine stopped");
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
            _ = sleep, if next.is_some() => {
                app.tick(now());
                waiting.extend(app.take_commands());
            }
        }
    }
}

fn app_time(last: &mut Instant) -> Duration {
    let now = Instant::now();
    now - std::mem::replace(last, now)
}
