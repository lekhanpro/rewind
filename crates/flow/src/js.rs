//! Runs a script. It can ask for agents and say things, and nothing else: no files, no network, no clock, no chance.
//!
//! QuickJS was chosen over Boa: it can limit memory and break off endless loops, which Boa cannot, and it is a tenth of
//! the size. What it cannot break off is one long step inside the engine, such as a search; see `player` for that.

use crate::script::{Script, ScriptError};
use rquickjs::context::{EvalOptions, intrinsic};
use rquickjs::function::Args;
use rquickjs::{
    Array, Context, Ctx, Exception, Function, Object, Persistent, Runtime, Value as Js,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const STACK: usize = 1 << 20;
/// The thread a script runs on has to have more than that.
pub const THREAD_STACK: usize = 4 << 20;
/// Lines a script can log, so that a loop does not fill the screen, and characters in each.
const MAX_SAID: u32 = 10_000;
const MAX_LINE: usize = 4_000;
/// All prompts and the result together, in bytes. They are kept outside of the script's own memory.
const MAX_SENT: usize = if cfg!(test) { 2 << 20 } else { 64 << 20 };

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Limits {
    pub memory: usize,
    /// How long it may go on without waiting for anything.
    pub busy: Duration,
    /// For the whole run.
    pub agents: u32,
    /// For one `parallel()` or `pipeline()`.
    pub items: u32,
}

/// What a script asks for, in the order it did.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Call {
    Agent {
        id: u32,
        ask: Ask,
    },
    Join {
        id: u32,
        branch: String,
    },
    Phase {
        title: String,
        inside: Option<String>,
    },
    Log {
        text: String,
        inside: Option<String>,
    },
    /// An error that became null inside `parallel()` or `pipeline()`.
    Caught(ScriptError),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Ask {
    pub prompt: String,
    pub label: String,
    pub phase: Option<String>,
    /// The name of the inner workflow it belongs to.
    pub inside: Option<String>,
    pub schema: Option<Value>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub kind: Option<String>,
    pub branch: Option<String>,
    /// What it does to files is thrown away.
    pub discard: bool,
}

pub type End = Result<Value, ScriptError>;
/// Finds an inner workflow by name, or by path when true.
pub type Find = Box<dyn Fn(&str, bool) -> anyhow::Result<Script>>;

pub struct Machine {
    settle: Persistent<Function<'static>>,
    cx: Context,
    _rt: Runtime,
    state: Rc<State>,
    limits: Limits,
}

struct State {
    calls: RefCell<Vec<Call>>,
    end: RefCell<Option<End>>,
    scripts: RefCell<HashMap<String, Arc<str>>>,
    main: String,
    find: Find,
    next: Cell<u32>,
    agents: Cell<u32>,
    said: Cell<u32>,
    sent: Cell<usize>,
    ignored: RefCell<Vec<String>>,
    /// All that ever were in `ignored`.
    told: RefCell<HashSet<String>>,
    max_agents: u32,
    deadline: Cell<Instant>,
    late: Cell<bool>,
}

impl Machine {
    /// Starts the script and lets it run until it waits. `stop` breaks it off from another thread.
    pub fn start(
        script: &Script,
        args: Option<&Value>,
        budget: Option<u64>,
        limits: Limits,
        find: Find,
        stop: Arc<AtomicBool>,
    ) -> Result<Machine, ScriptError> {
        let internal = |e: rquickjs::Error| ScriptError {
            message: format!("The script engine could not start: {e}"),
            ..ScriptError::at(&script.file, "", 0, "")
        };
        let state = Rc::new(State {
            calls: Default::default(),
            end: Default::default(),
            scripts: Default::default(),
            main: script.file.clone(),
            find,
            next: Cell::new(0),
            agents: Cell::new(0),
            said: Cell::new(0),
            sent: Cell::new(0),
            ignored: Default::default(),
            told: Default::default(),
            max_agents: limits.agents,
            deadline: Cell::new(Instant::now() + limits.busy),
            late: Cell::new(false),
        });
        let rt = Runtime::new().map_err(internal)?;
        rt.set_memory_limit(limits.memory);
        rt.set_max_stack_size(STACK);
        let watch = state.clone();
        rt.set_interrupt_handler(Some(Box::new(move || {
            let late = Instant::now() >= watch.deadline.get();
            watch.late.set(watch.late.get() || late);
            late || stop.load(Ordering::Relaxed)
        })));
        let cx = Context::builder()
            .with::<(
                intrinsic::Date,
                intrinsic::Eval,
                intrinsic::RegExpCompiler,
                intrinsic::RegExp,
                intrinsic::Json,
                intrinsic::Proxy,
                intrinsic::MapSet,
                intrinsic::Promise,
            )>()
            .build(&rt)
            .map_err(internal)?;
        let settle = cx.with(|cx| -> Result<_, ScriptError> {
            let begin = || -> rquickjs::Result<(Function, Function)> {
                let prelude: Function = eval(&cx, include_str!("prelude.js").into(), "workflow")?;
                let s = state.clone();
                let host = Function::new(cx.clone(), move |kind: String, payload: String| {
                    let answer = match s.told(&kind, &payload) {
                        Ok(id) => json!({"id": id}),
                        Err(e) => json!({"error": format!("{e:#}")}),
                    };
                    answer.to_string()
                })?;
                let s = state.clone();
                let load = Function::new(cx.clone(), move |cx, which: String, path: bool| {
                    load(cx, &s, &which, path)
                })?;
                let total = budget.map(|b| b as f64);
                let both: Array = prelude.call((host, load, total, limits.items))?;
                Ok((both.get(0)?, both.get(1)?))
            };
            let (main, settle) = begin().map_err(internal)?;
            let run = || {
                let make = compile(&cx, &state, script)?;
                let args = match args {
                    Some(v) => cx.json_parse(v.to_string())?,
                    None => Js::new_undefined(cx.clone()),
                };
                main.call::<_, ()>((make, args))
            };
            if run().is_err() {
                let error = state.error(&cx.catch());
                return Err(state.broken_off(&error, limits).unwrap_or(error));
            }
            Ok(Persistent::save(&cx, settle))
        })?;
        let mut machine = Machine {
            settle,
            cx,
            _rt: rt,
            state,
            limits,
        };
        machine.go();
        Ok(machine)
    }

    /// Answers a call and lets the script run until it waits again. `spent` is what `budget.spent()` says from now on.
    pub fn settle(&mut self, id: u32, answer: &Result<Value, String>, spent: u64) {
        if self.state.end.borrow().is_some() {
            return;
        }
        self.state.deadline.set(Instant::now() + self.limits.busy);
        self.cx.with(|cx| {
            let json = match answer {
                Ok(value) => value.to_string(),
                Err(why) => Value::from(why.as_str()).to_string(),
            };
            let settle = self.settle.clone().restore(&cx);
            let done = settle.and_then(|settle| {
                let mut args = Args::new(cx.clone(), 4);
                args.push_arg(id)?;
                args.push_arg(answer.is_ok())?;
                args.push_arg(json)?;
                args.push_arg(spent as f64)?;
                settle.call_arg::<()>(args)
            });
            if done.is_err() {
                let error = self.state.error(&cx.catch());
                let error = self.state.broken_off(&error, self.limits).unwrap_or(error);
                *self.state.end.borrow_mut() = Some(Err(error));
            }
        });
        self.go();
    }

    fn go(&mut self) {
        self.cx.with(|cx| {
            while let Err(e) = cx.drain_jobs() {
                let error = e.into_value(&cx).map(|v| self.state.error(&v));
                // Other errors belong to a promise, and the script hears of them there.
                let end = error
                    .ok()
                    .and_then(|e| self.state.broken_off(&e, self.limits));
                if let Some(end) = end {
                    *self.state.end.borrow_mut() = Some(Err(end));
                    return;
                }
            }
        });
    }

    pub fn calls(&mut self) -> Vec<Call> {
        self.state.calls.take()
    }

    /// Options of `agent()` that do nothing here. Each is told once.
    pub fn ignored(&mut self) -> Vec<String> {
        self.state.ignored.take()
    }

    pub fn end(&mut self) -> Option<End> {
        self.state.end.take()
    }
}

fn eval<'js, T: rquickjs::FromJs<'js>>(
    cx: &Ctx<'js>,
    source: String,
    file: &str,
) -> rquickjs::Result<T> {
    let mut options = EvalOptions::default();
    options.strict = false;
    options.filename = Some(file.into());
    cx.eval_with_options(source, options)
}

/// A function that makes the function that runs the script. In this way the script can use its own names for what it is
/// given, and has top-level `await` and `return`.
fn compile<'js>(cx: &Ctx<'js>, state: &State, script: &Script) -> rquickjs::Result<Function<'js>> {
    let source = script.source.clone();
    state
        .scripts
        .borrow_mut()
        .insert(script.file.clone(), source);
    const GIVEN: &str =
        "agent, parallel, pipeline, phase, log, budget, workflow, join, console, args";
    // The first line keeps its number, and a comment at the end does no harm.
    let source = format!("(({GIVEN}) => async () => {{{}\n}})", script.body());
    eval(cx, source, &script.file)
}

fn load<'js>(
    cx: Ctx<'js>,
    state: &State,
    which: &str,
    path: bool,
) -> rquickjs::Result<Object<'js>> {
    let mut script = match (state.find)(which, path) {
        Ok(script) => script,
        Err(e) => return Err(Exception::throw_message(&cx, &format!("{e:#}"))),
    };
    if state
        .scripts
        .borrow()
        .get(&script.file)
        .is_some_and(|s| *s != script.source)
    {
        // Two folders can have files of the same name.
        script.file = format!("{}/{}", script.meta.name, script.file);
    }
    let make = match compile(&cx, state, &script) {
        Ok(make) => make,
        Err(_) => {
            let error = state.error(&cx.catch());
            return Err(Exception::throw_message(&cx, &error.to_string()));
        }
    };
    let out = Object::new(cx)?;
    out.set("make", make)?;
    out.set("name", script.meta.name)?;
    Ok(out)
}

#[derive(Deserialize)]
struct Told {
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    opts: serde_json::Map<String, Value>,
    phase: Option<String>,
    inside: Option<String>,
    #[serde(default)]
    title: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    branch: String,
    #[serde(default)]
    result: Value,
    #[serde(default)]
    message: String,
    #[serde(default)]
    stack: String,
}

/// Cutting a text in JavaScript can leave half of a character, such as an emoji. JSON has such a half as an escape, which
/// is no text for anybody else, so the usual sign for it takes its place.
fn whole(json: &str) -> Cow<'_, str> {
    if !json.contains("\\ud") {
        return json.into();
    }
    // The number after `\u` at this place, when it is such a half.
    let half = |at: usize| {
        let code = json.get(at..at + 6)?.strip_prefix("\\u")?;
        let code = u16::from_str_radix(code, 16).ok()?;
        (0xD800..0xE000).contains(&code).then_some(code)
    };
    let mut out = String::with_capacity(json.len());
    let mut from = 0;
    while let Some(at) = json[from..].find('\\').map(|n| from + n) {
        out.push_str(&json[from..at]);
        let first = half(at);
        let pair = first.is_some_and(|c| c < 0xDC00) && half(at + 6).is_some_and(|c| c >= 0xDC00);
        let (text, len) = match (first, pair) {
            (_, true) => (&json[at..at + 12], 12),
            (Some(_), false) => ("\u{fffd}", 6),
            // With what it escapes, so that a backslash is not taken for the beginning of another escape.
            (None, _) => (&json[at..at + 2], 2),
        };
        out.push_str(text);
        from = at + len;
    }
    out.push_str(&json[from..]);
    out.into()
}

impl State {
    fn told(&self, kind: &str, payload: &str) -> anyhow::Result<u32> {
        // An error is always heard.
        if matches!(kind, "agent" | "join" | "end") {
            self.sent.set(self.sent.get() + payload.len());
            anyhow::ensure!(
                self.sent.get() <= MAX_SENT,
                "the prompts and the result of a workflow can have {} MB in all",
                MAX_SENT >> 20
            );
        }
        let t: Told = serde_json::from_str(&whole(payload))?;
        let inside = t.inside.clone();
        let call = match kind {
            "end" => {
                *self.end.borrow_mut() = Some(Ok(t.result));
                return Ok(0);
            }
            "fail" => {
                *self.end.borrow_mut() = Some(Err(self.found(t.message, &t.stack)));
                return Ok(0);
            }
            "agent" => {
                let ask = self.ask(t)?;
                anyhow::ensure!(
                    self.agents.get() < self.max_agents,
                    "one workflow can start {} agents at most",
                    self.max_agents
                );
                self.agents.set(self.agents.get() + 1);
                let id = self.id();
                self.calls.borrow_mut().push(Call::Agent { id, ask });
                return Ok(id);
            }
            "join" => {
                let id = self.id();
                self.calls.borrow_mut().push(Call::Join {
                    id,
                    branch: t.branch,
                });
                return Ok(id);
            }
            "phase" => Call::Phase {
                title: t.title.chars().take(MAX_LINE).collect(),
                inside,
            },
            "log" => Call::Log {
                text: t.text.chars().take(MAX_LINE).collect(),
                inside,
            },
            _ => Call::Caught(self.found(t.message, &t.stack)),
        };
        // Too much of it is left out, which is no reason to break off.
        if self.said.get() < MAX_SAID {
            self.said.set(self.said.get() + 1);
            self.calls.borrow_mut().push(call);
        }
        Ok(0)
    }

    fn id(&self) -> u32 {
        self.next.set(self.next.get() + 1);
        self.next.get()
    }

    fn ask(&self, t: Told) -> anyhow::Result<Ask> {
        let mut ask = Ask {
            prompt: t.prompt,
            phase: t.phase,
            inside: t.inside,
            ..Ask::default()
        };
        anyhow::ensure!(
            !ask.prompt.trim().is_empty(),
            "the prompt of agent() is empty"
        );
        for (name, value) in t.opts {
            if value.is_null() {
                continue;
            }
            let text = || match &value {
                Value::String(s) if !s.trim().is_empty() => Ok(s.trim().to_string()),
                other => anyhow::bail!("`{name}` of agent() has to be text, not {other}"),
            };
            match &*name {
                "label" => ask.label = text()?,
                "phase" => ask.phase = Some(text()?),
                "model" => ask.model = Some(text()?),
                "effort" => ask.effort = Some(text()?),
                "agentType" => ask.kind = Some(text()?),
                "branch" => ask.branch = Some(text()?),
                "schema" => {
                    crate::schema::Shape::new(&value)?;
                    ask.schema = Some(value);
                }
                "keep" => match value {
                    Value::Bool(keep) => ask.discard = !keep,
                    other => {
                        anyhow::bail!("`keep` of agent() has to be true or false, not {other}")
                    }
                },
                // Every agent has files of its own anyway.
                "isolation" => {}
                _ => {
                    if self.told.borrow_mut().insert(name.clone()) {
                        self.ignored.borrow_mut().push(name);
                    }
                }
            }
        }
        if ask.label.is_empty() {
            let first = ask
                .prompt
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or_default()
                .trim();
            ask.label = first.chars().take(48).collect();
            if ask.label.len() < first.len() {
                ask.label.push('…');
            }
        }
        Ok(ask)
    }

    fn error(&self, value: &Js) -> ScriptError {
        let Some(e) = value.as_exception() else {
            return self.place(&self.main, 0, format!("The script threw {value:?}"));
        };
        let name: Option<String> = e.as_object().get("name").ok();
        let message = e.message().unwrap_or_default();
        let message = match name.as_deref() {
            None | Some("Error") => message,
            Some(name) => format!("{name}: {message}"),
        };
        self.found(message, &e.stack().unwrap_or_default())
    }

    /// What to say when the script did not end by itself.
    fn broken_off(&self, error: &ScriptError, limits: Limits) -> Option<ScriptError> {
        if !error.message.contains("interrupted") {
            return None;
        }
        // QuickJS only knows the last place before the loop where something was called. When it knows none it says the
        // first line, which is `meta`.
        let place = error.line > 1;
        let message = match self.late.get() {
            true => format!(
                "The script ran for {} seconds without waiting for an agent. Look for an endless loop{}.",
                limits.busy.as_secs_f32(),
                if place {
                    " here or after this line"
                } else {
                    ""
                }
            ),
            false => "The script was stopped.".into(),
        };
        if !place {
            return Some(self.place(&error.file, 0, message));
        }
        Some(ScriptError {
            message,
            ..error.clone()
        })
    }

    /// The place is the innermost one that is in a script and not in what surrounds it.
    fn found(&self, mut message: String, stack: &str) -> ScriptError {
        // With no memory left, there is none for the error either.
        if message == "null" {
            message = "null was thrown, as happens when a script is out of memory".into();
        }
        if let Some((cut, _)) = message.char_indices().nth(MAX_LINE) {
            message.truncate(cut);
        }
        let scripts = self.scripts.borrow();
        for frame in stack.lines() {
            let place = frame
                .trim()
                .rsplit_once('(')
                .map_or(frame.trim(), |(_, p)| p);
            let place = place.trim_start_matches("at ").trim_end_matches(')');
            let mut parts = place.rsplitn(3, ':');
            let (_column, line, file) = (parts.next(), parts.next(), parts.next());
            let line = line.and_then(|l| l.parse().ok());
            if let (Some(line), Some(file)) = (line, file)
                && scripts.contains_key(file)
            {
                drop(scripts);
                return self.place(file, line, message);
            }
        }
        drop(scripts);
        self.place(&self.main, 0, message)
    }

    fn place(&self, file: &str, line: u32, message: String) -> ScriptError {
        let scripts = self.scripts.borrow();
        let source = scripts.get(file).cloned().unwrap_or_default();
        // The function around the script ends a line after it.
        let line = line.min(source.lines().count() as u32);
        ScriptError::at(file, &source, line, message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: Limits = Limits {
        memory: 32 << 20,
        busy: Duration::from_millis(300),
        agents: 20,
        items: 100,
    };

    fn script(body: &str) -> Script {
        let head = "export const meta = { name: 't', description: 'd' }\n";
        Script::parse("t.js", &format!("{head}{body}")).unwrap()
    }

    fn start(body: &str) -> Result<Machine, ScriptError> {
        let find: Find = Box::new(|which, path| {
            anyhow::ensure!(!path, "no paths");
            match which {
                "child" => Ok(Script::parse(
                    "child.js",
                    "export const meta = { name: 'child', description: 'd' }\nphase('in')\nconst x = await agent('child ' + args.n)\nargs.n = 9\nif (x === 'bad') await workflow('child')\nreturn { x }",
                )?),
                "broken" => Ok(Script::parse(
                    "broken.js",
                    "export const meta = { name: 'b', description: 'd' }\n\nlet = = 1",
                )?),
                _ => anyhow::bail!("There is no workflow `{which}`."),
            }
        });
        let args = json!({"list": [1, 2]});
        Machine::start(
            &script(body),
            Some(&args),
            Some(100),
            LIMITS,
            find,
            Default::default(),
        )
    }

    /// Answers each agent with its prompt in capitals, and `fail` with an error.
    fn run(body: &str) -> (End, Vec<Call>) {
        let mut m = match start(body) {
            Ok(m) => m,
            Err(e) => return (Err(e), vec![]),
        };
        let mut all = vec![];
        let mut open = std::collections::VecDeque::new();
        loop {
            for call in m.calls() {
                if let Call::Agent { id, ask } = &call {
                    open.push_back((*id, ask.prompt.clone()));
                }
                all.push(call);
            }
            if let Some(end) = m.end() {
                return (end, all);
            }
            let (id, prompt) = open.pop_front().expect("the script waits for nothing");
            let answer = match &*prompt {
                "fail" => Err("it failed".to_string()),
                "null" => Ok(Value::Null),
                _ => Ok(prompt.to_uppercase().into()),
            };
            m.settle(id, &answer, id as u64 * 10);
        }
    }

    fn error(body: &str) -> String {
        run(body).0.unwrap_err().to_string()
    }

    #[test]
    fn runs_agents_and_gives_the_result() {
        let (end, calls) = run(
            "phase('One')\nconst a = await agent('a', { label: 'first', schema: { type: 'object' }, model: 'm', effort: 'low', agentType: 'worker', branch: 'b', isolation: 'worktree' })\nphase('Two')\nconst rest = await parallel([() => agent('null'), () => agent('c', { phase: 'Own' })])\nlog('spent', budget.spent(), { of: budget.total }, budget.remaining())\nreturn { a, rest, args, name: meta.name }",
        );
        assert_eq!(
            end.unwrap(),
            json!({"a": "A", "rest": [null, "C"], "args": {"list": [1, 2]}, "name": "t"})
        );
        let asks: Vec<_> = calls
            .iter()
            .filter_map(|c| match c {
                Call::Agent { ask, .. } => Some(ask),
                _ => None,
            })
            .collect();
        assert_eq!(asks[0].label, "first");
        assert_eq!(asks[0].kind.as_deref(), Some("worker"));
        assert_eq!(asks[0].branch.as_deref(), Some("b"));
        let phases: Vec<_> = asks.iter().map(|a| a.phase.as_deref().unwrap()).collect();
        assert_eq!(phases, ["One", "Two", "Own"]);
        assert!(calls.contains(&Call::Log {
            text: "spent 30 {\"of\":100} 70".into(),
            inside: None
        }));
    }

    #[test]
    fn a_pipeline_has_no_barrier_and_drops_what_throws() {
        let (end, calls) = run(
            "return await pipeline(['a', 'fail', 'c'], (x, item, i) => agent(x), (r, item, i) => { if (item === 'c') null.x; return agent(`${r} ${item} ${i}`) })",
        );
        assert_eq!(end.unwrap(), json!(["A A 0", null, null]));
        let prompts: Vec<_> = calls
            .iter()
            .filter_map(|c| match c {
                Call::Agent { ask, .. } => Some(&*ask.prompt),
                _ => None,
            })
            .collect();
        assert_eq!(prompts, ["a", "fail", "c", "A a 0"]);
        let caught: Vec<_> = calls
            .iter()
            .filter_map(|c| match c {
                Call::Caught(e) => Some((e.line, &*e.message)),
                _ => None,
            })
            .collect();
        assert_eq!(caught[0], (2, "it failed"));
        assert!(
            caught[1].0 == 2 && caught[1].1.starts_with("TypeError"),
            "{caught:?}"
        );
    }

    #[test]
    fn a_later_stage_does_not_wait_for_other_items() {
        let mut m =
            start("return await pipeline(['a', 'b'], x => agent(x), x => agent(x + '2'))").unwrap();
        let first = m.calls();
        assert_eq!(first.len(), 2);
        m.settle(2, &Ok("b".into()), 0);
        assert!(matches!(&m.calls()[..], [Call::Agent { ask, .. }] if ask.prompt == "b2"));
    }

    #[test]
    fn errors_show_the_line() {
        assert_eq!(
            error("\n\nlog(missing)"),
            "t.js:4: ReferenceError: missing is not defined\n  4 | log(missing)"
        );
        assert_eq!(
            error("const a = await agent('x')\nreturn a.b.c"),
            "t.js:3: TypeError: cannot read property 'c' of undefined\n  3 | return a.b.c"
        );
        assert_eq!(
            error("await agent('x')\n\nawait agent('fail')"),
            "t.js:4: it failed\n  4 | await agent('fail')"
        );
        assert!(
            error("const x: string = 1").starts_with("t.js:2: SyntaxError"),
            "{}",
            error("const x: string = 1")
        );
        assert!(
            error("const a = [1,\n2\nlog(1)").starts_with("t.js:4: SyntaxError"),
            "{}",
            error("const a = [1,\n2\nlog(1)")
        );
        assert!(error("throw 'just text'").contains("just text"));
        assert!(error("await agent('')").contains("t.js:2: the prompt of agent() is empty"));
        assert!(error("await agent({})").contains("has to be text"));
        assert!(error("await agent('x', { schema: { type: 'object', required: ['a'], additionalProperties: false } })").contains("t.js:2: the schema contradicts itself"));
        assert!(
            error("await agent('x', { model: 3 })")
                .contains("`model` of agent() has to be text, not 3")
        );
        assert!(error("await parallel([agent('x')])").contains("write () => agent"));
        assert!(error("await pipeline({}, x => x)").contains("needs a list first"));
        assert!(
            error("await parallel(Array(101).fill(() => 1))")
                .contains("100 items at most, and got 101")
        );
        assert!(error("for (;;) await agent('x')").contains("20 agents at most"));
        assert!(error("const a = {}; a.a = a; return a").contains("circular"));
    }

    #[test]
    fn failures_can_be_caught() {
        let (end, _) = run(
            "const a = await agent('fail').catch(e => e.message)\nconst b = await agent('').catch(() => 'empty')\nreturn [a, b]",
        );
        assert_eq!(end.unwrap(), json!(["it failed", "empty"]));
    }

    #[test]
    fn nothing_reaches_outside() {
        for name in [
            "process",
            "require",
            "fetch",
            "setTimeout",
            "WebAssembly",
            "std",
            "os",
            "performance",
            "SharedArrayBuffer",
            "WeakRef",
            "host",
            "load",
            "Deno",
        ] {
            assert_eq!(
                run(&format!("return typeof {name}")).0.unwrap(),
                "undefined",
                "{name}"
            );
        }
        assert!(run("return (await import('std')).x").0.is_err());
        for now in [
            "Date.now()",
            "new Date()",
            "Date()",
            "new Date(0).constructor.now()",
            "Reflect.construct(Date, [])",
        ] {
            let e = error(&format!("return {now}"));
            assert!(
                e.starts_with("t.js:2: The current time gives something else each time"),
                "{e}"
            );
        }
        assert!(error("return Math.random()").contains("t.js:2: A random number"));
        assert_eq!(run("return [new Date(5).getTime(), new Date('2026-01-02') instanceof Date, Date.UTC(1970, 0)]").0.unwrap(), json!([5, true, 0]));
    }

    #[test]
    fn endless_loops_and_too_much_memory_end() {
        for body in [
            "\nwhile (true) {}",
            "try { while (true) {} } catch { return 1 }",
            "for (;;) await null",
            "for (;;) { try { await agent('') } catch {} }",
            "await agent('x')\nfor (;;) {}",
            "return /(a+)+$/.test('a'.repeat(40) + 'b')",
            "return [1].map(() => { for (;;) {} })",
            "const f = async () => { await null; f(); await f() }; await f()",
        ] {
            let began = Instant::now();
            let e = error(body);
            assert!(
                e.contains("Look for an endless loop") || e.contains("out of memory"),
                "{body}: {e}"
            );
            assert!(began.elapsed() < Duration::from_secs(5), "{body}");
        }
        assert!(
            error("const a = []\nwhile (true) {\n  a.at(0)\n}")
                .starts_with("t.js:4: The script ran for 0.3 seconds")
        );
        assert!(
            error("const a = []; for (;;) a.push('x'.repeat(1e5) + a.length)")
                .contains("out of memory")
        );
        assert!(error("const f = () => f() + 1; f()").contains("call stack"));
    }

    #[test]
    fn another_thread_can_stop_it() {
        let stop = Arc::new(AtomicBool::new(false));
        let other = stop.clone();
        let limits = Limits {
            busy: Duration::from_secs(60),
            ..LIMITS
        };
        // Once the script is at work.
        let find: Find = Box::new(move |_, _| {
            let other = other.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                other.store(true, Ordering::Relaxed);
            });
            anyhow::bail!("none")
        });
        let body = script("workflow('x').catch(() => {}); for (;;) {}");
        let m = Machine::start(&body, None, None, limits, find, stop);
        assert!(m.err().unwrap().message.contains("stopped"));
    }

    #[test]
    fn inner_workflows() {
        let (end, calls) = run(
            "const args2 = { n: 1 }\nconst r = await workflow('child', args2)\nawait agent('after')\nreturn [r, args2]",
        );
        assert_eq!(end.unwrap(), json!([{"x": "CHILD 1"}, {"n": 1}]));
        let asks: Vec<_> = calls
            .iter()
            .filter_map(|c| match c {
                Call::Agent { ask, .. } => Some((ask.inside.as_deref(), ask.phase.as_deref())),
                _ => None,
            })
            .collect();
        assert_eq!(asks, [(Some("child"), Some("in")), (None, None)]);
        assert_eq!(
            error("await workflow('nope')"),
            "t.js:2: There is no workflow `nope`.\n  2 | await workflow('nope')"
        );
        let e = error("await workflow('broken')");
        assert!(e.contains("broken.js:3: SyntaxError"), "{e}");
        assert!(error("await workflow({ scriptPath: 'x' })").contains("no paths"));
        assert!(error("await workflow('child', null)").starts_with("child.js:3: TypeError"));
    }

    #[test]
    fn half_an_emoji_harms_nothing() {
        let cut = "'Found: 😀😀😀'.slice(0, 8)";
        let (end, calls) = run(&format!(
            "log({cut}); phase({cut})\nawait agent({cut}, {{ label: {cut} }})\nreturn {{ [{cut}]: {cut}, whole: '😀 \\\\ud83d' }}"
        ));
        assert_eq!(
            end.unwrap(),
            json!({"Found: \u{fffd}": "Found: \u{fffd}", "whole": "😀 \\ud83d"})
        );
        let said = |c: &Call| match c {
            Call::Log { text, .. } => text.clone(),
            Call::Phase { title, .. } => title.clone(),
            Call::Agent { ask, .. } => ask.prompt.clone() + &ask.label,
            other => panic!("{other:?}"),
        };
        let said: Vec<_> = calls.iter().map(said).collect();
        assert_eq!(said[0], "Found: \u{fffd}");
        assert_eq!(said[1], said[0]);
        assert_eq!(said[2], format!("{0}{0}", said[0]));
        assert!(error(&format!("throw new Error({cut})")).contains("t.js:2: Found: \u{fffd}"));
        assert_eq!(
            whole(r#""\ud83d\ude00\\ud83d\ude00\ud83d""#),
            "\"\\ud83d\\ude00\\\\ud83d\u{fffd}\u{fffd}\""
        );
    }

    #[test]
    fn a_result_that_cannot_be_used_says_why() {
        let deep = "let a = 1\nfor (let i = 0; i < 300; i++) a = [a]\nreturn a";
        assert!(error(deep).contains("recursion limit"), "{}", error(deep));
        // Agents that were refused became null, and the result still has no room.
        let e = error(
            "await parallel(Array(9).fill(() => agent('x'.repeat(3e5)).then(() => 1)))\nreturn 'x'.repeat(3e5)",
        );
        assert!(
            e.contains("the prompts and the result of a workflow can have 2 MB in all"),
            "{e}"
        );
    }

    #[test]
    fn unknown_options_are_told_once() {
        let mut m =
            start("agent('a', { stallMs: 5 }); agent('b', { stallMs: 5, color: null })").unwrap();
        assert_eq!(m.ignored(), ["stallMs"]);
        assert!(m.ignored().is_empty());
        assert_eq!(m.calls().len(), 2);
    }

    #[test]
    fn a_script_can_use_the_names_itself() {
        assert_eq!(
            run("const log = 1, args = [2]\nreturn log + args[0] // the end")
                .0
                .unwrap(),
            3
        );
    }
}
