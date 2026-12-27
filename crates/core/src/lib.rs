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
mod commits;
mod screen;
mod sites;
pub use commits::*;
pub use screen::*;
pub use sites::*;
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
    /// the user's own shell command, and for an agent of a workflow that starts with the files of others.
    pub layer: Option<LayerId>,
    pub changes: Vec<Change>,
    pub usage: Usage,
    /// Milliseconds since the Unix epoch.
    pub at: u64,
    pub took_ms: u64,
    /// The line that the user typed, when the first message was made from it, as with a command of their own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typed: Option<String>,
}

/// A number for people: "840", "18,200", "1.2M".
pub fn number(n: u64) -> String {
    if n >= 1_000_000 {
        return format!("{:.1}M", n as f64 / 1e6);
    }
    match n / 1000 {
        0 => n.to_string(),
        high => format!("{high},{:03}", n % 1000),
    }
}

/// How long something takes: "42s", "2m 05s", "1h 03m".
pub fn clock(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m {:02}s", secs / 60, secs % 60),
        _ => format!("{}h {:02}m", secs / 3600, secs / 60 % 60),
    }
}

/// The engine and hooks speak to the model in messages of the user, too.
pub fn by_user(text: &str) -> bool {
    let others = ["[Not from the user: ", "[Added by a hook]", "[Rewind: "];
    !others.iter().any(|o| text.starts_with(o))
}

impl Step {
    /// What the user typed: the line itself, or the message that came of it.
    pub fn asked(&self) -> Option<&str> {
        match (&self.typed, self.messages.first()?) {
            (Some(line), Message::User { .. }) => Some(line),
            (None, Message::User { text }) => Some(text),
            _ => None,
        }
    }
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

#[derive(Clone)]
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
    /// Another model answers from here on, named as `SetModel` takes it. Without a reason it is the chosen one again.
    Handed {
        to: String,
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
    /// Like `exec` without network, but programs that use the proxy in their variables reach `hosts` over HTTP and HTTPS.
    /// The output names others that they asked for.
    async fn exec_reaching(
        &self,
        _layer: LayerId,
        _cmd: Exec,
        _hosts: &[Site],
        _out: mpsc::Sender<(Stream, String)>,
        _cancel: CancellationToken,
    ) -> anyhow::Result<ExecResult> {
        anyhow::bail!("commands cannot have only a part of the network here")
    }
    /// Reads as seen from `layer`, open or committed. None when missing.
    async fn read(&self, layer: LayerId, path: &str) -> anyhow::Result<Option<Vec<u8>>>;
    /// Write a whole file into the open `layer`, creating folders.
    async fn write(&self, layer: LayerId, path: &str, data: &[u8]) -> anyhow::Result<()>;
    /// Keep a long text for later in the temporary folder that the commands of the open `layer` see, and give its path
    /// there. It goes where the layer goes, is never listed as a change and never applied. None when there is no such
    /// place or no room.
    async fn keep(
        &self,
        _layer: LayerId,
        _name: &str,
        _data: &[u8],
    ) -> anyhow::Result<Option<String>> {
        Ok(None)
    }
    /// What lies at a path that `keep` gave, as seen from `layer`. None when it is not there, or not any more.
    async fn kept(&self, _layer: LayerId, _path: &str) -> anyhow::Result<Option<Vec<u8>>> {
        Ok(None)
    }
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
    /// The commits, branches and tags that the agent made on the way to `layer` and the user's repository lacks.
    async fn plan_commits(&self, _layer: LayerId) -> anyhow::Result<CommitPlan> {
        Ok(CommitPlan::default())
    }
    /// Like `apply`, and brings what `take` names. When that is not possible any more the files are copied all the same
    /// and `Brought` says so.
    async fn apply_with(&self, layer: LayerId, take: &Take) -> anyhow::Result<(String, Brought)> {
        let id = self.apply(layer).await?;
        let mut brought = Brought::default();
        if !take.is_empty() {
            let note = "Commits cannot be brought here, only files.";
            brought.notes.push(note.into());
        }
        Ok((id, brought))
    }
    /// Like `unapply`. Says what became of commits that came with it, if there were any.
    async fn unapply_all(&self, id: &str) -> anyhow::Result<Option<String>> {
        self.unapply(id).await.map(|()| None)
    }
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
        /// The rest, for whoever wants to know it all before the answer.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        more: String,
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
    /// This run leads a part of the work, with helpers of its own, and goes by that name. Comes after its `Delegated`.
    Lead {
        run: RunId,
        name: String,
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
    /// Who works on this run, when it is not the model of the session. Follows its `RunStarted`.
    RunBy {
        run: RunId,
        who: String,
        /// The model as in `SetModel`, for its price. None for the one the session started with and for guests, whose
        /// bill is not known here.
        #[serde(default)]
        name: Option<String>,
        /// Another program does the work.
        #[serde(default)]
        guest: bool,
    },
    /// The question `id` can also be answered with `AnswerAlways`, which means this. Follows its `Ask`.
    MayAlways {
        id: u32,
        about: String,
    },
    /// Something needs more than a yes or no. Answered with `Reply`, or with `Answer` to turn it down.
    Question {
        id: u32,
        run: RunId,
        question: String,
        detail: String,
        choices: Vec<Choice>,
        /// More than one of them can be chosen.
        several: bool,
        /// Something else can be typed as well.
        typed: bool,
    },
    /// Nobody waits for the answer to this `Ask` or `Question` any more. Also sent when it was answered.
    Answered {
        id: u32,
    },
    /// Which other agents are installed. Sent when asked for, and when one of them changes.
    Guests {
        list: Vec<GuestInfo>,
    },
    /// A workflow begins, or goes on when `again`. What it brings becomes a step of `run`. `flow` stays the same when it
    /// goes on in the same session.
    WorkflowStarted {
        flow: u32,
        /// Its name on disk, for `ResumeWorkflow`.
        id: String,
        run: RunId,
        name: String,
        about: String,
        /// Those known before it starts.
        phases: Vec<WorkflowPhase>,
        again: bool,
    },
    /// The agents that come now belong to this phase, unless they name another.
    WorkflowPhase {
        flow: u32,
        title: String,
    },
    /// A line of the script for the user.
    WorkflowLog {
        flow: u32,
        text: String,
    },
    /// The script asked for an agent. It may have to wait for a place. `agent` counts from 1 in each workflow.
    WorkflowAgent {
        flow: u32,
        agent: u32,
        label: String,
        phase: Option<String>,
        /// Its model or program. Empty for the model of the session.
        who: String,
        prompt: String,
    },
    /// From now on the events of `run` are about this agent. Comes before its `Delegated` and `RunStarted`, and once more
    /// with another run each time the agent is tried again.
    WorkflowAgentRun {
        flow: u32,
        agent: u32,
        run: RunId,
    },
    WorkflowAgentEnded {
        flow: u32,
        agent: u32,
        /// Done, Failed or Cancelled.
        state: RunState,
        /// The answer is from an earlier round and cost nothing now.
        reused: bool,
        usage: Usage,
        files: u32,
        /// The answer, or why there is none.
        text: String,
    },
    /// Two agents changed the same file at the same time. The version of `kept` stays.
    WorkflowConflict {
        flow: u32,
        conflict: FileConflict,
    },
    WorkflowPaused {
        flow: u32,
        paused: bool,
    },
    /// It was put back as `RewindWorkflow` asked, and rests until `ResumeWorkflow`. Comes after its `WorkflowEnded`.
    WorkflowRewound {
        flow: u32,
    },
    /// All its agents are done and their changes are joined.
    WorkflowEnded {
        flow: u32,
        /// Done, Failed or Cancelled.
        state: RunState,
        /// Why it failed, or what became of it, in one line.
        note: String,
        /// The step that holds the joined files. None when there is none, or when the run that started it is still at
        /// work and saves them with its own step.
        step: Option<StepId>,
        changes: Vec<Change>,
        conflicts: Vec<FileConflict>,
    },
    /// Commits, branches or tags of the agent that the user's repository lacks. Comes just before the `ApplyPlanned` of
    /// the same step, and only when there are any.
    CommitsPlanned {
        step: StepId,
        plan: CommitPlan,
    },
    /// What `ApplyWith` did in the repository. Comes just before its `Applied`.
    CommitsBrought {
        step: StepId,
        brought: Brought,
    },
    /// More of the answer to the side question `id`.
    AsideText {
        id: u32,
        text: String,
    },
    /// Its model has to wait until then (milliseconds since the epoch).
    AsideWaiting {
        id: u32,
        until: u64,
        reason: String,
    },
    /// Nothing more comes for it. With why, when the answer is not complete.
    AsideEnded {
        id: u32,
        error: Option<String>,
    },
    /// What a side question has used, which is in no step. Those of earlier times come right after `Ready`.
    AsideSpent {
        /// As in `SetModel`, for its price. None for the one the session started with.
        model: Option<String>,
        usage: Usage,
    },
    /// The goal that a run works on until it holds, sent when it is set and before each round. None when it is over.
    Goal {
        goal: Option<GoalInfo>,
    },
    /// What `/loop` repeats, sent when it is set, and at the start and end of each round. None when it is over.
    Loop {
        info: Option<LoopInfo>,
    },
    /// All programs that keep running, complete each time. Sent when one starts, ends or is opened, and after `ListJobs`.
    Jobs {
        list: Vec<JobInfo>,
    },
    /// What a program shows that the user has open since `TakeJob`. Sent whenever it changes.
    Screen {
        id: u32,
        screen: Screen,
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
    /// Yes to an `Ask`, and do not ask again. The same as yes where `MayAlways` did not offer it.
    AnswerAlways {
        id: u32,
    },
    /// To a `Question`: labels of its choices, or what was typed.
    Reply {
        id: u32,
        said: Vec<String>,
    },
    /// A race in which each lane names who runs it: a model as in `SetModel`, a guest such as `guest:claude`, or None for
    /// the model of the session.
    RaceWith {
        at: StepId,
        text: String,
        lanes: Vec<Option<String>>,
        check: Option<String>,
    },
    /// Answered with `Guests`. To work with one: `SetModel` with `guest:<id>` as the model.
    ListGuests,
    /// The user no longer agrees that this guest is started.
    ForgetGuest {
        id: String,
    },
    /// Shows what it would do and asks before it starts. `args` is what its script sees.
    StartWorkflow {
        at: StepId,
        name: String,
        args: Option<Value>,
        /// Output tokens for all its agents together.
        budget: Option<u64>,
    },
    /// Go on with one that was stopped, failed or cut off. Agents that are done are not asked again.
    ResumeWorkflow {
        at: StepId,
        id: String,
    },
    /// Agents at work finish what they do, others do not start. With `paused: false` it goes on.
    PauseWorkflow {
        flow: u32,
        paused: bool,
    },
    StopWorkflow {
        flow: u32,
    },
    /// Stops it, and forgets what its agents did, except for these. Going on asks the others again. Every step stays.
    RewindWorkflow {
        flow: u32,
        keep: Vec<u32>,
    },
    /// The script goes on without this agent.
    StopAgent {
        flow: u32,
        agent: u32,
    },
    /// Starts an agent that is at work from the beginning.
    RetryAgent {
        flow: u32,
        agent: u32,
    },
    /// `Apply`, together with commits, branches and tags that the user has seen and agreed to.
    ApplyWith {
        step: StepId,
        take: Take,
    },
    /// A question about the conversation up to `at`, answered beside it and kept out of it. The interface chooses `id`.
    Aside {
        id: u32,
        at: StepId,
        text: String,
    },
    StopAside {
        id: u32,
    },
    /// Answered with `Jobs`.
    ListJobs,
    StopJob {
        id: u32,
    },
    /// Let the browser on this machine reach its ports. Answered with a `Notice` that says where, and with `Jobs`.
    OpenJob {
        id: u32,
    },
    /// The user works the terminal of this program from now on, in a window of that size, and the agent does not.
    /// Answered with `Screen`, again and again until it is handed back or ends.
    TakeJob {
        id: u32,
        rows: u16,
        columns: u16,
    },
    /// What the user types there, as a terminal sends it.
    TypeJob {
        id: u32,
        keys: String,
    },
    /// The agent goes on with it.
    HandBackJob {
        id: u32,
    },
    /// In the auto mode a check answers what it can answer without doubt, in place of the user.
    Auto {
        on: bool,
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

/// A question about the code of the project.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CodeAsk {
    pub want: CodeWant,
    /// The name of a function, type and so on.
    pub symbol: Option<String>,
    /// A file, or a folder for a map. Relative to the project.
    pub path: Option<PathBuf>,
    /// Of `path`, 1-based.
    pub line: Option<u32>,
    /// About how long a map may be.
    pub tokens: Option<usize>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CodeWant {
    /// Files with their definitions. The only one that needs no language server.
    #[default]
    Map,
    Definition,
    Uses,
    Hover,
    Symbols,
}

/// What a run is sent back to work for, as set with `/goal`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalInfo {
    pub run: RunId,
    /// In the user's words, or the command that decides.
    pub text: String,
    /// `text` is a command, and its exit code decides.
    pub check: bool,
    /// From 1.
    pub round: u32,
    pub rounds: u32,
}

/// A prompt that is sent again and again, as set with `/loop`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopInfo {
    pub text: String,
    /// Seconds between the starts of two rounds.
    pub every: u64,
    /// The last one that began. 0 before the first.
    pub round: u32,
    pub rounds: u32,
    /// When the next one begins, in milliseconds since the epoch, or later when something is still at work then. None while
    /// a round is.
    pub next: Option<u64>,
}

/// A program that keeps running while work goes on, such as a development server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobInfo {
    pub id: u32,
    /// The run that has it, or the last one that had.
    pub run: RunId,
    pub name: String,
    pub command: String,
    /// Where it listens. Only commands of the same run reach that.
    pub ports: Vec<u16>,
    /// Addresses for the browser on this machine. Empty until the user agrees.
    pub open: Vec<String>,
    /// Milliseconds since the epoch.
    pub since: u64,
    /// The end of its output, in one line.
    pub last: String,
    /// Why it is over.
    pub ended: Option<String>,
    /// It runs in a terminal and takes keys.
    #[serde(default)]
    pub terminal: bool,
}

/// One answer to a `Question`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub label: String,
    #[serde(default)]
    pub about: String,
}

/// Another agent that is installed and can work here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestInfo {
    /// As in `guest:<id>`.
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    /// The user agreed that it is started. Otherwise they are asked before the first time.
    pub agreed: bool,
    /// What it costs and what its maker may do with what it reads, in one line.
    pub cost: String,
    /// The line that signs in to it, in a terminal. Empty when that is not known.
    pub sign_in: String,
    /// What to know before it is chosen, such as that it cannot start as things are. Short lines, often none.
    #[serde(default)]
    pub heads_up: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowPhase {
    pub title: String,
    #[serde(default)]
    pub detail: String,
}

/// A file that two agents of a workflow changed at the same time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileConflict {
    pub path: PathBuf,
    /// The agent whose version stays.
    pub kept: String,
    /// The agent whose version was left out, and the step that has it.
    pub other: String,
    pub step: Option<StepId>,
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
