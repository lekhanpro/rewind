//! Programs that ask for input, in a terminal that the agent works with keys. The user can take one over and hand it
//! back.
//!
//! Such a program begins on the files that the last step left. It is not shown later changes, and what it changes itself
//! comes into the files of the run when it has ended, in the way in which the work of a helper does.

use crate::programs::Group;
use crate::run::Run;
use crate::text::{cut_middle, one_line, plain};
use crate::tools::CANCELLED;
use crate::{Engine, lock};
use anyhow::{Context, bail, ensure};
use async_trait::async_trait;
use rw_core::*;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::{Instant, sleep, sleep_until, timeout};

pub const TOOL: &str = "terminal";
/// Open at the same time, for one run and altogether.
const MAX_EACH: usize = 2;
const MAX_ALL: usize = 4;
/// Without a key from anybody, and altogether.
const IDLE: Duration = Duration::from_secs(30 * 60);
const LONGEST: Duration = Duration::from_secs(4 * 60 * 60);
/// The screen is shown to the model when it has not changed for so long.
const QUIET: Duration = Duration::from_millis(400);
/// A program that does not react at all gets this long.
const REACT: Duration = Duration::from_secs(1);
const WAIT: u64 = 10;
const MAX_WAIT: u64 = 120;
const MAX_TEXT: usize = 10_000;
const MAX_KEYS: usize = 50;
/// Between two pictures for the user.
const FRAME: Duration = Duration::from_millis(40);
const MAX_SCREEN: usize = 16_000;

/// A program in a terminal of its own.
#[async_trait]
pub trait Terminal: Send + Sync {
    /// What it shows now.
    fn screen(&self) -> Screen;
    /// Ticks whenever that changes.
    fn changes(&self) -> watch::Receiver<u64>;
    /// As a terminal sends them, such as `\r` for enter.
    fn send(&self, keys: &str) -> anyhow::Result<()>;
    fn resize(&self, rows: u16, columns: u16) -> anyhow::Result<()>;
    /// Hosts that it was kept from, in a sentence.
    fn refused(&self) -> Option<String>;
    /// Why it ended by itself. Empty when it had to.
    fn why(&self) -> String;
    async fn ended(&self);
    /// Ends it. `keep` works after that, too.
    async fn end(&self);
    /// Puts what it changed into the new layer `layer`, which is committed then. Gives the changes and the files that
    /// could not be read. None when there are none.
    async fn keep(&self, layer: LayerId) -> anyhow::Result<Option<(Vec<Change>, Vec<PathBuf>)>>;
}

#[derive(Default)]
pub struct Rack(Mutex<Vec<Arc<Term>>>);

struct Term {
    id: u32,
    name: String,
    command: String,
    since: u64,
    /// The step whose files it began on, and the layers of those.
    from: StepId,
    chain: Vec<LayerId>,
    program: Arc<dyn Terminal>,
    now: Mutex<Now>,
}

struct Now {
    /// The run that has it, or had it last.
    run: RunId,
    /// The step whose reply started it. None until that is in the tree.
    born: Option<StepId>,
    used: Instant,
    /// Set as long as the user has it. Ends the pictures for them.
    held: Option<CancellationToken>,
    /// The user has typed something since the model last saw it.
    typed: bool,
    ended: Option<String>,
    /// The model knows that.
    told: bool,
}

#[derive(Deserialize)]
struct Args {
    action: Action,
    name: Option<String>,
    command: Option<String>,
    #[serde(default)]
    hosts: Vec<String>,
    #[serde(default)]
    text: String,
    #[serde(default, alias = "keys")]
    press: Vec<String>,
    wait: Option<u64>,
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Action {
    #[serde(alias = "run", alias = "open")]
    Start,
    #[serde(alias = "type", alias = "send", alias = "press")]
    Keys,
    #[serde(alias = "read", alias = "look")]
    Screen,
    #[serde(alias = "kill", alias = "close")]
    Stop,
}

fn spec() -> ToolSpec {
    ToolSpec {
        name: TOOL.into(),
        description: "Work a program that asks for input, such as `npm create vite`, in a terminal. `start` runs `command`, \
                      `keys` types `text` and then presses `press`, `screen` looks again, `stop` ends it. Each answers with \
                      the screen once that is quiet. The program begins with your files as your last reply left them, and \
                      what it changes comes into yours when it has ended, except what git ignores. Prefer `bash` with \
                      options such as --yes where they exist. Never type a password; ask the user to take over in /jobs."
            .into(),
        schema: json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["start", "keys", "screen", "stop"]},
                "name": {"type": "string", "description": "A short name for it. Needed when there are several."},
                "command": {"type": "string", "description": "For start."},
                "hosts": {"type": "array", "items": {"type": "string"},
                          "description": "For start: hosts on the internet that it has to reach. The user is asked for each."},
                "text": {"type": "string", "description": "For keys: what to type."},
                "press": {"type": "array", "items": {"type": "string"},
                          "description": "For keys: enter, tab, esc, space, backspace, delete, up, down, left, right, home, end, \
                                          pageup, pagedown, or ctrl+ with a letter."},
                "wait": {"type": "integer", "minimum": 1,
                         "description": "The most seconds until it is quiet, 10 by default and 120 at most."},
            },
            "required": ["action"],
            "additionalProperties": false,
        }),
    }
}

/// What a terminal sends for a key.
fn code(key: &str) -> anyhow::Result<String> {
    let name = key.trim().to_lowercase();
    let known = match name.as_str() {
        "enter" | "return" => "\r",
        "tab" => "\t",
        "shift+tab" => "\x1b[Z",
        "esc" | "escape" => "\x1b",
        "space" => " ",
        "backspace" => "\x7f",
        "delete" => "\x1b[3~",
        "up" => "\x1b[A",
        "down" => "\x1b[B",
        "right" => "\x1b[C",
        "left" => "\x1b[D",
        "home" => "\x1b[H",
        "end" => "\x1b[F",
        "pageup" => "\x1b[5~",
        "pagedown" => "\x1b[6~",
        _ => {
            let letter = name.strip_prefix("ctrl+").or(name.strip_prefix("ctrl-"));
            let letter = letter.and_then(|l| l.bytes().next().filter(|_| l.len() == 1));
            match letter {
                Some(l @ b'a'..=b'z') => return Ok(char::from(l - b'a' + 1).into()),
                _ => bail!(
                    "There is no key {key:?}, so nothing was typed. `press` takes enter, tab, esc, space, backspace, delete, \
                     up, down, left, right, home, end, pageup, pagedown and ctrl+ with a letter. Put words into `text`."
                ),
            }
        }
    };
    Ok(known.into())
}

/// The screen in words, with what only its colours tell.
fn shown(screen: &Screen) -> String {
    let mut text = cut_middle(plain(&screen.text()), MAX_SCREEN);
    if text.trim().is_empty() {
        text = "(the screen is empty)".into();
    }
    let marked = screen.marked();
    if (1..=5).contains(&marked.len()) {
        let marked: Vec<_> = marked.iter().map(|m| one_line(&plain(m), 100)).collect();
        text.push_str(&format!("\n[highlighted: {}]", marked.join(" | ")));
    }
    text
}

impl Term {
    fn runs(&self) -> bool {
        lock(&self.now).ended.is_none()
    }

    fn held(&self) -> bool {
        lock(&self.now).held.is_some()
    }

    /// Whoever comes first says why.
    async fn end(&self, why: &str) {
        lock(&self.now).ended.get_or_insert_with(|| why.into());
        self.program.end().await;
    }
}

impl Engine {
    fn terminals(&self) -> Vec<Arc<Term>> {
        lock(&self.rack.0).clone()
    }

    fn terminal(&self, id: u32) -> Option<Arc<Term>> {
        self.terminals().into_iter().find(|t| t.id == id)
    }

    fn forget(&self, term: &Arc<Term>) {
        lock(&self.rack.0).retain(|t| !Arc::ptr_eq(t, term));
    }

    pub fn about_terminals(&self) -> Vec<JobInfo> {
        let all = self.terminals().into_iter().map(|t| {
            let screen = t.program.screen().text();
            let last = screen.lines().rev().find(|l| !l.trim().is_empty());
            let now = lock(&t.now);
            JobInfo {
                id: t.id,
                run: now.run,
                name: t.name.clone(),
                command: t.command.clone(),
                ports: vec![],
                open: vec![],
                since: t.since,
                last: one_line(last.unwrap_or_default(), 160),
                ended: now.ended.clone(),
                terminal: true,
            }
        });
        all.collect()
    }

    /// None when `id` is no terminal. One that has ended is taken off the list.
    pub async fn stop_terminal(&self, id: u32) -> Option<String> {
        let term = self.terminal(id)?;
        match term.runs() {
            true => term.end("the user stopped it").await,
            false => self.forget(&term),
        }
        self.send_programs().await;
        Some(format!("{} is stopped.", term.name))
    }

    pub fn is_terminal(&self, id: u32) -> bool {
        self.terminal(id).is_some()
    }

    pub async fn close_terminals(&self) {
        let all = std::mem::take(&mut *lock(&self.rack.0));
        let all = all.iter().map(|t| t.program.end());
        futures::future::join_all(all).await;
    }

    /// Notices when it ends, and ends it when nobody needs it any more.
    fn attend_terminal(self: &Arc<Self>, term: Arc<Term>) {
        let engine = Arc::downgrade(self);
        tokio::spawn(async move {
            let last = Instant::now() + LONGEST;
            loop {
                let idle = lock(&term.now).used + IDLE;
                tokio::select! {
                    _ = term.program.ended() => break,
                    _ = sleep_until(idle.min(last)) => {}
                }
                let now = Instant::now();
                if now >= last {
                    term.end("it ran for too long").await;
                } else if now >= lock(&term.now).used + IDLE {
                    term.end("nobody has used it for half an hour").await;
                }
            }
            let why = term.program.why();
            {
                let mut now = lock(&term.now);
                now.ended.get_or_insert(match why.is_empty() {
                    true => "the user's folder changed, which ends it".into(),
                    false => why,
                });
            }
            if let Some(engine) = engine.upgrade() {
                engine.send_programs().await;
            }
        });
    }

    /// The user has it from now on.
    pub fn take_terminal(self: &Arc<Self>, id: u32, rows: u16, columns: u16) -> anyhow::Result<()> {
        let term = self.terminal(id).context("This program is gone.")?;
        let stop = self.stop.child_token();
        {
            let mut now = lock(&term.now);
            if let Some(old) = now.held.replace(stop.clone()) {
                old.cancel();
            }
            now.used = Instant::now();
        }
        if term.runs() {
            term.program.resize(rows, columns)?;
        }
        let engine = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut changes = term.program.changes();
            loop {
                changes.borrow_and_update();
                let Some(engine) = engine.upgrade() else {
                    return;
                };
                let screen = term.program.screen();
                engine.emit(Event::Screen { id, screen });
                drop(engine);
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => return,
                    next = changes.changed() => if next.is_err() { return },
                }
                sleep(FRAME).await;
            }
        });
        Ok(())
    }

    pub fn type_in_terminal(&self, id: u32, keys: &str) -> anyhow::Result<()> {
        let term = self.terminal(id).context("This program is gone.")?;
        ensure!(term.held(), "Open the terminal first.");
        {
            let mut now = lock(&term.now);
            (now.used, now.typed) = (Instant::now(), true);
        }
        match term.runs() {
            true => term.program.send(keys),
            // They see that it is over.
            false => Ok(()),
        }
    }

    pub fn hand_back(&self, id: u32) {
        let held = self.terminal(id).and_then(|t| lock(&t.now).held.take());
        if let Some(held) = held {
            held.cancel();
        }
    }
}

impl Run {
    pub fn offer_terminals(&mut self) {
        if self.programs.is_some() && !self.plan {
            self.tools.push(spec());
        }
    }

    /// Those that this run may work: its own, and those that an earlier one on the way here has left.
    fn my_terminals(&self) -> Vec<Arc<Term>> {
        let engine = &self.engine;
        let path = lock(&engine.session).tree.path(self.tip);
        let live: Vec<RunId> = lock(&engine.runs).keys().copied().collect();
        let mut all = engine.terminals();
        all.retain(|t| {
            let mut now = lock(&t.now);
            let left = !live.contains(&now.run) && now.born.is_some_and(|b| path.contains(&b));
            if left {
                now.run = self.id;
            }
            now.run == self.id
        });
        all
    }

    /// At the start of a run: ends those that nobody on this way has started and nobody works with.
    pub async fn settle_terminals(&self) {
        let mine: Vec<u32> = self.my_terminals().iter().map(|t| t.id).collect();
        let live: Vec<RunId> = lock(&self.engine.runs).keys().copied().collect();
        let mut left = self.engine.terminals();
        left.retain(|t| !mine.contains(&t.id) && !live.contains(&lock(&t.now).run) && !t.held());
        for term in &left {
            self.engine.forget(term);
            term.program.end().await;
        }
        if !left.is_empty() {
            self.engine.send_programs().await;
        }
    }

    /// After a step was added.
    pub fn keep_terminals(&self) {
        for term in self.engine.terminals() {
            let mut now = lock(&term.now);
            if now.run == self.id {
                now.born.get_or_insert(self.tip);
            }
        }
    }

    /// At the end of a run: those whose step was never kept go, as nobody knows of them.
    pub fn leave_terminals(&self) {
        for term in self.engine.terminals() {
            let lost = {
                let now = lock(&term.now);
                now.run == self.id && now.born.is_none()
            };
            if lost {
                self.engine.forget(&term);
                tokio::spawn(async move { term.program.end().await });
            }
        }
    }

    /// Tells the model of those that have ended since it last looked.
    pub fn tell_terminals(&self) {
        let mut notes = vec![];
        for term in self.engine.terminals() {
            let mut now = lock(&term.now);
            if now.run == self.id && now.ended.is_some() && !std::mem::replace(&mut now.told, true)
            {
                notes.push(format!(
                    "[The program in the terminal `{}` has ended. Look at its `screen` to take over what it changed.]",
                    term.name
                ));
            }
        }
        let mut lost = lock(&self.engine.lost);
        lost.extend(notes.into_iter().map(|n| (self.tip, n)));
    }

    /// The tool of the model.
    pub async fn work_terminal(
        &mut self,
        layer: LayerId,
        args: Value,
        touched: &mut bool,
    ) -> anyhow::Result<String> {
        let args: Args = serde_json::from_value(args).map_err(|e| {
            let schema = spec().schema;
            anyhow::anyhow!(
                "Wrong arguments for `{TOOL}`: {e}. Expected: {}.",
                schema["properties"]
            )
        })?;
        let wait = Duration::from_secs(args.wait.unwrap_or(WAIT).clamp(1, MAX_WAIT));
        if args.action == Action::Start {
            let term = self.start_terminal(args, *touched).await?;
            if let Err(e) = self.until_quiet(&term, wait).await {
                self.engine.forget(&term);
                term.program.end().await;
                self.engine.send_programs().await;
                return Err(e);
            }
            return self.report_terminal(&term, layer, touched, "").await;
        }
        let term = self.pick_terminal(args.name.as_deref())?;
        let mut before = String::new();
        self.after_the_user(&term).await?;
        let typed = std::mem::take(&mut lock(&term.now).typed);
        if typed {
            before = "The user has worked it meanwhile. ".into();
        }
        match args.action {
            Action::Keys if typed => {
                before.push_str("Your keys were not sent, as the screen is another one now. ")
            }
            Action::Keys if term.runs() => {
                ensure!(args.text.len() <= MAX_TEXT, "`text` is too long.");
                ensure!(
                    args.press.len() <= MAX_KEYS,
                    "`press` has more than {MAX_KEYS} keys."
                );
                let keys: String = args
                    .press
                    .iter()
                    .map(|k| code(k))
                    .collect::<Result<_, _>>()?;
                ensure!(
                    !args.text.is_empty() || !keys.is_empty(),
                    "`text` and `press` are empty."
                );
                lock(&term.now).used = Instant::now();
                // Enter is what the key sends, and nothing else in a text presses one.
                let text = args.text.replace("\r\n", "\n").replace('\n', "\r");
                let text: String = text
                    .chars()
                    .filter(|c| *c == '\r' || *c == '\t' || !c.is_control())
                    .collect();
                if !text.is_empty() {
                    term.program.send(&text)?;
                    // Many take what comes at once for something that was pasted, with the enter in it.
                    sleep(Duration::from_millis(50)).await;
                }
                if !keys.is_empty() {
                    term.program.send(&keys)?;
                }
                self.until_quiet(&term, wait).await?;
            }
            Action::Stop => term.end("you stopped it").await,
            _ if term.runs() => self.until_quiet(&term, wait).await?,
            _ => {}
        }
        self.report_terminal(&term, layer, touched, &before).await
    }

    fn pick_terminal(&self, name: Option<&str>) -> anyhow::Result<Arc<Term>> {
        let all = self.my_terminals();
        let name = name.map(str::trim).filter(|n| !n.is_empty());
        let found = match (name, all.as_slice()) {
            (None, [one]) => Some(one),
            (Some(name), all) => all.iter().find(|t| t.name == name),
            _ => None,
        };
        found.cloned().with_context(|| {
            let names: Vec<_> = all.iter().map(|t| format!("`{}`", t.name)).collect();
            match names.is_empty() {
                true => "No terminal is open. `start` opens one.".into(),
                false => format!("Name one of the terminals you have: {}.", names.join(", ")),
            }
        })
    }

    async fn start_terminal(&mut self, args: Args, touched: bool) -> anyhow::Result<Arc<Term>> {
        let engine = self.engine.clone();
        let group: Arc<Group> = self
            .programs
            .clone()
            .context("There are no terminals here.")?;
        let command = args.command.unwrap_or_default().trim().to_string();
        ensure!(!command.is_empty(), "`command` is missing.");
        ensure!(!command.contains('\0'), "`command` contains a NUL byte.");
        ensure!(
            !touched,
            "The program would not see what this reply has changed already. Start it in your next reply."
        );
        let word = command.split_whitespace().next().unwrap_or_default();
        let name = args
            .name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty());
        let name = name
            .unwrap_or(word.rsplit('/').next().unwrap_or(word))
            .to_string();
        let known = |c: char| c.is_alphanumeric() || "-_.".contains(c);
        ensure!(
            name.len() <= 40 && name.chars().all(known),
            "`name` must be one short word, such as setup."
        );
        let mine = self.my_terminals();
        let open: Vec<_> = mine.iter().filter(|t| t.runs()).collect();
        ensure!(
            !mine.iter().any(|t| t.name == name),
            "There is a terminal `{name}` already. Stop it first, or take another name."
        );
        ensure!(
            open.len() < MAX_EACH,
            "{MAX_EACH} terminals are open already, which is the limit. Stop one first."
        );
        let hosts = self.agree_on_hosts(&args.hosts, &command).await?;
        let chain = lock(&engine.session).tree.layers(self.tip);
        let place = group.place(&engine).await?;
        let all = engine.terminals().iter().filter(|t| t.runs()).count();
        ensure!(
            all < MAX_ALL,
            "{MAX_ALL} terminals are open already in all lanes and branches together, which is the limit."
        );
        let program = place.terminal(&chain, &command, &hosts).await?;
        let term = Arc::new(Term {
            id: engine.id(),
            name,
            command,
            since: now_ms(),
            from: self.tip,
            chain,
            program,
            now: Mutex::new(Now {
                run: self.id,
                born: None,
                used: Instant::now(),
                held: None,
                typed: false,
                ended: None,
                told: false,
            }),
        });
        lock(&engine.rack.0).push(term.clone());
        engine.attend_terminal(term.clone());
        engine.send_programs().await;
        Ok(term)
    }

    /// Waits as long as the user has it.
    async fn after_the_user(&self, term: &Term) -> anyhow::Result<()> {
        if !term.held() {
            return Ok(());
        }
        let note = format!(
            "You have the terminal {}. The agent goes on when you hand it back",
            term.name
        );
        self.state(RunState::Waiting, note);
        while term.held() {
            tokio::select! {
                _ = self.cancel.cancelled() => bail!(CANCELLED),
                _ = sleep(QUIET / 4) => {}
            }
        }
        self.state(RunState::Working, "");
        Ok(())
    }

    /// Until the screen has settled, the program has ended, or it takes too long.
    async fn until_quiet(&self, term: &Term, longest: Duration) -> anyhow::Result<()> {
        let start = Instant::now();
        let mut changes = term.program.changes();
        let first = *changes.borrow_and_update();
        while start.elapsed() < longest {
            tokio::select! {
                biased;
                _ = self.cancel.cancelled() => bail!(CANCELLED),
                _ = term.program.ended() => {
                    // Its last words may still be on their way.
                    sleep(QUIET / 4).await;
                    return Ok(());
                }
                next = timeout(QUIET, changes.changed()) => match next {
                    Ok(Ok(())) => drop(changes.borrow_and_update()),
                    Ok(Err(_)) => sleep(QUIET / 4).await,
                    Err(_) => {
                        let moved = *changes.borrow() != first;
                        let empty = term.program.screen().text().is_empty();
                        if !empty && (moved || start.elapsed() > REACT) {
                            return Ok(());
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// The screen and how things stand. When it is over, its files come along.
    async fn report_terminal(
        &mut self,
        term: &Arc<Term>,
        layer: LayerId,
        touched: &mut bool,
        before: &str,
    ) -> anyhow::Result<String> {
        let screen = shown(&term.program.screen());
        let refused = term
            .program
            .refused()
            .map_or(String::new(), |r| format!("\n{r}"));
        // The word of its end may come a moment later.
        let over = timeout(Duration::from_millis(1), term.program.ended())
            .await
            .is_ok();
        while over && term.runs() {
            sleep(QUIET / 40).await;
        }
        let ended = lock(&term.now).ended.clone();
        let Some(why) = ended else {
            return Ok(format!(
                "{screen}{refused}\n[{before}`{}` waits or works.]",
                term.name
            ));
        };
        term.program.ended().await;
        self.engine.forget(term);
        let merged = self.take_over(term, layer, touched).await;
        self.engine.send_programs().await;
        let merged = match merged {
            Ok(merged) => merged,
            Err(e) => format!("What it changed could not be taken over: {e:#}"),
        };
        Ok(format!(
            "{screen}{refused}\n[{before}`{}` has ended: {why}. {merged}]",
            term.name
        ))
    }

    async fn take_over(
        &mut self,
        term: &Term,
        layer: LayerId,
        touched: &mut bool,
    ) -> anyhow::Result<String> {
        let engine = self.engine.clone();
        let theirs = lock(&engine.session).take_layer()?;
        let Some((changes, missed)) = term.program.keep(theirs).await? else {
            return Ok("It changed no files.".into());
        };
        let paths: BTreeSet<PathBuf> = changes.into_iter().map(|c| c.path).collect();
        let mut out = match paths.is_empty() {
            true => "It changed no files, except some that git ignores".into(),
            false => {
                let mut chain = term.chain.clone();
                chain.push(theirs);
                self.merge_layer(
                    layer,
                    theirs,
                    &paths,
                    (term.from, chain),
                    "program",
                    touched,
                )
                .await?
            }
        };
        if !missed.is_empty() {
            let names = missed.iter().take(10).map(|p| p.display().to_string());
            let names: Vec<_> = names.collect();
            out.push_str(&format!(" These could not be read: {}", names.join(", ")));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_have_names() {
        for (name, sent) in [
            ("enter", "\r"),
            (" Up ", "\x1b[A"),
            ("ctrl+c", "\x03"),
            ("Ctrl-D", "\x04"),
        ] {
            assert_eq!(code(name).unwrap(), sent);
        }
        for bad in ["", "yes", "ctrl+", "ctrl+cc", "ctrl+1", "\x1b"] {
            assert!(code(bad).is_err(), "{bad}");
        }
    }
}
