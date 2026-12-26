//! One tool for one part of the project: where its sandbox is in the tree, and what has been said already.
//!
//! What a tool found at a step is compared with the last step on the way there that is known. If there is none, the
//! files from before the change are shown first, and the change only when everything about them has been said. So a
//! problem that was there before is never blamed on the change, however long the tool takes to start.

use crate::{
    Options, State,
    checker::{Checker, looped},
    client::{Client, last_words},
    news::{fresh, tidy},
    table::{Kind, Tool},
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use rw_core::{CancellationToken, Diagnostic, LayerId, Severity};
use rw_layers::{Layers, Moved, Service};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::{sync::oneshot, time::Instant};

/// How many steps are remembered. Beyond that the files before a change are looked at anew.
const MAX_KNOWN: usize = 64;
/// A server that keeps ending is left alone after so many times.
const MAX_DEATHS: u32 = 3;

/// Where projects keep their own tools.
pub const BINS: [&str; 3] = ["node_modules/.bin", ".venv/bin", "venv/bin"];

/// Files as seen from a layer, or those of the untouched project.
type Place = Option<LayerId>;

pub struct Work {
    /// The first that works is used.
    tools: Vec<Tool>,
    pub language: String,
    pub root: PathBuf,
    view: Mutex<View>,
    inner: tokio::sync::Mutex<Inner>,
    /// Nothing starts any more.
    closed: CancellationToken,
}

/// What can be seen without waiting for `inner`.
#[derive(Default)]
struct View {
    name: String,
    state: Option<State>,
    note: String,
    /// Those that did not work, with the reason.
    failed: Vec<(String, String)>,
    /// To ask it whether it is busy.
    busy: Option<std::sync::Arc<Running>>,
    used: Option<std::time::Instant>,
}

#[derive(Default)]
pub struct Inner {
    /// Which of the tools is in use.
    index: usize,
    running: Option<std::sync::Arc<Running>>,
    deaths: u32,
    known: BTreeMap<Place, Known>,
    /// To open again in a new server.
    reopen: Vec<PathBuf>,
    /// An open layer that changed too much. A new sandbox can only begin at a committed one.
    huge: Option<LayerId>,
}

struct Running {
    service: Service,
    kind: Talk,
    tool: Tool,
    at: Mutex<Place>,
}

enum Talk {
    Server(Client),
    Checker(Checker),
}

/// What has been told, or was there from the start, at one place.
#[derive(Clone, Default)]
struct Known {
    items: Vec<Diagnostic>,
    /// Whether `items` has what a tool says about files that are not open.
    all: bool,
    files: BTreeSet<PathBuf>,
    /// The place from which on changes count, when it has not been looked at to the end.
    begun: Option<Place>,
}

/// One tool's part of a report.
#[derive(Default)]
pub struct Part {
    pub items: Vec<Diagnostic>,
    pub complete: bool,
    pub note: String,
    /// The tool, if it has looked at the files as they are now.
    pub by: Option<String>,
}

impl Part {
    fn note(text: impl Into<String>) -> Part {
        Part {
            note: text.into(),
            ..Part::default()
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Work {
    pub fn new(language: &str, root: PathBuf, tools: Vec<Tool>) -> Work {
        Work {
            tools,
            language: language.into(),
            root,
            view: Mutex::default(),
            inner: tokio::sync::Mutex::default(),
            closed: CancellationToken::new(),
        }
    }

    pub fn cares(&self, path: &Path) -> bool {
        path.starts_with(&self.root) && self.tools.iter().any(|t| t.cares(path))
    }

    /// Name, state, note, and the tools that did not work.
    pub fn status(&self) -> (String, State, String, Vec<(String, String)>) {
        let view = lock(&self.view);
        let busy = view.busy.as_ref().is_some_and(|r| r.is_busy());
        let state = match view.state {
            Some(State::Ready) if busy => State::Working,
            other => other.unwrap_or(State::Starting),
        };
        (
            view.name.clone(),
            state,
            view.note.clone(),
            view.failed.clone(),
        )
    }

    pub fn is_running(&self) -> bool {
        lock(&self.view).busy.is_some()
    }

    pub fn last_used(&self) -> Option<std::time::Instant> {
        lock(&self.view).used
    }

    fn say(&self, name: &str, state: State, note: &str) {
        let mut view = lock(&self.view);
        (view.name, view.state, view.note) = (name.into(), Some(state), note.into());
    }

    /// End it. It starts again when it is needed.
    pub async fn stop(&self, note: &str) {
        let mut inner = self.inner.lock().await;
        if let Some(running) = inner.leave(self) {
            running.service.stop().await;
            let name = lock(&self.view).name.clone();
            self.say(&name, State::Stopped, note);
        }
    }

    /// End it for good.
    pub async fn end(&self) {
        self.closed.cancel();
        let mut inner = self.inner.lock().await;
        if let Some(running) = inner.leave(self) {
            running.service.stop().await;
        }
    }

    /// Start it and open `paths`, so that it knows them before they change.
    pub async fn prepare(&self, cx: &Cx, place: Place, paths: &[PathBuf]) {
        let mut inner = self.inner.lock().await;
        // One that runs stays where it is, as an `after` may not be done with it.
        let runs = inner.running.as_ref().is_some_and(|r| !r.is_dead());
        if !runs && !matches!(inner.reach(self, cx, place, place).await, Ok(true)) {
            return;
        }
        if let Some(running) = inner.running.clone() {
            let at = *lock(&running.at);
            for path in paths {
                running.open(cx, at, path).await;
            }
            running.tick();
        }
        lock(&self.view).used = Some(std::time::Instant::now());
    }

    /// Whether a language server and not only a checker may be among its tools, as far as they were tried.
    pub fn may_answer(&self, failed: &[(String, String)]) -> bool {
        let left = self
            .tools
            .iter()
            .filter(|t| !failed.iter().any(|(name, _)| *name == t.name));
        left.take(1).any(|t| matches!(t.kind, Kind::Server(_)))
    }

    /// Has the server see the files as `layer` does, and lets `question` ask it something. `path` is open meanwhile.
    pub async fn ask<T>(
        &self,
        cx: &Cx,
        layer: LayerId,
        path: Option<&Path>,
        until: Instant,
        question: impl AsyncFnOnce(&Client) -> Result<T>,
    ) -> Result<T> {
        let mut inner = self.inner.lock().await;
        lock(&self.view).used = Some(std::time::Instant::now());
        let here = Some(layer);
        let (parents, committed) = cx.files.position(layer).await?;
        let start = if committed {
            here
        } else {
            parents.last().copied()
        };
        let there = inner.reach(self, cx, here, start).await?;
        let running = inner.running.clone().filter(|_| there);
        let Some(running) = running else {
            let (name, _, note, failed) = self.status();
            let why = failed
                .last()
                .map_or(note, |(name, why)| format!("{name}: {why}"));
            bail!(
                "no language server for {} works here ({name}, {why})",
                self.language
            )
        };
        let name = &running.tool.name;
        let Talk::Server(client) = &running.kind else {
            bail!(
                "no language server for {} works here, only {name}",
                self.language
            )
        };
        ensure!(
            client.ready(until).await,
            "{name} is still getting to know the project. Ask again later, and use `grep` meanwhile"
        );
        let opened = match path {
            Some(path) if !client.is_open(path) => {
                running.open(cx, here, path).await;
                Some(path)
            }
            _ => None,
        };
        let answer = question(client).await;
        // It would count as a file that the model works on.
        if let Some(path) = opened {
            client.close(path);
        }
        answer.with_context(|| format!("{name} gave no answer"))
    }

    /// `tell` may be closed by the time there is an answer. Then nothing counts as told.
    pub async fn after(
        &self,
        cx: &Cx,
        layer: LayerId,
        changed: &[PathBuf],
        until: Instant,
        mut tell: oneshot::Sender<Part>,
    ) {
        let mut inner = tokio::select! {
            inner = self.inner.lock() => inner,
            _ = tell.closed() => return,
        };
        lock(&self.view).used = Some(std::time::Instant::now());
        let part = match inner.after(self, cx, layer, changed, until).await {
            Ok((part, known)) => {
                // Only what arrives is remembered as told.
                if tell.send(part).is_ok()
                    && let Some(known) = known
                {
                    inner.remember(Some(layer), known);
                }
                return;
            }
            Err(e) => Part::note(format!("{}: {e:#}", self.language)),
        };
        let _ = tell.send(part);
    }
}

pub struct Cx {
    pub files: Layers,
    pub options: Options,
}

impl Inner {
    fn leave(&mut self, work: &Work) -> Option<std::sync::Arc<Running>> {
        lock(&work.view).busy = None;
        let running = self.running.take()?;
        self.reopen = running.open_files();
        Some(running)
    }

    fn remember(&mut self, place: Place, known: Known) {
        self.known.insert(place, known);
        while self.known.len() > MAX_KNOWN {
            // Layers count up, so the first is the oldest. The start of everything stays.
            let Some(oldest) = self.known.keys().copied().find(Option::is_some) else {
                break;
            };
            self.known.remove(&oldest);
        }
    }

    /// Have a tool running that sees the files at `place`. If one must be started it begins at `start`, a committed
    /// layer. False when that is not possible now.
    async fn reach(&mut self, work: &Work, cx: &Cx, place: Place, start: Place) -> Result<bool> {
        for _ in 0..2 {
            self.bury(work).await;
            if work.closed.is_cancelled()
                || self.running.is_none() && !self.start(work, cx, start).await?
            {
                return Ok(false);
            }
            let running = self.running.clone().context("nothing runs")?;
            match running.service.go(place).await {
                Ok(Some(moved)) => {
                    running.moved(&moved);
                    *lock(&running.at) = place;
                    return Ok(true);
                }
                // The next round finds out why.
                Err(_) if running.service.has_ended() => {}
                // Too much changed. A new one begins right there.
                Ok(None) | Err(_) => {
                    self.leave(work);
                    running.service.stop().await;
                }
            }
        }
        if let Some(layer) = place.filter(|_| place != start) {
            self.huge = Some(layer);
        }
        Ok(false)
    }

    /// If it has ended, find out why.
    async fn bury(&mut self, work: &Work) {
        let running = self.running.clone();
        let Some(running) = running.filter(|r| r.is_dead()) else {
            return;
        };
        self.leave(work);
        // It may only have closed its output so far.
        let ended = tokio::time::timeout(Duration::from_secs(1), running.service.ended()).await;
        let mut why = running.service.why();
        if ended.is_ok() && why.is_empty() {
            // It had to make way for an apply.
            return;
        }
        if let Talk::Server(client) = &running.kind {
            why = match why.is_empty() {
                true => client.dead().unwrap_or_default(),
                false => last_words(&client.stderr(), &why),
            };
        }
        running.service.stop().await;
        self.deaths += 1;
        if self.deaths >= MAX_DEATHS {
            let why = format!("it keeps ending: {why}");
            self.give_up(work, &running.tool.name, &why);
        }
    }

    fn give_up(&mut self, work: &Work, name: &str, why: &str) {
        lock(&work.view).failed.push((name.into(), why.into()));
        self.index += 1;
        self.deaths = 0;
        // Another tool has other words for the same problems.
        self.known.clear();
    }

    /// The first tool that works.
    async fn start(&mut self, work: &Work, cx: &Cx, place: Place) -> Result<bool> {
        while let Some(tool) = work.tools.get(self.index) {
            work.say(&tool.name, State::Starting, "");
            match self.launch(work, cx, tool, place).await {
                Ok(running) => {
                    let running = std::sync::Arc::new(running);
                    for path in std::mem::take(&mut self.reopen) {
                        running.open(cx, place, &path).await;
                    }
                    lock(&work.view).busy = Some(running.clone());
                    self.running = Some(running);
                    work.say(&tool.name, State::Ready, "");
                    return Ok(true);
                }
                Err(_) if work.closed.is_cancelled() => return Ok(false),
                Err(e) => self.give_up(work, &tool.name, &format!("{e:#}")),
            }
        }
        let note = "none of the tools for it works here";
        let name = lock(&work.view).name.clone();
        work.say(&name, State::Failed, note);
        Ok(false)
    }

    async fn launch(&self, work: &Work, cx: &Cx, tool: &Tool, place: Place) -> Result<Running> {
        let project = cx.files.project();
        let root = &work.root;
        let quote = |p: &Path| format!("'{}'", p.to_string_lossy().replace('\'', r"'\''"));
        let mut own = String::new();
        for dir in [root, &PathBuf::new()] {
            for bin in BINS {
                own += &format!("{}:", quote(&project.join(dir).join(bin)));
            }
        }
        let command = match &tool.kind {
            Kind::Server(_) => format!("exec {}", tool.command),
            Kind::Checker(format) => looped(&tool.command, *format),
        };
        let dir = quote(&project.join(root));
        let command = format!(
            "export PATH={own}\"$PATH\" CARGO_TERM_COLOR=never NO_COLOR=1\ncd {dir} || exit 1\n\
             command -v {program} >/dev/null || {{ echo {missing} >&2; exit 127; }}\n{command}",
            program = tool.program(),
            missing = "error: not found in the sandbox",
        );
        let mut service = cx.files.serve(place, &command, cx.options.limits()).await?;
        let kind = tokio::select! {
            kind = talk(&mut service, tool, project, root) => kind,
            _ = work.closed.cancelled() => Err(anyhow!("the session ends")),
        };
        let kind = match kind {
            Ok(kind) => kind,
            Err(e) => {
                service.stop().await;
                return Err(e);
            }
        };
        Ok(Running {
            service,
            kind,
            tool: tool.clone(),
            at: Mutex::new(place),
        })
    }

    async fn after(
        &mut self,
        work: &Work,
        cx: &Cx,
        layer: LayerId,
        changed: &[PathBuf],
        until: Instant,
    ) -> Result<(Part, Option<Known>)> {
        let not_yet = |note: &str| Ok((Part::note(note), None));
        let none = format!("no tool for {} works here", work.language);
        let here = Some(layer);
        let (parents, committed) = cx.files.position(layer).await?;
        if self.huge == here && !committed {
            return not_yet("too much changed at once; it is looked at when the step has ended");
        }
        self.huge = None;
        let parent = parents.last().copied();
        let above = || std::iter::once(None).chain(parents.iter().copied().map(Some));

        // The nearest place that is known. Everything since then counts as changed.
        let from = above()
            .chain([here])
            .rev()
            .find(|p| self.known.contains_key(p));
        let from = from.unwrap_or(parent);
        let mut known = self.known.get(&from).cloned().unwrap_or_default();
        let first = known
            .begun
            .unwrap_or(if from == here { parent } else { from });

        if self.running.as_ref().is_none_or(|r| r.is_dead()) {
            // It may take longer than there is time. Then it is ready for the next call.
            if !self.reach(work, cx, first, first).await? {
                return not_yet(&none);
            }
        }
        let mut running = self.running.clone().context("nothing runs")?;
        let tool = running.tool.clone();
        let mut mine: Vec<&PathBuf> = changed.iter().filter(|p| tool.id(p).is_some()).collect();
        mine.dedup();

        // What was there before the change.
        let mut unknown: BTreeSet<PathBuf> = BTreeSet::new();
        if tool.opens() {
            // Those that the model has only read may have problems of their own.
            unknown.extend(running.open_files());
            unknown.extend(mine.iter().map(|p| (*p).clone()));
            unknown.retain(|p| !known.files.contains(p));
        }
        let all = tool.whole() && !known.all;
        if all || !unknown.is_empty() {
            let at = *lock(&running.at);
            if all || !(at == here || above().any(|p| p == at)) {
                if !self.reach(work, cx, first, first).await? {
                    return not_yet(&none);
                }
                running = self.running.clone().context("nothing runs")?;
            }
            let mut opened = false;
            for path in &unknown {
                opened |= !mine.contains(&path) || running.open(cx, first, path).await;
            }
            if (all || opened) && !running.settle(until).await {
                known.begun = Some(first);
                self.remember(from, known);
                return Ok((running.unfinished(), None));
            }
            if all {
                known.items = tidy(running.problems(true));
            } else {
                let mut before = running.by_opening();
                before.retain(|d| unknown.contains(&d.path));
                known.items.extend(before);
                known.items = tidy(known.items);
            }
            known.files.extend(unknown);
            (known.all, known.begun) = (known.all || all, None);
            self.remember(from, known.clone());
        }

        // And what is there now.
        if !self
            .reach(work, cx, here, if committed { here } else { parent })
            .await?
        {
            return match self.huge {
                Some(_) => {
                    not_yet("too much changed at once; it is looked at when the step has ended")
                }
                None => not_yet(&none),
            };
        }
        running = self.running.clone().context("nothing runs")?;
        for path in &mine {
            running.open(cx, here, path).await;
        }
        let complete = running.settle(until).await;
        let found = tidy(running.problems(complete));
        let items = fresh(&found, &known.items);
        let mut part = if complete {
            Part {
                complete,
                by: Some(tool.name.clone()),
                ..Part::default()
            }
        } else {
            running.unfinished()
        };
        if let (true, Talk::Checker(checker)) = (complete, &running.kind) {
            let trouble = checker.trouble();
            if !trouble.is_empty() {
                // It has not looked at the files, so nothing is known about them.
                (part.complete, part.by) = (false, None);
                part.note = format!("{} could not check: {trouble}", tool.name);
                return Ok((part, None));
            }
        }
        part.items = tidy(items);
        let known = if complete {
            let mut items = found;
            if items.iter().any(|d| d.severity == Severity::Error) {
                // One error can keep a compiler from seeing the rest. What was known before it is not solved by that,
                // and not new when it is seen again.
                items.extend(fresh(&known.items, &items));
            }
            // Files that were closed meanwhile are not known any more.
            let open = running.open_files();
            Known {
                items,
                files: known
                    .files
                    .into_iter()
                    .chain(mine.into_iter().cloned())
                    .filter(|p| !tool.opens() || open.contains(p))
                    .collect(),
                ..known
            }
        } else {
            known.items.extend(part.items.iter().cloned());
            known.files.extend(mine.into_iter().cloned());
            known
        };
        Ok((part, Some(known)))
    }
}

async fn talk(service: &mut Service, tool: &Tool, project: &Path, root: &Path) -> Result<Talk> {
    Ok(match &tool.kind {
        Kind::Server(traits) => Talk::Server(Client::start(service, traits, project, root).await?),
        Kind::Checker(format) => {
            let checker = Checker::start(service, *format, project, root)?;
            // One that cannot run at all ends at once.
            let early = tokio::time::timeout(Duration::from_millis(200), service.ended());
            if early.await.is_ok() {
                bail!("{}", last_words("", &service.why()));
            }
            Talk::Checker(checker)
        }
    })
}

impl Running {
    fn is_dead(&self) -> bool {
        let dead = matches!(&self.kind, Talk::Server(c) if c.dead().is_some());
        dead || self.service.has_ended()
    }

    fn by_opening(&self) -> Vec<Diagnostic> {
        match &self.kind {
            Talk::Server(c) => c.by_opening(),
            Talk::Checker(c) => c.problems(),
        }
    }

    fn is_busy(&self) -> bool {
        match &self.kind {
            Talk::Server(c) => c.is_busy(),
            Talk::Checker(c) => c.is_busy(),
        }
    }

    fn moved(&self, moved: &[Moved]) {
        match &self.kind {
            Talk::Server(c) => c.moved(moved),
            Talk::Checker(c) if !moved.is_empty() => c.moved(),
            Talk::Checker(_) => {}
        }
    }

    /// Have it look at the file as it is at `place`. False when there is nothing to look at.
    async fn open(&self, cx: &Cx, place: Place, path: &Path) -> bool {
        let Some(id) = self.tool.id(path) else {
            return false;
        };
        let data = cx.files.peek(place, path).await.ok().flatten();
        let text = data
            .filter(|d| d.len() < 1 << 20)
            .and_then(|d| String::from_utf8(d).ok());
        let Some(text) = text else { return false };
        match &self.kind {
            Talk::Server(c) => c.show(path, id, &text),
            Talk::Checker(c) => c.show(path),
        }
        true
    }

    fn open_files(&self) -> Vec<PathBuf> {
        match &self.kind {
            Talk::Server(c) => c.open_files(),
            Talk::Checker(c) => c.open_files(),
        }
    }

    fn tick(&self) {
        if let Talk::Server(c) = &self.kind {
            c.tick();
        }
    }

    async fn settle(&self, until: Instant) -> bool {
        match &self.kind {
            Talk::Server(c) => c.settle(until).await,
            Talk::Checker(c) => {
                tokio::select! {
                    done = c.settle(until) => done,
                    _ = self.service.ended() => false,
                }
            }
        }
    }

    fn problems(&self, complete: bool) -> Vec<Diagnostic> {
        match &self.kind {
            Talk::Server(c) => c.problems(!complete),
            Talk::Checker(_) if !complete => vec![],
            Talk::Checker(c) => c.problems(),
        }
    }

    fn unfinished(&self) -> Part {
        Part::note(format!("{} is still working", self.tool.name))
    }
}
