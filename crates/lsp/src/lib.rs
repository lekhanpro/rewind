//! What language servers and checkers say about the files of a step.
//!
//! Only what is installed already is used; nothing is ever installed. Each server runs in a sandbox of its own, see
//! `rw_layers::Service`, without network, and what it writes is thrown away. Its files are moved from step to step, so
//! that one server per language is enough for the whole tree and all lanes of a race. Where there is no server that
//! works, a compiler or linter that prints problems takes its place.
//!
//! ```no_run
//! # async fn f(files: rw_layers::Layers, layer: u32) {
//! use rw_lsp::{Diagnostics, Options};
//! let checks = Diagnostics::new(files, Options::default());
//! // When the model reads a file:
//! checks.prepare(Some(layer), &["src/main.rs".into()]);
//! // When it has changed one, before its results go back:
//! let report = checks.after(layer, &["src/main.rs".into()], std::time::Duration::from_secs(3)).await;
//! if !report.items.is_empty() {
//!     println!("{}", report.text());
//! }
//! checks.shutdown().await;
//! # }
//! ```

mod ask;
mod checker;
mod client;
mod map;
mod news;
mod table;
#[cfg(test)]
mod tests;
mod work;

pub use table::{Format, Kind, Tool, Traits};

use rw_core::{Diagnostic, LayerId, Severity};
use rw_layers::{Layers, Limits};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{sync::oneshot, task::JoinSet, time::Instant};
use work::{Cx, Part, Work};

/// `Report::text` shows no more than this many problems.
const MAX_SHOWN: usize = 20;

#[derive(Clone, Debug)]
pub struct Options {
    /// More tools. They are preferred to the built-in ones of the same language.
    pub tools: Vec<Tool>,
    /// Names of tools or languages to leave alone, in any case. `*` is all of them.
    pub off: Vec<String>,
    /// Bytes of memory one server may use, with the compilers it starts. 0 means a third of what the machine has.
    pub memory: u64,
    /// How many may run at once. The one that was not used for the longest time makes way.
    pub at_most: usize,
    /// A server that is not used for so long is ended.
    pub idle: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            tools: vec![],
            off: vec![],
            memory: 0,
            at_most: 3,
            idle: Duration::from_secs(15 * 60),
        }
    }
}

impl Options {
    fn limits(&self) -> Limits {
        let usual = Limits::default();
        Limits {
            processes: 4096,
            memory: match self.memory {
                0 => (usual.memory / 9 * 4).max(2 << 30),
                n => n,
            },
            disk: 16 << 30,
        }
    }

    fn is_off(&self, tool: &Tool) -> bool {
        let named = |o: &&String| {
            o.eq_ignore_ascii_case(&tool.name) || o.eq_ignore_ascii_case(&tool.language)
        };
        self.off.iter().any(|o| o == "*" || named(&o))
    }
}

/// The answer of `after`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    /// Problems that were not there before the change and have not been reported on the way to this step. Errors first.
    pub items: Vec<Diagnostic>,
    /// False when something is still starting or working, or could not check. Then no items does not mean that the
    /// files are clean; what is found later comes with the next call on this layer or one above it.
    pub complete: bool,
    /// The tools that have looked at the files as they are now. When this is empty nobody has, perhaps because there
    /// is no tool for such files, and no items means nothing at all.
    pub checked: Vec<String>,
    /// What was not checked and why, one line for each. Empty when there is nothing to say.
    pub note: String,
}

impl Report {
    /// For the model.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for d in self.items.iter().take(MAX_SHOWN) {
            let kind = match d.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Hint => "hint",
            };
            let (path, message) = (d.path.display(), d.message.replace('\n', "\n    "));
            out += &format!("{path}:{}:{}: {kind}: {message}\n", d.line, d.column);
        }
        if self.items.len() > MAX_SHOWN {
            out += &format!("... and {} more\n", self.items.len() - MAX_SHOWN);
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Starting,
    Working,
    Ready,
    /// It made way for something, and starts again when it is needed.
    Stopped,
    /// It will not be tried again in this session; `note` says why.
    Failed,
    /// Nothing that knows the language is installed; `note` says what would be used.
    Missing,
}

/// One server or checker, for the interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub language: String,
    pub name: String,
    pub state: State,
    pub note: String,
}

/// Cheap to clone; all clones share the servers.
#[derive(Clone)]
pub struct Diagnostics {
    shared: Arc<Shared>,
}

struct Shared {
    cx: Cx,
    tools: Vec<Tool>,
    works: Mutex<Vec<Arc<Work>>>,
    /// Languages that no installed tool knows, with the tools that would.
    missing: Mutex<BTreeMap<String, String>>,
    closed: AtomicBool,
    ticking: AtomicBool,
    scanner: map::Scanner,
    /// The languages of the project that have a server, each with one of its files. None when there is no code at all.
    spoken: tokio::sync::Mutex<Option<Vec<(String, PathBuf)>>>,
}

impl Diagnostics {
    /// Nothing is started before it is needed.
    pub fn new(files: Layers, options: Options) -> Diagnostics {
        let mut tools = options.tools.clone();
        tools.extend(table::tools());
        tools.retain(|t| !options.is_off(t));
        Diagnostics {
            shared: Arc::new(Shared {
                cx: Cx { files, options },
                tools,
                works: Mutex::default(),
                missing: Mutex::default(),
                closed: AtomicBool::new(false),
                ticking: AtomicBool::new(false),
                scanner: map::Scanner::default(),
                spoken: Default::default(),
            }),
        }
    }

    /// Get ready for changes to `paths`, and return at once. Call it for files that the model reads: a server that has
    /// seen them before the change answers sooner. With no paths it starts what the project as a whole asks for.
    /// `layer` is the current one, None for the untouched project. Must be called in a tokio runtime.
    pub fn prepare(&self, layer: Option<LayerId>, paths: &[PathBuf]) {
        let (shared, mut paths) = (self.shared.clone(), paths.to_vec());
        tokio::spawn(async move {
            let mut place = layer;
            if let Some(layer) = layer {
                match shared.cx.files.position(layer).await {
                    Ok((_, true)) => {}
                    // Its files may have changed already.
                    Ok((parents, false)) => place = parents.last().copied(),
                    Err(_) => return,
                }
            }
            if paths.is_empty() {
                let also = shared.tools.iter().flat_map(|t| &t.also);
                for name in also.collect::<BTreeSet<_>>() {
                    if shared.exists(place, Path::new(name)).await {
                        paths.push(name.into());
                    }
                }
            }
            for work in shared.works_for(place, &paths).await {
                shared.make_room(&work).await;
                let mine: Vec<_> = paths.iter().filter(|p| work.cares(p)).cloned().collect();
                work.prepare(&shared.cx, place, &mine).await;
            }
        });
    }

    /// What is new after files changed in `layer`, open or committed. `changed` are paths relative to the project,
    /// also of deleted files. Without any it gives what was found late. Takes no longer than `budget`; what is not done
    /// by then goes on in the background.
    pub async fn after(&self, layer: LayerId, changed: &[PathBuf], budget: Duration) -> Report {
        let end = Instant::now() + budget;
        // Leaves the time to put the answer together.
        let until = end - (budget / 10).min(Duration::from_millis(50));
        let (shared, changed) = (self.shared.clone(), changed.to_vec());
        let work = tokio::spawn(async move { shared.after(layer, changed, until, end).await });
        // It ends in time by itself, except when the disk is very slow.
        match tokio::time::timeout_at(end, work).await {
            Ok(Ok(report)) => report,
            Ok(Err(_)) => Report {
                note: "internal error: the check crashed".into(),
                ..Report::default()
            },
            Err(_) => Report {
                note: "there was no time to check".into(),
                ..Report::default()
            },
        }
    }

    /// Every tool that has been needed so far, and those that did not work.
    pub fn status(&self) -> Vec<Status> {
        let mut out = vec![];
        for work in self.shared.works().iter() {
            let (name, state, note, failed) = work.status();
            let status = |name, state, note| Status {
                language: work.language.clone(),
                name,
                state,
                note,
            };
            for (name, why) in failed {
                out.push(status(name, State::Failed, why));
            }
            // The last one that failed is listed already.
            if !name.is_empty() && state != State::Failed {
                out.push(status(name, state, note));
            }
        }
        for (language, tools) in self.shared.missing().iter() {
            out.push(Status {
                language: language.clone(),
                name: String::new(),
                state: State::Missing,
                note: format!("install one of these to have it checked: {tools}"),
            });
        }
        out
    }

    /// Ends every server and waits until they are gone. Dropping the last clone ends them too, without waiting.
    pub async fn shutdown(&self) {
        self.shared.closed.store(true, Ordering::Relaxed);
        let works = std::mem::take(&mut *self.shared.works());
        let mut all = JoinSet::new();
        for work in works {
            all.spawn(async move { work.end().await });
        }
        all.join_all().await;
    }
}

impl Shared {
    fn works(&self) -> MutexGuard<'_, Vec<Arc<Work>>> {
        self.works.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn missing(&self) -> MutexGuard<'_, BTreeMap<String, String>> {
        self.missing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn after(
        self: Arc<Self>,
        layer: LayerId,
        changed: Vec<PathBuf>,
        until: Instant,
        end: Instant,
    ) -> Report {
        let works = match changed.is_empty() {
            true => self
                .works()
                .iter()
                .filter(|w| w.is_running())
                .cloned()
                .collect(),
            false => self.works_for(Some(layer), &changed).await,
        };
        let mut answers = vec![];
        for work in works {
            let (tell, answer) = oneshot::channel();
            let mine: Vec<_> = changed.iter().filter(|p| work.cares(p)).cloned().collect();
            let shared = self.clone();
            answers.push((work.language.clone(), answer));
            // On its own, so that a start that takes longer is not cut off.
            tokio::spawn(async move {
                shared.make_room(&work).await;
                work.after(&shared.cx, layer, &mine, until, tell).await;
            });
        }
        self.tick();
        let mut out = Report {
            complete: true,
            ..Report::default()
        };
        let latest = end - (end - until) / 2;
        for (language, mut answer) in answers {
            let part = match tokio::time::timeout_at(latest, &mut answer).await {
                Ok(part) => part.ok(),
                Err(_) => {
                    // From here on it cannot be told, unless it has just been.
                    answer.close();
                    answer.try_recv().ok()
                }
            };
            let part = part.unwrap_or_else(|| Part {
                note: format!("the tool for {language} is still starting"),
                ..Part::default()
            });
            out.items.extend(part.items);
            out.checked.extend(part.by);
            out.complete &= part.complete;
            if !part.note.is_empty() && !out.note.contains(&part.note) {
                out.note += if out.note.is_empty() { "" } else { "\n" };
                out.note += &part.note;
            }
        }
        out.items = news::tidy(out.items);
        out
    }

    async fn exists(&self, place: Option<LayerId>, path: &Path) -> bool {
        self.cx.files.is_file(place, path).await.unwrap_or(false)
    }

    /// Those that know about any of the files. Makes them if the machine has what it takes.
    async fn works_for(&self, place: Option<LayerId>, paths: &[PathBuf]) -> Vec<Arc<Work>> {
        let mut out: Vec<Arc<Work>> = vec![];
        for path in paths {
            let tools: Vec<&Tool> = self.tools.iter().filter(|t| t.cares(path)).collect();
            let languages: BTreeSet<&str> = tools.iter().map(|t| t.language.as_str()).collect();
            for language in languages {
                let same = |w: &&Arc<Work>| w.language == language && w.cares(path);
                if out.iter().any(|w| same(&w)) {
                    continue;
                }
                let known = self.works().iter().find(same).cloned();
                let work = match known {
                    Some(work) => Some(work),
                    None => {
                        let tools = tools.iter().filter(|t| t.language == language);
                        self.work(place, path, language, tools.copied().collect())
                            .await
                    }
                };
                out.extend(work);
            }
        }
        out
    }

    async fn work(
        &self,
        place: Option<LayerId>,
        path: &Path,
        language: &str,
        tools: Vec<&Tool>,
    ) -> Option<Arc<Work>> {
        let mut there = BTreeSet::new();
        for dir in path.ancestors().skip(1) {
            for name in tools.iter().flat_map(|t| &t.roots) {
                let file = dir.join(name);
                if !there.contains(&file) && self.exists(place, &file).await {
                    there.insert(file);
                }
            }
        }
        let mut root = None;
        let (mut usable, mut absent) = (vec![], vec![]);
        for tool in tools {
            let Some(own) = tool.root(path, |p| there.contains(p)) else {
                continue;
            };
            if !self.is_installed(place, &own, tool.program()).await {
                absent.push(tool.name.as_str());
            } else if *root.get_or_insert_with(|| own.clone()) == own {
                usable.push(tool.clone());
            }
        }
        let Some(root) = root else {
            if !absent.is_empty() {
                self.missing().insert(language.into(), absent.join(", "));
            }
            return None;
        };
        self.missing().remove(language);
        let mut works = self.works();
        if self.closed.load(Ordering::Relaxed) {
            return None;
        }
        let same = works
            .iter()
            .find(|w| w.language == language && w.root == root);
        if let Some(work) = same {
            return Some(work.clone());
        }
        let work = Arc::new(Work::new(language, root, usable));
        works.push(work.clone());
        Some(work)
    }

    async fn is_installed(&self, place: Option<LayerId>, root: &Path, program: &str) -> bool {
        if program.contains('/') {
            return true;
        }
        let path = env::var_os("PATH").unwrap_or_default();
        let runs = |p: PathBuf| {
            fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        };
        if env::split_paths(&path).any(|dir| runs(dir.join(program))) {
            return true;
        }
        for dir in [root, Path::new("")] {
            for bin in work::BINS {
                if self.exists(place, &dir.join(bin).join(program)).await {
                    return true;
                }
            }
        }
        false
    }

    /// End others if one more would be too many.
    async fn make_room(&self, wanted: &Arc<Work>) {
        if wanted.is_running() {
            return;
        }
        let mut running = self.works().clone();
        running.retain(|w| w.is_running());
        running.sort_by_key(|w| w.last_used());
        let extra = (running.len() + 1).saturating_sub(self.cx.options.at_most.max(1));
        for work in running.into_iter().take(extra) {
            work.stop("ended to make room for another one").await;
        }
    }

    /// Looks after servers nobody uses, for as long as we are here.
    fn tick(self: &Arc<Self>) {
        if self.ticking.swap(true, Ordering::Relaxed) {
            return;
        }
        let weak: Weak<Shared> = Arc::downgrade(self);
        let idle = self.cx.options.idle;
        tokio::spawn(async move {
            loop {
                tokio::time::sleep((idle / 10).max(Duration::from_millis(100))).await;
                let Some(shared) = weak.upgrade() else { return };
                let works = shared.works().clone();
                for work in works {
                    if work.is_running() && work.last_used().is_some_and(|u| u.elapsed() > idle) {
                        work.stop("not used for a while").await;
                    }
                }
            }
        });
    }
}
