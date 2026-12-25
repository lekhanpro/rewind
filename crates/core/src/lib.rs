//! Types shared by every part of Rewind. Nothing here does any work.
//!
//! The one idea: a session is a tree of steps. A step is one exchange that leaves the conversation valid
//! (a user message, or a model reply together with the results of every tool it called) plus the files it changed.
//! The conversation at a step is the messages on the path from the root. The files at a step are the layers on
//! that path. So going back, and forking, is only ever "continue from another step".

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use tokio::sync::mpsc;
pub use tokio_util::sync::CancellationToken;

pub type StepId = u32;
/// One continuous line of work by the model. A race has several at once.
pub type RunId = u32;

/// One set of file changes. Separate from steps because a layer opens before its step has a number.
pub type LayerId = u32;

pub const ROOT: StepId = 0;

// ---------------------------------------------------------------- conversation

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum Message {
    User {
        text: String,
    },
    Assistant {
        text: String,
        calls: Vec<ToolCall>,
        /// Provider data that must be sent back unchanged, such as signed reasoning.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        opaque: Option<Value>,
    },
    /// Pictures and documents for the model to look at. Always follows a user message or the tool results it
    /// belongs to; providers put it into the same turn.
    Files {
        files: Vec<Media>,
    },
    Tool {
        call_id: String,
        output: String,
        ok: bool,
    },
}

/// A picture or document, kept next to the session so the tree stays small.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Media {
    /// As the user or model named it.
    pub name: String,
    /// "image/png", "image/jpeg", "image/webp", "image/gif" or "application/pdf".
    pub mime: String,
    /// The stored copy. Named by content, never changed.
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// A JSON object. If the model sent broken JSON this is a string holding the raw text.
    pub args: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// JSON Schema for the arguments.
    pub schema: Value,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cached: u64,
}

impl std::ops::AddAssign for Usage {
    fn add_assign(&mut self, o: Self) {
        self.input += o.input;
        self.output += o.output;
        self.cached += o.cached;
    }
}

// ---------------------------------------------------------------- steps

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Root,
    User,
    Model,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
}

/// One file changed, relative to the parent step.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub path: PathBuf,
    pub kind: ChangeKind,
    pub added: u32,
    pub removed: u32,
    /// Made by a shell command rather than an edit tool. Many agents do not restore these.
    pub by_shell: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Step {
    pub id: StepId,
    pub parent: Option<StepId>,
    pub run: RunId,
    pub kind: StepKind,
    /// Short label for the timeline, one line.
    pub title: String,
    /// What this step adds to the conversation.
    pub messages: Vec<Message>,
    /// Where the files of this step live. None when it changed none. A user step has one only for
    /// the user's own shell command.
    pub layer: Option<LayerId>,
    pub changes: Vec<Change>,
    pub usage: Usage,
    /// Milliseconds since the Unix epoch.
    pub at: u64,
    pub took_ms: u64,
}

/// The whole tree. Steps are never removed, so ids index straight into `steps`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Tree {
    pub steps: Vec<Step>,
}

impl Tree {
    pub fn get(&self, id: StepId) -> Option<&Step> {
        self.steps.get(id as usize)
    }
    /// From the root to `id`, both included.
    pub fn path(&self, id: StepId) -> Vec<StepId> {
        let mut out = vec![];
        let mut at = self.get(id);
        while let Some(s) = at {
            out.push(s.id);
            at = s.parent.and_then(|p| self.get(p));
        }
        out.reverse();
        out
    }
    pub fn children(&self, id: StepId) -> impl Iterator<Item = &Step> {
        self.steps.iter().filter(move |s| s.parent == Some(id))
    }
    /// The layers that make up the files at `id`, root first.
    pub fn layers(&self, id: StepId) -> Vec<LayerId> {
        self.path(id)
            .into_iter()
            .filter_map(|s| self.steps[s as usize].layer)
            .collect()
    }
    pub fn conversation(&self, id: StepId) -> Vec<Message> {
        self.path(id)
            .into_iter()
            .flat_map(|s| self.steps[s as usize].messages.clone())
            .collect()
    }
}

// ---------------------------------------------------------------- the model

pub struct Request {
    pub system: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    /// Which attempt in a race this is, from 0. Lets a scripted model answer differently per lane.
    pub lane: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Delta {
    Text(String),
    Thinking(String),
    /// The server asked for patience. Nothing is lost; the provider goes on by itself, or at once on `hurry`.
    Wait {
        seconds: u64,
        reason: String,
    },
}

#[derive(Clone, Debug, Default)]
pub struct Reply {
    pub text: String,
    pub calls: Vec<ToolCall>,
    pub usage: Usage,
    pub opaque: Option<Value>,
    /// The reply hit the output limit, so it may be cut off mid-thought.
    pub truncated: bool,
}

#[async_trait]
pub trait Provider: Send + Sync {
    /// Shown in the interface, such as "claude-opus-5-6".
    fn name(&self) -> String;
    /// End any wait for a rate limit or a broken connection now.
    fn hurry(&self) {}
    /// Streams deltas as they come and returns the full reply. Retries temporary failures itself, but never after
    /// it has sent a delta. Returns promptly with an error once `cancel` fires.
    async fn reply(
        &self,
        req: Request,
        out: mpsc::Sender<Delta>,
        cancel: CancellationToken,
    ) -> anyhow::Result<Reply>;
}

// ---------------------------------------------------------------- files

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stream {
    Out,
    Err,
}

#[derive(Clone, Debug, Default)]
pub struct Exec {
    pub command: String,
    pub timeout_secs: u64,
    /// Off by default. The interface asks the user first.
    pub network: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExecResult {
    /// None when killed or timed out.
    pub code: Option<i32>,
    /// Stdout and stderr in arrival order, cut in the middle if huge.
    pub output: String,
    pub timed_out: bool,
}

/// What applying a layer to the real folder would do.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ApplyPlan {
    /// A path that ends in a slash is a folder. Those are listed only when they are empty; others come and go with
    /// their files.
    pub changes: Vec<Change>,
    /// Files the user changed since the agent first touched them. Applying is refused while there are any.
    pub conflicts: Vec<PathBuf>,
    /// Changes left out on purpose, with the reason: .git, ignored build output, links that leave the folder, new
    /// permissions of a folder.
    pub skipped: Vec<(PathBuf, String)>,
}

/// Files as layers over the untouched project. Every path given is relative to the project; anything that
/// escapes it, by `..`, an absolute path or a symlink, is an error.
#[async_trait]
pub trait Files: Send + Sync {
    /// Start a writable layer on top of the layers of `parents` (root first). The engine picks the id, never reuses
    /// one, and records it on the step once the layer is committed.
    ///
    /// Without parents a layer shows the project as it was when the session began, also after an apply: what applies
    /// have changed is seen as it was before the first of them. Only what the user changes elsewhere shows through.
    async fn begin(&self, layer: LayerId, parents: &[LayerId]) -> anyhow::Result<()>;
    /// Run a shell command inside the open `layer`. Output arrives on `out` as it is produced.
    async fn exec(
        &self,
        layer: LayerId,
        cmd: Exec,
        out: mpsc::Sender<(Stream, String)>,
        cancel: CancellationToken,
    ) -> anyhow::Result<ExecResult>;
    /// Reads as seen from `layer`, open or committed. None when missing.
    async fn read(&self, layer: LayerId, path: &str) -> anyhow::Result<Option<Vec<u8>>>;
    /// Write a whole file into the open `layer`, creating folders.
    async fn write(&self, layer: LayerId, path: &str, data: &[u8]) -> anyhow::Result<()>;
    /// Close the layer and list what changed against its parents. `.git` and ignored files are kept in the
    /// layer but not listed.
    async fn commit(&self, layer: LayerId) -> anyhow::Result<Vec<Change>>;
    /// Give up on an open layer. Its files are left for the next cleanup.
    async fn abandon(&self, layer: LayerId) -> anyhow::Result<()>;
    /// Unified diff for one layer against its parents, or against the untouched project when `whole`.
    async fn diff(&self, layer: LayerId, whole: bool) -> anyhow::Result<String>;
    async fn plan_apply(&self, layer: LayerId) -> anyhow::Result<ApplyPlan>;
    /// Copy the files as seen from `layer` into the real project, keeping a backup. Refuses when there are conflicts.
    /// Returns an id for `unapply`.
    async fn apply(&self, layer: LayerId) -> anyhow::Result<String>;
    /// Put back what the last apply overwrote. Refuses if those files changed again since.
    async fn unapply(&self, id: &str) -> anyhow::Result<()>;
}

// ---------------------------------------------------------------- engine <-> interface

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Thinking,
    /// Running a tool.
    Working,
    /// Waiting for the user to answer an `Ask`.
    Waiting,
    /// Running the race's check command.
    Checking,
    /// Finished its turn. In a race, `passed` says how the check went.
    Done {
        passed: Option<bool>,
    },
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// Sent first. `tree` holds the earlier steps when a session is resumed.
    Ready {
        project: PathBuf,
        model: String,
        tree: Tree,
    },
    /// A run began on top of `from`. Lanes of one race share `race`.
    RunStarted {
        run: RunId,
        from: StepId,
        race: Option<u32>,
        lane: u32,
    },
    RunChanged {
        run: RunId,
        state: RunState,
        #[serde(default)]
        note: String,
    },
    Text {
        run: RunId,
        text: String,
    },
    Thinking {
        run: RunId,
        text: String,
    },
    ToolStarted {
        run: RunId,
        call: ToolCall,
    },
    ToolOutput {
        run: RunId,
        call_id: String,
        text: String,
    },
    ToolEnded {
        run: RunId,
        call_id: String,
        ok: bool,
        output: String,
    },
    /// A step joined the tree. Clears that run's live text and tools.
    StepAdded {
        step: Step,
    },
    /// Something needs a yes or no, such as network access.
    Ask {
        id: u32,
        run: RunId,
        question: String,
        detail: String,
    },
    /// Every lane has finished. `winner` is the last step of the best passing lane, if any passed.
    RaceEnded {
        race: u32,
        winner: Option<StepId>,
    },
    Diff {
        step: StepId,
        whole: bool,
        text: String,
    },
    ApplyPlanned {
        step: StepId,
        plan: ApplyPlan,
    },
    Applied {
        step: StepId,
        id: String,
        files: u32,
    },
    Unapplied {
        id: String,
    },
    /// What the user can type after a slash: built in, from files, and from skills. Sent after Ready and on change.
    Actions {
        list: Vec<Action>,
    },
    /// The model or its effort changed for new runs.
    ModelChanged {
        model: String,
        effort: Option<String>,
    },
    /// The model's own task list for a run, complete each time.
    Todos {
        run: RunId,
        items: Vec<Todo>,
    },
    /// A run started another one to do part of its work. Sent just before the child's RunStarted.
    Delegated {
        parent: RunId,
        child: RunId,
        title: String,
    },
    /// A prompt is waiting for `run` to finish, or has been passed into it when `steered`.
    Queued {
        run: RunId,
        text: String,
        steered: bool,
    },
    /// How full the model's context is, after each reply.
    Context {
        run: RunId,
        used: u64,
        limit: u64,
    },
    /// Older turns were summarised for the model. The tree still has the originals.
    Compacted {
        run: RunId,
        before: u64,
        after: u64,
    },
    /// A check ran against the files of a step, by hand, automatically or in a bisect.
    Checked {
        step: StepId,
        command: String,
        passed: bool,
        note: String,
    },
    /// `step` is the first one where the check fails and its parent passes.
    BisectEnded {
        from: StepId,
        step: Option<StepId>,
        note: String,
    },
    /// The run waits for the model's server until `until` (milliseconds since the epoch). RetryNow ends it.
    Waiting {
        run: RunId,
        until: u64,
        reason: String,
    },
    /// What the language server or checker says about the files of a step. Empty means they are clean.
    Diagnostics {
        step: StepId,
        items: Vec<Diagnostic>,
    },
    /// Text to show the user that is not from the model, such as the answer to `Action`.
    Notice {
        title: String,
        text: String,
    },
    /// An apply that a crash cut off; the user must restore it first.
    Interrupted {
        id: String,
        files: u32,
    },
    Error {
        run: Option<RunId>,
        text: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum Command {
    /// Say something on top of step `at`. If `at` already has children this is a fork.
    Prompt {
        at: StepId,
        text: String,
    },
    /// The same prompt in `lanes` parallel runs. `check` is a shell command whose exit code 0 means passed.
    Race {
        at: StepId,
        text: String,
        lanes: u32,
        check: Option<String>,
    },
    Cancel {
        run: RunId,
    },
    Answer {
        id: u32,
        yes: bool,
    },
    Diff {
        step: StepId,
        whole: bool,
    },
    PlanApply {
        step: StepId,
    },
    Apply {
        step: StepId,
    },
    Unapply {
        id: String,
    },
    /// Pass a message into a run that is going, at its next turn.
    Steer {
        run: RunId,
        text: String,
    },
    /// Send when `run` ends, on top of where it ends.
    Queue {
        run: RunId,
        text: String,
    },
    /// The user's own shell command, kept as a step so it can be undone and the model sees it.
    Shell {
        at: StepId,
        line: String,
    },
    /// Run a listed action, such as a skill or custom command, with the rest of the line as `args`.
    Action {
        at: StepId,
        name: String,
        args: String,
    },
    SetModel {
        model: Option<String>,
        effort: Option<String>,
    },
    Compact {
        at: StepId,
    },
    /// Stop waiting for the server and try again.
    RetryNow {
        run: RunId,
    },
    /// Run a check on one step's files without changing anything.
    Check {
        step: StepId,
        line: String,
    },
    /// Run this check after every step that changes files. None turns it off.
    AutoCheck {
        line: Option<String>,
    },
    /// Find the step on the way to `at` that broke the check.
    Bisect {
        at: StepId,
        line: String,
    },
    /// Put back the files of an interrupted apply.
    Restore {
        id: String,
    },
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
    Hint,
}

/// One finding of a language server or checker.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub path: PathBuf,
    /// 1-based.
    pub line: u32,
    pub column: u32,
    pub severity: Severity,
    pub message: String,
    /// Such as "rustc" or "pyright".
    pub source: String,
}

/// Something the user can start by typing a slash.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Action {
    pub name: String,
    pub about: String,
    /// Shown after the name while typing, such as "<file>".
    #[serde(default)]
    pub args: String,
    /// "skill", "command", "mcp" and so on, for grouping.
    pub source: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoState {
    Open,
    Active,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Todo {
    pub text: String,
    pub state: TodoState,
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
