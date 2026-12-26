//! One guest of one run: started when it is needed, kept while it can go on, and started again when the user has gone
//! somewhere else in the tree.

use crate::den::{Den, Lodging, Pipes, Stay};
use crate::find::Found;
use crate::look::{cut, short};
use crate::news::*;
use crate::past::{Mark, Place, Work};
use crate::program::Speaks;
use crate::talk::*;
use crate::wire::{Line, Wire};
use crate::{acp::Acp, acp::harmless, claude, claude::Claude, codex::Codex};
use anyhow::{Context, Result};
use rustix::fs::{CWD, FileType, Mode, mknodat};
use rw_core::{CancellationToken, Change, LayerId, Message, ToolCall, Usage};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::unix::pipe;
use tokio::sync::mpsc;
use tokio::time::{sleep_until, timeout};

/// What one tool gave back, as it is kept in the tree.
const MAX_OUTPUT: usize = 64 << 10;

/// How long a question may wait for the call it is about to be announced.
const HOLD: Duration = Duration::from_secs(1);

/// What a guest may do without asking the user. Whatever it is, nothing reaches the project before the user applies it.
///
/// Its questions are a courtesy and no safeguard: a program decides by itself when it asks, and Codex asks before hardly any
/// command, whatever is set here. What the user allowed once runs next to the guest and could answer later questions in the
/// user's place. The sandbox is what holds a guest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Trust {
    /// The user sees every question that it asks.
    Nothing,
    /// Files of the project need no question, as rewinding brings them back. Commands and the network do.
    #[default]
    Files,
    /// It is never made to wait.
    Everything,
}

/// How long to wait for a guest.
#[derive(Clone, Copy, Debug)]
pub struct Patience {
    /// Until it has started and answers. Some load a lot first.
    pub start: Duration,
    /// How long it may say nothing before the user is told.
    pub quiet: Duration,
    /// How long it has to stop by itself.
    pub stop: Duration,
}

impl Default for Patience {
    fn default() -> Self {
        Patience {
            start: Duration::from_secs(60),
            quiet: Duration::from_secs(180),
            stop: Duration::from_secs(5),
        }
    }
}

#[derive(Clone)]
pub struct Options {
    /// In the guest's own words. None for what it is set to.
    pub model: Option<String>,
    pub effort: Option<String>,
    pub trust: Trust,
    /// Gives numbers for new layers, none of them twice.
    pub next_layer: Arc<dyn Fn() -> LayerId + Send + Sync>,
    /// A folder of ours, outside the project, for pipes to the guest.
    pub corner: PathBuf,
    pub patience: Patience,
}

/// Passes on what the user says while the guest works.
#[derive(Clone, Debug)]
pub struct Steering(mpsc::UnboundedSender<String>);

impl Steering {
    pub fn say(&self, text: impl Into<String>) {
        let _ = self.0.send(text.into());
    }
}

pub struct Guest {
    den: Arc<dyn Den>,
    found: Found,
    options: Options,
    room: Option<Room>,
    steer: mpsc::UnboundedSender<String>,
    steers: mpsc::UnboundedReceiver<String>,
    /// Makes the names of calls differ from those of other guests.
    tag: String,
    calls: u32,
    /// Locked files that turned up, and files that could not be read, which the user has been told of.
    told: HashSet<PathBuf>,
}

/// The running program.
struct Room {
    wire: Wire,
    desk: Option<Wire>,
    talk: Box<dyn Talk>,
    /// What came before it was asked anything.
    aside: Vec<serde_json::Value>,
    /// The layers it stands on, with those it has made.
    chain: Vec<LayerId>,
    /// Where its conversation ended last. None as long as it is new.
    mark: Option<Mark>,
    /// False from the start of a turn to its end. A turn that was dropped half way leaves it so.
    clean: bool,
    knows: bool,
    lodging: Box<dyn Lodging>,
    /// Folders of ours that go with the room.
    _dirs: Vec<tempfile::TempDir>,
}

/// What belongs to the next step.
struct Scribe {
    text: String,
    calls: Vec<Open>,
    usage: Usage,
    since: Instant,
    /// Files the guest edited itself.
    edits: HashSet<String>,
}

struct Open {
    theirs: String,
    call: ToolCall,
    result: Option<(bool, String)>,
}

impl Scribe {
    fn new() -> Self {
        Scribe {
            text: String::new(),
            calls: vec![],
            usage: Usage::default(),
            since: Instant::now(),
            edits: HashSet::new(),
        }
    }

    fn is_empty(&self) -> bool {
        self.calls.is_empty() && self.text.trim().is_empty()
    }

    fn settled(&self) -> bool {
        !self.calls.is_empty() && self.calls.iter().all(|c| c.result.is_some())
    }
}

/// A question the user sees.
struct Pending {
    withdrawn: CancellationToken,
    /// What it is about, to recognise it when it is asked again.
    same: Same,
    /// Others that ask exactly the same.
    also: Vec<String>,
}

type Same = (Option<String>, String, String);

struct Turn<'a> {
    room: &'a mut Room,
    out: &'a mpsc::Sender<News>,
    options: &'a Options,
    project: &'a Path,
    name: &'a str,
    tag: &'a str,
    calls: &'a mut u32,
    told: &'a mut HashSet<PathBuf>,
    scribe: Scribe,
    pending: HashMap<String, Pending>,
    answered: Vec<(Same, Answer)>,
    replies: mpsc::UnboundedSender<(String, Answer)>,
    /// Whether anything was said or done. If not, the turn can be tried once more in another way.
    began: bool,
    cost: Option<Cost>,
    cancelling: bool,
    /// Whether the user knows that a message was too large.
    told_size: bool,
}

/// Why the turn is over.
enum Ended {
    Over(Over),
    /// The program is of no use any more.
    Lost(Trouble),
}

impl Guest {
    /// Nothing is started before there is work.
    pub fn new(den: Arc<dyn Den>, found: Found, options: Options) -> Guest {
        let (steer, steers) = mpsc::unbounded_channel();
        Guest {
            den,
            found,
            options,
            room: None,
            steer,
            steers,
            tag: unique()[..6].into(),
            calls: 0,
            told: HashSet::new(),
        }
    }

    pub fn name(&self) -> &str {
        &self.found.program.name
    }

    pub fn found(&self) -> &Found {
        &self.found
    }

    pub fn steering(&self) -> Steering {
        Steering(self.steer.clone())
    }

    /// Whether the program runs.
    pub fn is_running(&self) -> bool {
        self.room.is_some()
    }

    /// End the program, if it runs. The next work starts it again where it was.
    pub async fn rest(&mut self) {
        if let Some(room) = self.room.take() {
            room.lodging.stop().await;
        }
    }

    /// Answer one prompt. What happens comes out of `out` as it happens; all file changes are in the steps among it,
    /// also when this fails. Stops soon after `cancel`, and when nobody reads `out` any more.
    pub async fn work(
        &mut self,
        work: &Work,
        out: &mpsc::Sender<News>,
        cancel: &CancellationToken,
    ) -> Result<End, Trouble> {
        while let Ok(late) = self.steers.try_recv() {
            let _ = out.send(News::Unheard(late)).await;
        }
        let files = read_files(work).await?;
        if !self.can_go_on(work) {
            self.rest().await;
        }
        if self.room.is_none() {
            let start = self.start(work);
            let room = self.open(&work.chain, start, cancel).await?;
            if work.mark.is_some() && !room.knows {
                self.note_recap(out).await;
            }
            self.room = Some(room);
        }
        let mut result = self.turn(work, &files, out, cancel).await;
        if let Err((_, true)) = &result
            && !cancel.is_cancelled()
        {
            // It could not open the old conversation. Then it gets a new one, and is told of the old.
            self.rest().await;
            self.note_recap(out).await;
            self.room = Some(self.open(&work.chain, Start::New, cancel).await?);
            result = self.turn(work, &files, out, cancel).await;
        }
        for path in self.found.turned_up() {
            if self.told.insert(path.clone()) {
                let note = format!(
                    "{} has made {} on your computer. Programs may run or follow what it says also outside Rewind, so \
                     look at it.",
                    self.name(),
                    path.display()
                );
                let _ = out.send(News::Note(note)).await;
            }
        }
        if result.is_err() || !self.room.as_ref().is_some_and(|r| r.clean) {
            self.rest().await;
        }
        result.map_err(|e| e.0)
    }

    async fn note_recap(&self, out: &mpsc::Sender<News>) {
        let note = format!(
            "{} cannot go on from this point in its own memory, so Rewind tells it in words what was said until here.",
            self.name()
        );
        let _ = out.send(News::Note(note)).await;
    }

    fn can_go_on(&mut self, work: &Work) -> bool {
        let Some(room) = &mut self.room else {
            return false;
        };
        // What it said since shows whether it is still there.
        while let Some(line) = room.wire.waiting() {
            if let Line::Message(message) = line
                && room.aside.len() < 1000
            {
                room.aside.push(message);
            }
        }
        let same = match (&work.mark, &room.mark) {
            (Some((mark, Place::End)), Some(ours)) => {
                (&mark.session, &mark.turn) == (&ours.session, &ours.turn)
            }
            _ => false,
        };
        room.clean && !room.wire.has_ended() && same && room.chain == work.chain
    }

    fn start(&self, work: &Work) -> Start {
        let Some((mark, place)) = &work.mark else {
            return Start::New;
        };
        let session = mark.session.clone();
        match place {
            Place::End => Start::Resume { session },
            // From the middle of a turn no copy can be made.
            _ if !mark.whole => Start::New,
            Place::Shared => Start::Fork {
                session,
                until: mark.turn.clone(),
            },
            Place::Earlier if mark.turn.is_some() => Start::Fork {
                session,
                until: mark.turn.clone(),
            },
            Place::Earlier => Start::New,
        }
    }

    async fn open(
        &self,
        chain: &[LayerId],
        start: Start,
        cancel: &CancellationToken,
    ) -> Result<Room, Trouble> {
        let setup = Setup {
            found: self.found.clone(),
            project: self.den.project().into(),
            start,
            model: self.options.model.clone(),
            effort: self.options.effort.clone(),
            free: self.options.trust == Trust::Everything,
        };
        let mut talk: Box<dyn Talk> = match self.found.program.speaks {
            Speaks::Acp => Box::new(Acp::new(setup)),
            Speaks::Claude => Box::new(Claude::new(setup)),
            Speaks::Codex => Box::new(Codex::new(setup)),
        };
        let ours = |e: anyhow::Error| Trouble::Ours(format!("{} cannot start: {e:#}", self.name()));
        if let Some(why) = &self.found.blocked {
            return Err(Trouble::Ours(format!(
                "{} was not started. {why}",
                self.name()
            )));
        }
        let stay = self
            .found
            .stay(self.den.project(), &self.options.corner, talk.args());
        let (mut stay, copies) = stay.map_err(ours)?;
        let (mut desk, mut dirs) = (None, vec![copies]);
        if self.found.program.speaks == Speaks::Claude {
            let (wire, dir) = self.make_desk(&mut stay).map_err(ours)?;
            desk = Some(wire);
            dirs.push(dir);
        }
        let mut lodging = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Trouble::Cancelled),
            opened = self.den.open(chain, stay) => opened.map_err(ours)?,
        };
        let taken = lodging.pipes().context("the sandbox has no pipes");
        let mut wire = Wire::new(taken.map_err(ours)?);
        let mut calls = Calls {
            wire: &mut wire,
            name: self.name(),
            until: tokio::time::Instant::now() + self.options.patience.start,
            cancel,
            aside: vec![],
            next: 1,
        };
        let begun = talk.begin(&mut calls).await;
        let aside = std::mem::take(&mut calls.aside);
        let knows = match begun {
            Ok(knows) => knows,
            Err(trouble) => {
                let trouble = match trouble {
                    Trouble::Gone(_) => gone(self.name(), &lodging.why(), &wire),
                    other => other,
                };
                lodging.stop().await;
                return Err(trouble);
            }
        };
        Ok(Room {
            wire,
            desk,
            talk,
            aside,
            chain: chain.into(),
            mark: None,
            clean: true,
            knows,
            lodging,
            _dirs: dirs,
        })
    }

    /// Two named pipes that the guest sees, too, and what tells it to use them.
    fn make_desk(&self, stay: &mut Stay) -> Result<(Wire, tempfile::TempDir)> {
        let base = &self.options.corner;
        std::fs::create_dir_all(base)
            .with_context(|| format!("cannot create {}", base.display()))?;
        let dir = tempfile::Builder::new().prefix("guest-").tempdir_in(base)?;
        let at = dir.path().canonicalize()?;
        let (to_it, from_it) = (at.join("to"), at.join("from"));
        let mut ends = vec![];
        for path in [&to_it, &from_it] {
            mknodat(CWD, path, FileType::Fifo, Mode::RUSR | Mode::WUSR, 0)
                .with_context(|| format!("cannot create {}", path.display()))?;
            // Open for both, so that neither side has to wait for the other to be there.
            ends.push(rustix::fs::open(
                path,
                rustix::fs::OFlags::RDWR
                    | rustix::fs::OFlags::NONBLOCK
                    | rustix::fs::OFlags::CLOEXEC,
                Mode::empty(),
            )?);
        }
        let config = claude::server(&to_it, &from_it).to_string();
        stay.command.extend(["--mcp-config".into(), config]);
        stay.own.push(at);
        let (from, to) = (ends.pop(), ends.pop());
        let (Some(from), Some(to)) = (from, to) else {
            anyhow::bail!("the pipes are gone")
        };
        let wire = Wire::new(Pipes {
            stdin: Box::new(pipe::Sender::from_owned_fd(to)?),
            stdout: Box::new(pipe::Receiver::from_owned_fd(from)?),
            stderr: Box::new(tokio::io::empty()),
        });
        Ok((wire, dir))
    }

    /// The flag with an error says that nothing has happened yet and another start could help.
    async fn turn(
        &mut self,
        work: &Work,
        files: &[Attached],
        out: &mpsc::Sender<News>,
        cancel: &CancellationToken,
    ) -> Result<End, (Trouble, bool)> {
        let Some(room) = &mut self.room else {
            return Err((Trouble::Ours("internal error: no guest".into()), false));
        };
        let old = room.knows && room.mark.is_none();
        let text = work.text(room.knows || room.mark.is_some());
        room.clean = false;
        let hold = room.lodging.hold().await;
        let (replies, answers) = mpsc::unbounded_channel();
        let mut turn = Turn {
            room,
            out,
            options: &self.options,
            project: self.den.project(),
            name: &self.found.program.name,
            tag: &self.tag,
            calls: &mut self.calls,
            told: &mut self.told,
            scribe: Scribe::new(),
            pending: HashMap::new(),
            answered: vec![],
            replies,
            began: false,
            cost: None,
            cancelling: false,
            told_size: false,
        };
        let ended = turn
            .run(&text, files, answers, &mut self.steers, cancel)
            .await;
        turn.withdraw_all();
        let done = matches!(ended, Ended::Over(Over::Done | Over::Unfinished(_)));
        // It no longer has the conversation it was to go on with. Claude Code says so, or just ends.
        let forgot = match &ended {
            Ended::Lost(Trouble::Gone(_)) => true,
            Ended::Over(Over::Failed(Trouble::Failed(why))) => {
                why.contains("onversation") && why.contains("found")
            }
            _ => false,
        };
        let retry = old && forgot && !turn.began && !turn.cancelling;
        let lost = matches!(ended, Ended::Lost(_));
        let usage = match turn.last_step(done, lost).await {
            Ok(usage) => usage,
            Err(e) => return Err((e, false)),
        };
        let (cost, cancelling) = (turn.cost.take(), turn.cancelling);
        drop(hold);
        let end = |stop| End { stop, usage, cost };
        room.mark = room.talk.mark(done);
        room.clean = !lost;
        match ended {
            _ if cancelling => Ok(end(Stop::Cancelled)),
            Ended::Over(Over::Done) => Ok(end(Stop::Done)),
            Ended::Over(Over::Cancelled) => Ok(end(Stop::Cancelled)),
            Ended::Over(Over::Unfinished(why)) => Ok(end(Stop::Unfinished(why))),
            Ended::Over(Over::Failed(why)) | Ended::Lost(why) => Err((why, retry)),
        }
    }
}

async fn read_files(work: &Work) -> Result<Vec<Attached>, Trouble> {
    let files = work.files.clone();
    let read = move || -> Result<Vec<Attached>, Trouble> {
        let all = files.iter().map(|f| {
            Attached::read(f).map_err(|e| Trouble::Ours(format!("cannot read {}: {e}", f.name)))
        });
        all.collect()
    };
    let read = tokio::task::spawn_blocking(read).await;
    read.unwrap_or_else(|e| Err(Trouble::Ours(e.to_string())))
}

impl Turn<'_> {
    async fn run(
        &mut self,
        text: &str,
        files: &[Attached],
        mut answers: mpsc::UnboundedReceiver<(String, Answer)>,
        steers: &mut mpsc::UnboundedReceiver<String>,
        cancel: &CancellationToken,
    ) -> Ended {
        for message in std::mem::take(&mut self.room.aside) {
            let heard = self.room.talk.hear(message);
            // The end of something from before is not the end of this.
            let heard = heard.into_iter().filter(|h| !matches!(h, Heard::Over(_)));
            if let Some(end) = self.take(heard.collect()).await {
                return end;
            }
        }
        let heard = self.room.talk.prompt(text, files);
        if let Some(end) = self.take(heard).await {
            return end;
        }
        let patience = self.options.patience;
        let mut last = Instant::now();
        let mut told = false;
        let mut stop_at: Option<Instant> = None;
        loop {
            let up = self.room.talk.is_up();
            let held = self.room.talk.holds_back();
            // Nobody but the user is slow while a question is open.
            let limit = match (stop_at, up) {
                (Some(at), _) => Some(at),
                _ if held => Some(last + HOLD),
                (None, false) => Some(last + patience.start),
                (None, true) if !told && self.pending.is_empty() => Some(last + patience.quiet),
                _ => None,
            };
            let clock = async {
                match limit {
                    Some(at) => sleep_until(at.into()).await,
                    None => std::future::pending().await,
                }
            };
            let room = &mut *self.room;
            let desk = async {
                match &mut room.desk {
                    Some(desk) => desk.next().await,
                    None => std::future::pending().await,
                }
            };
            let heard = tokio::select! {
                biased;
                _ = cancel.cancelled(), if stop_at.is_none() => {
                    stop_at = Some(Instant::now() + patience.stop);
                    self.stop()
                }
                _ = self.out.closed(), if stop_at.is_none() => {
                    stop_at = Some(Instant::now() + patience.stop);
                    self.stop()
                }
                Some((key, answer)) = answers.recv() => {
                    last = Instant::now();
                    self.reply(&key, answer)
                }
                Some(text) = steers.recv(), if stop_at.is_none() => room.talk.steer(&text),
                line = room.wire.next() => match line {
                    Line::Message(message) => {
                        (last, told) = (Instant::now(), false);
                        self.room.talk.hear(message)
                    }
                    Line::Garbage => continue,
                    Line::TooLong(size) => {
                        last = Instant::now();
                        self.too_long(size).await;
                        continue;
                    }
                    Line::End => {
                        // The sandbox may need a moment to know why.
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        let why = self.room.lodging.why();
                        return Ended::Lost(gone(self.name, &why, &self.room.wire));
                    }
                },
                line = desk => match line {
                    Line::Message(message) => {
                        last = Instant::now();
                        self.room.talk.desk(message)
                    }
                    Line::TooLong(size) => {
                        self.too_long(size).await;
                        continue;
                    }
                    _ => {
                        self.room.desk = None;
                        continue;
                    }
                },
                _ = clock => {
                    if stop_at.is_some() {
                        let why = format!("{} did not stop, so it was ended.", self.name);
                        return Ended::Lost(Trouble::Silent(why));
                    }
                    if held {
                        let heard = self.room.talk.let_go();
                        if let Some(end) = self.take(heard).await {
                            return end;
                        }
                        continue;
                    }
                    if !up {
                        return Ended::Lost(silent(self.name, &self.room.wire, "the first prompt"));
                    }
                    told = true;
                    let seconds = patience.quiet.as_secs();
                    self.tell(News::Quiet { seconds }).await;
                    continue;
                }
            };
            if let Some(end) = self.take(heard).await {
                return end;
            }
        }
    }

    async fn too_long(&mut self, size: usize) {
        if std::mem::replace(&mut self.told_size, true) {
            return;
        }
        let note = format!(
            "A message of {} MB from {} was left out, as it is too large. Something it said or did may be missing here; \
             the files are not affected.",
            size.div_ceil(1 << 20),
            self.name
        );
        self.tell(News::Note(note)).await;
    }

    async fn tell(&self, news: News) {
        // When nobody listens any more, `run` notices.
        let _ = self.out.send(news).await;
    }

    /// Turn all questions down and ask the guest to stop.
    fn stop(&mut self) -> Vec<Heard> {
        self.cancelling = true;
        let mut out = vec![];
        for (key, pending) in std::mem::take(&mut self.pending) {
            pending.withdrawn.cancel();
            for key in pending.also.iter().chain([&key]) {
                out.extend(self.room.talk.drop_question(key));
            }
        }
        out.extend(self.room.talk.cancel());
        out
    }

    fn withdraw_all(&mut self) {
        for (_, pending) in self.pending.drain() {
            pending.withdrawn.cancel();
        }
    }

    fn reply(&mut self, key: &str, answer: Answer) -> Vec<Heard> {
        // An answer to a question that was withdrawn.
        let Some(pending) = self.pending.remove(key) else {
            return vec![];
        };
        let mut out = vec![];
        for key in [key.to_string()].iter().chain(&pending.also) {
            out.extend(self.room.talk.answer(key, answer.clone()));
        }
        self.answered.push((pending.same, answer));
        out
    }

    /// Some when the turn is over.
    async fn take(&mut self, heard: Vec<Heard>) -> Option<Ended> {
        let mut todo: std::collections::VecDeque<Heard> = heard.into();
        while let Some(heard) = todo.pop_front() {
            match heard {
                Heard::Send(message) => {
                    if !self.room.wire.send(&message).await {
                        // It may still say why.
                        let last = timeout(Duration::from_secs(1), self.drain()).await;
                        let why = self.room.lodging.why();
                        return Some(Ended::Lost(match last {
                            Ok(()) => gone(self.name, &why, &self.room.wire),
                            Err(_) => silent(self.name, &self.room.wire, "anything it is told"),
                        }));
                    }
                }
                Heard::Tell(message) => {
                    if let Some(desk) = &self.room.desk {
                        desk.send(&message).await;
                    }
                }
                Heard::Text(text) => {
                    self.began |= !text.is_empty();
                    self.scribe.text.push_str(&text);
                    self.tell(News::Text(text)).await;
                }
                Heard::Break => {
                    let text = &mut self.scribe.text;
                    if !text.trim().is_empty() && !text.ends_with("\n\n") {
                        let gap = if text.ends_with('\n') { "\n" } else { "\n\n" };
                        text.push_str(gap);
                        self.tell(News::Text(gap.into())).await;
                    }
                }
                Heard::Thinking(text) => {
                    self.began = true;
                    self.tell(News::Thinking(text)).await;
                }
                Heard::Call { call, edits } => self.call(call, edits).await,
                Heard::Output { id, text } => {
                    let open = self.scribe.calls.iter().find(|c| c.theirs == id);
                    if let Some(open) = open.filter(|c| c.result.is_none()) {
                        let call_id = open.call.id.clone();
                        self.tell(News::ToolOutput { call_id, text }).await;
                    }
                }
                Heard::Done { id, ok, output } => {
                    if let Err(e) = self.done(&id, ok, output).await {
                        return Some(Ended::Lost(e));
                    }
                }
                Heard::Todos(items) => self.tell(News::Todos(items)).await,
                Heard::Ask(wanted) => todo.extend(self.ask(wanted).await),
                Heard::Unask(key) => {
                    if let Some(pending) = self.pending.remove(&key) {
                        pending.withdrawn.cancel();
                    }
                }
                Heard::Context { used, limit } => self.tell(News::Context { used, limit }).await,
                Heard::Usage(usage) => self.scribe.usage += usage,
                Heard::Cost(cost) => self.cost = Some(cost),
                Heard::Wait { seconds, reason } => self.tell(News::Wait { seconds, reason }).await,
                Heard::Note(text) => self.tell(News::Note(text)).await,
                Heard::Unheard(text) => self.tell(News::Unheard(text)).await,
                Heard::Over(over) => return Some(Ended::Over(over)),
            }
        }
        None
    }

    async fn drain(&mut self) {
        while self.room.wire.next().await != Line::End {}
    }

    async fn call(&mut self, mut call: ToolCall, edits: Vec<String>) {
        self.began = true;
        self.scribe.edits.extend(edits);
        if let Some(open) = self.scribe.calls.iter_mut().find(|c| c.theirs == call.id) {
            // It knows better now what it does. The list on the screen shows the first, the step the last.
            (open.call.name, open.call.args) = (call.name, call.args);
            return;
        }
        *self.calls += 1;
        let ours = format!("guest_{}_{}", self.tag, self.calls);
        let theirs = std::mem::replace(&mut call.id, ours);
        self.scribe.calls.push(Open {
            theirs,
            call: call.clone(),
            result: None,
        });
        self.tell(News::ToolStarted(call)).await;
    }

    async fn done(&mut self, id: &str, ok: bool, output: String) -> Result<(), Trouble> {
        if !self.scribe.calls.iter().any(|c| c.theirs == id) {
            // The end of a call of an earlier step, once more, or of one it never told us of.
            return Ok(());
        }
        let output = cut(&output, MAX_OUTPUT);
        for open in self.scribe.calls.iter_mut().filter(|c| c.theirs == id) {
            if open.result.is_some() {
                return Ok(());
            }
            open.result = Some((ok, output.clone()));
            let call_id = open.call.id.clone();
            let news = News::ToolEnded {
                call_id,
                ok,
                output: output.clone(),
            };
            let _ = self.out.send(news).await;
        }
        // At once: what the guest does next belongs to the next step.
        if self.scribe.settled() {
            self.step(false).await?;
        }
        Ok(())
    }

    /// What can be answered without the user.
    async fn ask(&mut self, wanted: Wanted) -> Vec<Heard> {
        let question = wanted.kind == Some(Kind::Question);
        let trust = self.options.trust;
        let free =
            trust == Trust::Everything || trust == Trust::Files && harmless(&wanted, self.project);
        if self.cancelling {
            return self.room.talk.drop_question(&wanted.key);
        }
        if free && !question {
            return self.room.talk.answer(&wanted.key, Answer::Yes);
        }
        let ours = wanted.call.as_ref().and_then(|theirs| {
            let open = self.scribe.calls.iter().find(|c| c.theirs == *theirs)?;
            Some(open.call.id.clone())
        });
        let same = (
            wanted.call.clone(),
            wanted.question.clone(),
            wanted.detail.clone(),
        );
        // Some ask twice for one and the same call. The user need not.
        if wanted.call.is_some() && !question {
            if let Some((_, answer)) = self.answered.iter().find(|a| a.0 == same) {
                let answer = answer.clone();
                return self.room.talk.answer(&wanted.key, answer);
            }
            if let Some(first) = self.pending.values_mut().find(|p| p.same == same) {
                first.also.push(wanted.key);
                return vec![];
            }
        }
        let withdrawn = CancellationToken::new();
        let pending = Pending {
            withdrawn: withdrawn.clone(),
            same,
            also: vec![],
        };
        self.pending.insert(wanted.key.clone(), pending);
        let ask = Ask {
            kind: wanted.kind.unwrap_or(Kind::Other),
            question: wanted.question,
            detail: wanted.detail,
            call_id: ours,
            always: wanted.always,
            choices: wanted.choices,
            several: wanted.several,
            typed: wanted.typed,
            reply: Reply {
                to: Some(self.replies.clone()),
                key: wanted.key,
            },
            withdrawn,
        };
        self.tell(News::Ask(ask)).await;
        vec![]
    }

    /// Saves what was said and done since the last step, with the files.
    async fn step(&mut self, whole: bool) -> Result<(), Trouble> {
        let mut scribe = std::mem::replace(&mut self.scribe, Scribe::new());
        let layer = (self.options.next_layer)();
        let kept = self.room.lodging.keep(layer).await;
        let (kept, failed) = match kept {
            Ok(kept) => (kept, None),
            Err(e) => (None, Some(e)),
        };
        let unread = self.room.lodging.unread();
        if scribe.is_empty() {
            if kept.is_none() && failed.is_none() {
                self.scribe.usage = scribe.usage;
                self.tell_missed(unread).await;
                return Ok(());
            }
            if kept.is_some() {
                scribe.text = "[Files changed in the background.]".into();
            }
        }
        let (layer, changes, mut missed) = match kept {
            Some(kept) => (Some(layer), kept.changes, kept.missed),
            None => (None, vec![], vec![]),
        };
        self.room.chain.extend(layer);
        if !scribe.is_empty() {
            let mark = self.room.talk.mark(whole);
            let calls = scribe.calls.iter().map(|c| c.call.clone()).collect();
            let mut messages = vec![Message::Assistant {
                text: scribe.text.trim().into(),
                calls,
                opaque: mark.map(|m| m.opaque()),
            }];
            for open in scribe.calls {
                let (ok, output) = open.result.unwrap_or_else(|| {
                    let why = match self.cancelling {
                        true => "[Stopped by the user before it was done.]",
                        false => "[The guest ended before this was done.]",
                    };
                    (false, why.into())
                });
                messages.push(Message::Tool {
                    call_id: open.call.id,
                    output,
                    ok,
                });
            }
            let edits: HashSet<String> = scribe
                .edits
                .iter()
                .map(|e| short(e, self.project))
                .collect();
            let changes = changes.into_iter().map(|c| Change {
                by_shell: c.path.to_str().is_none_or(|p| !edits.contains(p)),
                ..c
            });
            let draft = Draft {
                messages,
                layer,
                changes: changes.collect(),
                usage: scribe.usage,
                took_ms: scribe.since.elapsed().as_millis() as u64,
            };
            self.tell(News::Step(draft)).await;
        }
        missed.extend(unread);
        self.tell_missed(missed).await;
        match failed {
            Some(e) => Err(Trouble::Ours(format!(
                "The files {} changed cannot be saved: {e:#}",
                self.name
            ))),
            None => Ok(()),
        }
    }

    async fn tell_missed(&mut self, mut missed: Vec<PathBuf>) {
        missed.retain(|p| self.told.insert(p.clone()));
        if missed.iter().any(|p| p.as_os_str().is_empty()) {
            let note = format!(
                "{} has taken away the right to read the project's folder in its sandbox. What it changed since the last \
                 step is in no step. Your own folder is as it was.",
                self.name
            );
            self.tell(News::Note(note)).await;
            missed.retain(|p| !p.as_os_str().is_empty());
        }
        if missed.is_empty() {
            return;
        }
        let some: Vec<String> = missed
            .iter()
            .take(5)
            .map(|p| p.display().to_string())
            .collect();
        self.tell(News::Note(format!(
            "These files of {} could not be read and are missing from the step: {}{}",
            self.name,
            some.join(", "),
            if missed.len() > 5 { " and more" } else { "" }
        )))
        .await;
    }

    /// Whatever is left when the turn is over. Gives what was used and is in no step.
    async fn last_step(&mut self, done: bool, lost: bool) -> Result<Usage, Trouble> {
        for open in &self.scribe.calls {
            if open.result.is_none() {
                let news = News::ToolEnded {
                    call_id: open.call.id.clone(),
                    ok: false,
                    output: String::new(),
                };
                self.tell(news).await;
            }
        }
        let result = self.step(done).await;
        // A program that is gone or stuck has more to say for itself than that its files cannot be had.
        if !lost {
            result?;
        }
        Ok(std::mem::take(&mut self.scribe.usage))
    }
}
