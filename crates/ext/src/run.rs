//! Running hooks and reading their answers.

use crate::hooks::{
    Hook, Hooks, Moment, PROJECT_VARS, Program, Session, When, input, quote, shorten,
    translate_back,
};
use crate::places::Places;
use crate::read::{clean, head, line};
use crate::trust::Trust;
use futures::future::join_all;
use rustix::process::{Pid, Signal, kill_process_group};
use rw_core::{CancellationToken, Exec, Files, LayerId, Stream};
use serde_json::Value;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::mpsc;

const MAX_OUTPUT: usize = 256 * 1024;
/// Of what a hook may tell the model.
const MAX_SAID: usize = 10_000;
/// One argument of a program can hold 128 KiB, and the whole line is one.
const MAX_LINE: usize = 100_000;
/// How long to wait for output after the hook has ended, when something it started still holds the pipe.
const LINGER: Duration = Duration::from_millis(300);

/// What hooks get from our environment. API keys are not among it.
const ENV: [&str; 24] = [
    "COLORTERM",
    "DBUS_SESSION_BUS_ADDRESS",
    "DISPLAY",
    "HOME",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LOGNAME",
    "NVM_DIR",
    "PATH",
    "SHELL",
    "SSL_CERT_DIR",
    "SSL_CERT_FILE",
    "TERM",
    "TMPDIR",
    "TZ",
    "USER",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "XDG_CACHE_HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_RUNTIME_DIR",
    "XDG_STATE_HOME",
];

/// What all hooks for one moment said together. All text is cleaned.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Verdict {
    /// Do not run the tool, send the prompt or make the summary. The model gets the reason for a tool, else the user.
    pub block: Option<String>,
    /// Ask the user before the tool runs.
    pub ask: Option<String>,
    /// Arguments to use in place of those of the call. Check them as if the model had sent them.
    pub args: Option<Value>,
    /// Add to what the model sees: next to the tool's result, or after the prompt. Before a summary it says what the
    /// summary has to cover.
    pub context: Vec<String>,
    /// After `Finish` and `AgentFinish`: send this to the model and go on. Set a limit on how often.
    pub go_on: Option<String>,
    /// End the run after this, with the reason.
    pub stop: Option<String>,
    /// For the user only: messages of hooks, and hooks that failed.
    pub notices: Vec<String>,
}

/// How a hook ended.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Ended {
    /// None when it was stopped by a signal or by us.
    code: Option<i32>,
    timed_out: bool,
    out: String,
    err: String,
}

impl Hooks {
    /// Runs every hook that fits and that the user trusts, at the same time. Those not yet answered are skipped; see
    /// `pending`. Hooks for the sandbox run in the open `layer`; without one they are skipped with a notice.
    pub async fn run(
        &self,
        moment: &Moment,
        session: &Session,
        places: &Places,
        trust: &Trust,
        layer: Option<(&dyn Files, LayerId)>,
        cancel: &CancellationToken,
    ) -> Verdict {
        let mut verdict = Verdict::default();
        let mut ready = vec![];
        for hook in self.matching(moment, places) {
            // Looked at now, since a script may have changed since it was approved.
            if let Some(a) = hook.approval(places) {
                match trust.answer(&a.fingerprint) {
                    Some(true) => {}
                    Some(false) => continue,
                    None => {
                        let what = line(&a.what, 120);
                        verdict.notices.push(format!(
                            "A hook did not run because it needs your approval: {what}"
                        ));
                        continue;
                    }
                }
            }
            ready.push(hook);
        }
        if ready.is_empty() {
            return verdict;
        }
        let input = input(moment, session, places);
        let runs = ready.iter().map(|hook| async {
            if !hook.sandbox {
                let run = outside(places, hook, input.to_string(), cancel.clone());
                if hook.wait {
                    return Some(run.await);
                }
                tokio::spawn(run);
                return None;
            }
            // One nobody waits for cannot outlive the layer, so it is waited for and not listened to.
            let end = match layer {
                Some((files, id)) => inside(places, hook, &input, files, id, cancel.clone()).await,
                None => Err("it runs in the sandbox, and no step is open".into()),
            };
            hook.wait.then_some(end)
        });
        let ends = join_all(runs).await;
        for (hook, end) in ready.iter().zip(ends) {
            if let Some(end) = end {
                verdict.add(hook, moment, end, places, cancel.is_cancelled());
            }
        }
        verdict
    }
}

fn words(hook: &Hook, places: &Places) -> Vec<String> {
    match &hook.program {
        Program::Shell(s) => vec!["sh".into(), "-c".into(), s.clone()],
        Program::Direct(words) => {
            let project = places.project.to_string_lossy();
            let fill = |w: &String| {
                PROJECT_VARS
                    .iter()
                    .fold(w.clone(), |w, v| w.replace(&format!("${{{v}}}"), &project))
            };
            words.iter().map(fill).collect()
        }
    }
}

/// The hook as one line for the sandbox, with its input.
fn sandbox_line(places: &Places, hook: &Hook, input: &Value) -> Result<String, String> {
    let project = quote(&places.project.to_string_lossy());
    let vars = PROJECT_VARS.map(|v| format!("{v}={project} ")).concat();
    let run: Vec<String> = words(hook, places).iter().map(|w| quote(w)).collect();
    let mut max = MAX_LINE;
    let mut input = input.clone();
    loop {
        let text = quote(&input.to_string());
        let line = format!("printf '%s' {text} | {vars}{}", run.join(" "));
        if line.len() <= MAX_LINE {
            return Ok(line);
        }
        if max < 64 {
            return Err("its input is too long".into());
        }
        max /= 2;
        shorten(&mut input, max);
    }
}

async fn inside(
    places: &Places,
    hook: &Hook,
    input: &Value,
    files: &dyn Files,
    layer: LayerId,
    cancel: CancellationToken,
) -> Result<Ended, String> {
    let exec = Exec {
        command: sandbox_line(places, hook, input)?,
        timeout_secs: hook.timeout.as_secs_f64().ceil() as u64,
        network: false,
    };
    let (send, mut receive) = mpsc::channel::<(Stream, String)>(64);
    let (mut out, mut err) = (String::new(), String::new());
    let listen = async {
        while let Some((stream, text)) = receive.recv().await {
            let to = if stream == Stream::Out {
                &mut out
            } else {
                &mut err
            };
            if to.len() < MAX_OUTPUT {
                to.push_str(&text);
            }
        }
    };
    let (result, ()) = tokio::join!(files.exec(layer, exec, send, cancel), listen);
    let result = result.map_err(|e| line(&format!("{e:#}"), 300))?;
    Ok(Ended {
        code: result.code,
        timed_out: result.timed_out,
        out,
        err,
    })
}

/// Stops everything the hook started, also when we are dropped half way.
struct Group(Option<Pid>);

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            let _ = kill_process_group(pid, Signal::KILL);
        }
    }
}

fn outside(
    places: &Places,
    hook: &Hook,
    input: String,
    cancel: CancellationToken,
) -> impl Future<Output = Result<Ended, String>> + Send + 'static {
    let words = words(hook, places);
    let project = places.project.clone();
    let timeout = hook.timeout;
    async move {
        let mut command = Command::new(&words[0]);
        command
            .args(&words[1..])
            .current_dir(&project)
            .env_clear()
            .envs(ENV.iter().filter_map(|k| Some((k, std::env::var_os(k)?))))
            .envs(PROJECT_VARS.map(|v| (v, &project)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        let mut child = command.spawn().map_err(|e| line(&e.to_string(), 200))?;
        let pid = child.id().and_then(|p| Pid::from_raw(p as i32));
        let mut group = Group(pid);
        let (stdin, stdout, stderr) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let (mut out, mut err) = (vec![], vec![]);
        let mut end = Ended::default();
        {
            // A hook that never reads its input must not hold us up, so writing goes on beside everything else.
            let write = async {
                if let Some(mut stdin) = stdin {
                    let _ = stdin.write_all(input.as_bytes()).await;
                }
            };
            let pipes =
                async { tokio::join!(write, take(stdout, &mut out), take(stderr, &mut err)) };
            tokio::pin!(pipes);
            let mut open = true;
            let limit = tokio::time::sleep(timeout);
            tokio::pin!(limit);
            loop {
                tokio::select! {
                    status = child.wait() => {
                        end.code = status.ok().and_then(|s| s.code());
                        if open {
                            let _ = tokio::time::timeout(LINGER, &mut pipes).await;
                        }
                        // It has ended by itself; what it left running on purpose may go on.
                        group.0 = None;
                        break;
                    }
                    _ = &mut pipes, if open => open = false,
                    _ = &mut limit => {
                        end.timed_out = true;
                        break;
                    }
                    _ = cancel.cancelled() => break,
                }
            }
        }
        if group.0.is_some() {
            drop(group);
            let _ = child.wait().await;
        }
        end.out = String::from_utf8_lossy(&out).into_owned();
        end.err = String::from_utf8_lossy(&err).into_owned();
        Ok(end)
    }
}

/// Keeps the first part and reads the rest, so that the writer is not stopped by a full pipe.
async fn take(from: Option<impl AsyncRead + Unpin>, to: &mut Vec<u8>) {
    let Some(mut from) = from else { return };
    let mut buffer = vec![0; 16 * 1024];
    while let Ok(n) = from.read(&mut buffer).await {
        if n == 0 {
            return;
        }
        let room = MAX_OUTPUT.saturating_sub(to.len());
        to.extend_from_slice(&buffer[..n.min(room)]);
    }
}

fn said(text: &str) -> Option<String> {
    let text = clean(text);
    let text = text.trim();
    (!text.is_empty()).then(|| head(text, MAX_SAID))
}

impl Verdict {
    fn add(
        &mut self,
        hook: &Hook,
        moment: &Moment,
        end: Result<Ended, String>,
        places: &Places,
        cancelled: bool,
    ) {
        let name = line(&hook.line(), 80);
        let guards = matches!(hook.when, When::BeforeTool | When::Prompt | When::Compact);
        let end = match end {
            Ok(end) => end,
            Err(why) => {
                return self.failed(
                    hook,
                    guards,
                    format!("The hook `{name}` could not run: {why}"),
                );
            }
        };
        if end.timed_out {
            let secs = hook.timeout.as_secs_f64();
            return self.failed(
                hook,
                guards,
                format!("The hook `{name}` took longer than {secs} s and was stopped."),
            );
        }
        match end.code {
            Some(0) => self.read(hook, moment, &end.out, places),
            Some(2) => {
                let why = said(&end.err).or_else(|| said(&end.out));
                self.refuse(
                    hook.when,
                    why.unwrap_or_else(|| format!("The hook `{name}` refused this.")),
                );
            }
            None if cancelled => {}
            code => {
                let how = code.map_or("was stopped by a signal".into(), |c| {
                    format!("failed with exit code {c}")
                });
                let first = end.err.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
                let note = format!("The hook `{name}` {how}. {}", line(first, 200));
                self.failed(hook, guards, note.trim_end().into());
            }
        }
    }

    fn failed(&mut self, hook: &Hook, guards: bool, note: String) {
        if hook.strict && guards {
            self.block.get_or_insert(note.clone());
        }
        self.notices.push(note);
    }

    /// Exit code 2, or `"decision": "block"`.
    fn refuse(&mut self, when: When, why: String) {
        let first = match when {
            When::BeforeTool | When::Prompt | When::Compact => &mut self.block,
            When::Finish | When::AgentFinish => &mut self.go_on,
            // There is nothing to stop, so it is only said.
            When::Start | When::End => return self.notices.push(why),
            When::Notify => return,
            // Too late to stop it, so the model is told.
            When::AfterTool | When::AfterFailure | When::AfterStep => {
                return self.context.push(why);
            }
        };
        match first {
            Some(text) => {
                text.push('\n');
                text.push_str(&why);
            }
            None => *first = Some(why),
        }
    }

    fn read(&mut self, hook: &Hook, moment: &Moment, out: &str, places: &Places) {
        let json = Some(out.trim()).filter(|t| t.starts_with('{'));
        let json = json.and_then(|t| serde_json::from_str::<Value>(t).ok());
        let Some(json) = json else {
            // Plain output is for a log, except where the hook has only the model to talk to.
            if matches!(hook.when, When::Prompt | When::Start | When::Compact) {
                self.context.extend(said(out));
            }
            return;
        };
        // Whatever these say comes too late, or has nobody to go to.
        if matches!(hook.when, When::End | When::Notify) {
            return;
        }
        let text = |v: &Value| v.as_str().and_then(said);
        if hook.when != When::Compact {
            self.notices.extend(text(&json["systemMessage"]));
        }
        if json["continue"] == false && hook.when != When::Compact {
            let why = text(&json["stopReason"]).unwrap_or_else(|| "A hook ended the run.".into());
            self.stop.get_or_insert(why);
        }
        let own = &json["hookSpecificOutput"];
        match (hook.when, text(&own["additionalContext"])) {
            (When::AgentFinish, Some(more)) => self.refuse(hook.when, more),
            (_, more) => self.context.extend(more),
        }
        let decision = own["permissionDecision"]
            .as_str()
            .or(json["decision"].as_str());
        let why = text(&own["permissionDecisionReason"]).or_else(|| text(&json["reason"]));
        let name = line(&hook.line(), 80);
        match decision {
            Some("deny" | "block") => {
                self.refuse(
                    hook.when,
                    why.unwrap_or_else(|| format!("The hook `{name}` refused this.")),
                );
            }
            Some("ask") if hook.when == When::BeforeTool => {
                self.ask.get_or_insert(
                    why.unwrap_or_else(|| format!("The hook `{name}` wants you to decide.")),
                );
            }
            // "allow" changes nothing: a hook cannot answer a question that is the user's.
            _ => {}
        }
        if let (Moment::BeforeTool { call }, new @ Value::Object(_)) =
            (moment, &own["updatedInput"])
        {
            match translate_back(call, new, &places.project) {
                Some(args) if self.args.is_none() => self.args = Some(args),
                Some(_) => self.notices.push(format!(
                    "The hook `{name}` changed what another hook had changed; the first one counts."
                )),
                None => self.notices.push(format!(
                    "The hook `{name}` gave arguments that are not valid."
                )),
            }
        }
    }
}
