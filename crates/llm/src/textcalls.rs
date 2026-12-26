//! Tool calls and thoughts that arrive as plain text, because the server does not know the model's own format. That is
//! common for open models on Ollama, vLLM and llama.cpp.
//!
//! Acting on a call that nobody meant is worse than missing one, so this is strict. The text must end with the calls,
//! outside of code, in one of the formats below, for a tool that was offered. Everything else stays text:
//!
//! - Hermes and Qwen: `<tool_call>{"name": "f", "arguments": {}}</tool_call>`
//! - Qwen Coder and Qwen 3.5 or later: `<tool_call><function=f><parameter=x>1</parameter></function></tool_call>`
//! - Llama: `{"name": "f", "parameters": {}}` as the whole message, maybe after `<|python_tag|>` or in a code block,
//!   `<function=f>{}</function>`, and `[f(x=1)]`
//! - Mistral: `[TOOL_CALLS][{"name": "f", "arguments": {}}]`, and the newer `[TOOL_CALLS]f[ARGS]{}`
//! - DeepSeek: `<｜tool▁calls▁begin｜>` and what follows it, and from version 3.2 `<｜DSML｜tool_calls>`

use rw_core::{Delta, ToolSpec};
use serde_json::{Map, Value};

const THINK: (&str, &str) = ("<think>", "</think>");
const HERMES: (&str, &str) = ("<tool_call>", "</tool_call>");
const FUNCTION: (&str, &str) = ("<function=", "</function>");
const CALLS: (&str, &str) = ("<｜tool▁calls▁begin｜>", "<｜tool▁calls▁end｜>");
const CALL: (&str, &str) = ("<｜tool▁call▁begin｜>", "<｜tool▁call▁end｜>");
const SEPARATOR: &str = "<｜tool▁sep｜>";
const DSML: &str = "<｜DSML｜";
const MISTRAL: &str = "[TOOL_CALLS]";
/// Where calls may begin after other text. The ones that people would write about must start a line.
const OPENERS: [(&str, bool); 6] = [
    (HERMES.0, true),
    (FUNCTION.0, true),
    (CALLS.0, false),
    (CALL.0, false),
    (DSML, false),
    (MISTRAL, false),
];
/// Marks that end a turn, when the server lets them through.
const ENDS: [&str; 7] = [
    "<|eom_id|>",
    "<|eot_id|>",
    "<|im_end|>",
    "<|end_of_text|>",
    "<|python_end|>",
    "<｜end▁of▁sentence｜>",
    "</s>",
];

pub(crate) type Call = (String, Value);

/// Passes text on as it streams, except for what may turn out to be a call.
#[derive(Default)]
pub(crate) struct Filter {
    tools: Vec<ToolSpec>,
    /// What came before it was clear whether the text begins with thoughts.
    start: String,
    phase: Phase,
    text: String,
    /// How much of `text` has been passed on.
    out: usize,
    /// Where calls begin, once that is clear.
    call: Option<usize>,
}

#[derive(Default, PartialEq)]
enum Phase {
    #[default]
    Start,
    Thinking,
    Text,
}

impl Filter {
    pub fn new(tools: &[ToolSpec]) -> Self {
        Self {
            tools: tools.to_vec(),
            ..Self::default()
        }
    }

    pub fn push(&mut self, piece: &str, out: &mut Vec<Delta>) {
        if self.phase == Phase::Text {
            return self.say(piece, out);
        }
        self.start += piece;
        if self.phase == Phase::Start {
            let begun = self.start.trim_start();
            if let Some(rest) = begun.strip_prefix(THINK.0) {
                if rest.trim_start().is_empty() {
                    return;
                }
                self.start = rest.trim_start().to_string();
                self.phase = Phase::Thinking;
            } else if THINK.0.starts_with(begun) {
                return;
            } else {
                self.phase = Phase::Text;
                let text = std::mem::take(&mut self.start);
                return self.say(&text, out);
            }
        }
        if let Some((thought, text)) = self.start.split_once(THINK.1) {
            out.push(Delta::Thinking(thought.into()));
            let text = text.trim_start().to_string();
            self.phase = Phase::Text;
            self.start.clear();
            return self.say(&text, out);
        }
        let keep = overlap(&self.start, THINK.1);
        let thought: String = self.start.drain(..self.start.len() - keep).collect();
        out.push(Delta::Thinking(thought));
    }

    fn say(&mut self, piece: &str, out: &mut Vec<Delta>) {
        // The blank lines after a thought.
        let piece = match self.text.is_empty() {
            true => piece.trim_start_matches('\n'),
            false => piece,
        };
        self.text += piece;
        if self.tools.is_empty() {
            return self.pass(self.text.len(), out);
        }
        if self.call.is_none() {
            let safe = self.safe();
            self.pass(safe, out);
        }
    }

    fn pass(&mut self, to: usize, out: &mut Vec<Delta>) {
        if to > self.out {
            out.push(Delta::Text(self.text[self.out..to].into()));
            self.out = to;
        }
    }

    /// How far the text cannot be part of a call.
    fn safe(&mut self) -> usize {
        if self.out == 0 {
            match whole_message(&self.text, &self.tools) {
                Guess::Yes => {
                    self.call = Some(0);
                    return 0;
                }
                Guess::Maybe => return 0,
                Guess::No => {}
            }
        }
        let new = &self.text[self.out..];
        for (i, _) in new.match_indices(['<', '[']) {
            let (at, rest) = (self.out + i, &new[i..]);
            for (opener, line_start) in OPENERS {
                if !(rest.starts_with(opener) || opener.starts_with(rest)) {
                    continue;
                }
                if in_code(&self.text[..at]) || line_start && !starts_line(&self.text[..at]) {
                    continue;
                }
                if rest.starts_with(opener) {
                    self.call = Some(at);
                }
                return at;
            }
        }
        self.text.len()
    }

    /// The whole text without the calls, and the calls. Text that was held back but is no call is passed on now.
    pub fn finish(mut self, out: &mut Vec<Delta>) -> (String, Vec<Call>) {
        match self.phase {
            Phase::Start => {
                let text = std::mem::take(&mut self.start);
                self.say(&text, out);
            }
            Phase::Thinking => out.push(Delta::Thinking(std::mem::take(&mut self.start))),
            Phase::Text => {}
        }
        if let Some(at) = self.call
            && let Some(calls) = parse(&self.text[at..], &self.tools)
        {
            self.text.truncate(at);
            return (self.text, calls);
        }
        self.pass(self.text.len(), out);
        (self.text, vec![])
    }
}

/// How many bytes at the end of `text` could be the start of `mark`.
fn overlap(text: &str, mark: &str) -> usize {
    let fits = |n: &usize| mark.is_char_boundary(*n) && text.ends_with(&mark[..*n]);
    (1..mark.len()).rev().find(fits).unwrap_or(0)
}

fn starts_line(before: &str) -> bool {
    let line = before.rsplit('\n').next().unwrap_or_default();
    line.trim().is_empty()
}

fn in_code(before: &str) -> bool {
    let fences = before
        .lines()
        .filter(|l| l.trim_start().starts_with("```"))
        .count();
    let line = before.rsplit('\n').next().unwrap_or_default();
    fences % 2 == 1 || line.matches('`').count() % 2 == 1
}

#[derive(Debug, PartialEq)]
enum Guess {
    Yes,
    Maybe,
    No,
}

/// Whether the message begins like one that is nothing but calls.
fn whole_message(text: &str, tools: &[ToolSpec]) -> Guess {
    use Guess::*;
    let mut rest = text.trim_start();
    if rest.is_empty() {
        return Maybe;
    }
    for mark in ["<|python_tag|>", "<|python_start|>"] {
        if rest.starts_with(mark) {
            return Yes;
        }
        if mark.starts_with(rest) {
            return Maybe;
        }
    }
    if rest.starts_with('`') {
        let Some(inside) = rest.strip_prefix("```") else {
            return if "```".starts_with(rest) { Maybe } else { No };
        };
        let Some((language, inside)) = inside.split_once('\n') else {
            return if "json".starts_with(inside.trim_end()) {
                Maybe
            } else {
                No
            };
        };
        if !matches!(language.trim(), "" | "json") {
            return No;
        }
        rest = inside.trim_start();
        if rest.is_empty() {
            return Maybe;
        }
    }
    if let Some(inside) = rest.strip_prefix('[')
        && !inside.trim_start().starts_with(['{', '['])
    {
        let inside = inside.trim_start();
        let begins = |name: &str| {
            let after = inside.strip_prefix(name);
            match after.map(str::trim_start) {
                Some(after) if after.starts_with('(') => Yes,
                Some("") => Maybe,
                _ if name.starts_with(inside) => Maybe,
                _ => No,
            }
        };
        let guesses: Vec<_> = tools.iter().map(|t| begins(&t.name)).collect();
        return match guesses {
            g if g.contains(&Yes) => Yes,
            g if g.contains(&Maybe) => Maybe,
            _ => No,
        };
    }
    let rest = rest.strip_prefix('[').unwrap_or(rest).trim_start();
    let Some(key) = rest.strip_prefix('{') else {
        return if rest.is_empty() { Maybe } else { No };
    };
    let key = key.trim_start();
    let keys = [
        "\"name\"",
        "\"type\"",
        "\"function\"",
        "\"arguments\"",
        "\"parameters\"",
        "\"id\"",
    ];
    match key {
        k if keys.iter().any(|w| k.starts_with(w)) => Yes,
        k if keys.iter().any(|w| w.starts_with(k)) => Maybe,
        _ => No,
    }
}

/// Every call in `text`, if it holds calls and nothing else.
pub(crate) fn parse(text: &str, tools: &[ToolSpec]) -> Option<Vec<Call>> {
    let mut text = text.trim();
    while let Some(rest) = ENDS.iter().find_map(|e| text.strip_suffix(e)) {
        text = rest.trim_end();
    }
    let read = Reader { rest: text, tools };
    let calls = read
        .tagged()
        .or_else(|| read.deepseek())
        .or_else(|| read.dsml())
        .or_else(|| read.mistral())
        .or_else(|| read.llama())
        .or_else(|| read.python())?;
    (!calls.is_empty()).then_some(calls)
}

#[derive(Clone, Copy)]
struct Reader<'a> {
    rest: &'a str,
    tools: &'a [ToolSpec],
}

impl<'a> Reader<'a> {
    fn space(&mut self) {
        self.rest = self.rest.trim_start();
    }

    fn eat(&mut self, mark: &str) -> bool {
        let rest = self.rest.strip_prefix(mark);
        self.rest = rest.unwrap_or(self.rest);
        rest.is_some()
    }

    fn until(&mut self, mark: &str) -> Option<&'a str> {
        let (before, after) = self.rest.split_once(mark)?;
        self.rest = after;
        Some(before)
    }

    /// Up to an end mark that is followed by one of `next`, so that a value may hold the mark itself.
    fn value(&mut self, end: &str, next: &[&str]) -> Option<&'a str> {
        let fits = |i: &usize| {
            let after = self.rest[i + end.len()..].trim_start();
            next.iter().any(|n| after.starts_with(n))
        };
        let at = self.rest.match_indices(end).map(|m| m.0).find(fits)?;
        let value = &self.rest[..at];
        self.rest = &self.rest[at + end.len()..];
        Some(value)
    }

    fn json(&mut self) -> Option<Value> {
        let mut values = serde_json::Deserializer::from_str(self.rest).into_iter::<Value>();
        let value = values.next()?.ok()?;
        self.rest = &self.rest[values.byte_offset()..];
        Some(value)
    }

    fn tool(&self, name: &str) -> Option<&'a ToolSpec> {
        self.tools.iter().find(|t| t.name == name)
    }

    fn call(&self, name: &str, args: Value) -> Option<Call> {
        self.tool(name).map(|t| (t.name.clone(), args))
    }

    /// Without marks around it, a call must also fit the tool.
    fn fitting_call(&self, name: &str, args: Map<String, Value>) -> Option<Call> {
        let schema = &self.tool(name)?.schema;
        if let Some(known) = schema["properties"].as_object()
            && !args.keys().all(|k| known.contains_key(k))
        {
            return None;
        }
        let required = schema["required"].as_array().into_iter().flatten();
        let mut required = required.filter_map(Value::as_str);
        if !required.all(|k| args.contains_key(k)) {
            return None;
        }
        self.call(name, args.into())
    }

    /// A value that was written without quotes, as the type that the tool wants.
    fn typed(&self, tool: &str, key: &str, raw: &str) -> Value {
        let schema = self.tool(tool).map(|t| &t.schema["properties"][key]);
        let is_text = |s: &Value| {
            let kind = &s["type"];
            let text = |k: &Value| k == "string";
            text(kind) || kind.as_array().is_some_and(|k| k.iter().any(text))
        };
        if schema.is_none_or(|s| s.is_null() || is_text(s)) {
            return raw.into();
        }
        let parsed = serde_json::from_str(raw.trim());
        parsed.unwrap_or_else(|_| match raw.trim() {
            "True" => true.into(),
            "False" => false.into(),
            "None" => Value::Null,
            _ => raw.into(),
        })
    }

    fn tagged(mut self) -> Option<Vec<Call>> {
        let mut calls = vec![];
        while !self.rest.is_empty() {
            if self.eat(HERMES.0) {
                self.space();
                calls.push(if self.rest.starts_with(FUNCTION.0) {
                    self.function()?
                } else {
                    self.hermes()?
                });
                self.space();
                // Often the end mark counts as the end of the turn, and is left out.
                if !self.eat(HERMES.1) && !self.rest.is_empty() && !self.rest.starts_with(HERMES.0)
                {
                    return None;
                }
            } else {
                calls.push(self.function()?);
                self.space();
                self.eat(HERMES.1);
            }
            self.space();
        }
        Some(calls)
    }

    /// The model is told when its JSON is broken, as with any other call, if it is clear which tool it wanted.
    fn hermes(&mut self) -> Option<Call> {
        let start = self.rest;
        if !start.starts_with('{') {
            return None;
        }
        if let Some(value) = self.json() {
            let (name, args) = named(&value)?;
            return self.call(name, args.map_or_else(|| Map::new().into(), Value::Object));
        }
        let raw = match self.rest.split_once(HERMES.1) {
            Some((raw, _)) => raw,
            None => start,
        };
        self.rest = &start[raw.len()..];
        let (_, name) = raw.split_once("\"name\"")?;
        let name = name.trim_start().strip_prefix(':')?.trim_start();
        let (name, _) = name.strip_prefix('"')?.split_once('"')?;
        self.call(name, raw.trim_end().into())
    }

    fn function(&mut self) -> Option<Call> {
        if !self.eat(FUNCTION.0) {
            return None;
        }
        let name = self.until(">")?.trim();
        self.tool(name)?;
        self.space();
        let mut args = Map::new();
        if self.rest.starts_with('{') {
            args = self.json()?.as_object()?.clone();
            self.space();
        }
        while self.eat("<parameter=") {
            let key = self.until(">")?.trim();
            let value = self.value("</parameter>", &["<parameter=", FUNCTION.1])?;
            let value = value.strip_prefix('\n').unwrap_or(value);
            let value = value.strip_suffix('\n').unwrap_or(value);
            args.insert(key.into(), self.typed(name, key, value));
            self.space();
        }
        self.eat(FUNCTION.1).then_some(())?;
        self.call(name, args.into())
    }

    fn deepseek(mut self) -> Option<Vec<Call>> {
        let mut calls = vec![];
        self.eat(CALLS.0);
        self.space();
        while self.eat(CALL.0) {
            let head = self.until(SEPARATOR)?.trim();
            // Until version 3 the word "function" comes first, and the JSON is in a code block.
            let old = head == "function";
            let name = if old { self.until("\n")?.trim() } else { head };
            self.space();
            if old && !self.eat("```json") {
                return None;
            }
            self.space();
            let args = match self.json() {
                Some(args @ Value::Object(_)) => args,
                Some(_) => return None,
                None => {
                    let (raw, _) = self.rest.split_once(CALL.1)?;
                    self.rest = &self.rest[raw.len()..];
                    raw.trim().trim_end_matches("```").trim_end().into()
                }
            };
            self.space();
            if old {
                self.eat("```");
                self.space();
            }
            calls.push(self.call(name, args)?);
            if !self.eat(CALL.1) && !self.rest.is_empty() {
                return None;
            }
            self.space();
        }
        self.eat(CALLS.1);
        self.rest.trim().is_empty().then_some(calls)
    }

    /// Version 4.1 puts a space after the mark.
    fn eat_dsml(&mut self, start: &str, word: &str) -> bool {
        self.eat(&format!("{start}｜DSML｜{word}")) || self.eat(&format!("{start}｜DSML｜ {word}"))
    }

    fn dsml(mut self) -> Option<Vec<Call>> {
        const AROUND: [&str; 4] = ["function_calls>", "tool_calls>", "toolcalls>", "calls>"];
        let mut calls = vec![];
        let _ = AROUND.iter().any(|w| self.eat_dsml("<", w));
        self.space();
        while self.eat_dsml("<", "invoke name=\"") {
            let name = self.until("\"")?;
            self.space();
            self.eat(">").then_some(())?;
            self.space();
            let mut args = Map::new();
            while self.eat_dsml("<", "parameter name=\"") {
                let key = self.until("\"")?;
                let kind = self.until(">")?.trim();
                let value = ["</｜DSML｜parameter>", "</｜DSML｜ parameter>"];
                let end = value.iter().find(|e| self.rest.contains(**e))?;
                let next = [
                    "<｜DSML｜parameter",
                    "<｜DSML｜ parameter",
                    "</｜DSML｜invoke>",
                    "</｜DSML｜ invoke>",
                ];
                let value = self.value(end, &next)?;
                let value = match kind {
                    "string=\"true\"" => value.into(),
                    "string=\"false\"" => serde_json::from_str(value.trim()).ok()?,
                    _ => self.typed(name, key, value),
                };
                args.insert(key.into(), value);
                self.space();
            }
            self.eat_dsml("</", "invoke>").then_some(())?;
            self.space();
            calls.push(self.call(name, args.into())?);
        }
        let _ = AROUND.iter().any(|w| self.eat_dsml("</", w));
        self.rest.trim().is_empty().then_some(calls)
    }

    fn mistral(mut self) -> Option<Vec<Call>> {
        let mut calls = vec![];
        while self.eat(MISTRAL) {
            self.space();
            if self.rest.starts_with(['[', '{']) {
                let value = self.json()?;
                let all = match &value {
                    Value::Array(all) => all.as_slice(),
                    one => std::slice::from_ref(one),
                };
                for one in all {
                    let (name, args) = named(one)?;
                    calls.push(self.call(name, args.unwrap_or_default().into())?);
                }
            } else {
                let name = self.word()?;
                if self.eat("[CALL_ID]") {
                    self.word()?;
                }
                self.eat("[ARGS]").then_some(())?;
                self.space();
                let args = match self.json() {
                    Some(args @ Value::Object(_)) => args,
                    Some(_) => return None,
                    None => {
                        let (raw, _) = self.rest.split_once(MISTRAL).unwrap_or((self.rest, ""));
                        self.rest = &self.rest[raw.len()..];
                        raw.trim().into()
                    }
                };
                calls.push(self.call(name, args)?);
            }
            self.space();
        }
        self.rest.is_empty().then_some(calls)
    }

    fn llama(mut self) -> Option<Vec<Call>> {
        if !self.eat("<|python_tag|>") && self.rest.starts_with("```") {
            let inside = self.rest.strip_prefix("```")?.strip_suffix("```")?;
            self.rest = inside.strip_prefix("json").unwrap_or(inside).trim_end();
        }
        let mut calls = vec![];
        loop {
            self.space();
            let value = self.json()?;
            let all = match &value {
                Value::Array(all) => all.as_slice(),
                one => std::slice::from_ref(one),
            };
            for one in all {
                let known = |k: &String| {
                    matches!(
                        k.as_str(),
                        "name" | "type" | "function" | "arguments" | "parameters" | "id"
                    )
                };
                if !one.as_object()?.keys().all(known) {
                    return None;
                }
                let (name, args) = named(one)?;
                calls.push(self.fitting_call(name, args?)?);
            }
            self.space();
            self.eat(";");
            self.space();
            if self.rest.is_empty() {
                return Some(calls);
            }
        }
    }

    fn python(mut self) -> Option<Vec<Call>> {
        self.eat("<|python_start|>");
        self.space();
        self.eat("[").then_some(())?;
        let mut calls = vec![];
        loop {
            self.space();
            let name = self.word()?;
            self.space();
            self.eat("(").then_some(())?;
            let mut args = Map::new();
            loop {
                self.space();
                if self.eat(")") {
                    break;
                }
                let key = self.word()?;
                self.space();
                self.eat("=").then_some(())?;
                args.insert(key.into(), self.literal(0)?);
                self.space();
                if !self.eat(",") && !self.rest.starts_with(')') {
                    return None;
                }
            }
            calls.push(self.fitting_call(name, args)?);
            self.space();
            if self.eat("]") {
                break;
            }
            self.eat(",").then_some(())?;
        }
        self.rest.trim().is_empty().then_some(calls)
    }

    fn word(&mut self) -> Option<&'a str> {
        let end = |c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.'));
        let at = self.rest.find(end).unwrap_or(self.rest.len());
        let (word, rest) = self.rest.split_at(at);
        self.rest = rest;
        (!word.is_empty()).then_some(word)
    }

    /// A Python value.
    fn literal(&mut self, depth: usize) -> Option<Value> {
        if depth > 32 {
            return None;
        }
        self.space();
        if self.rest.starts_with(['"', '\'']) {
            return self.string().map(Value::String);
        }
        if self.eat("[") {
            let mut all = vec![];
            loop {
                self.space();
                if self.eat("]") {
                    return Some(all.into());
                }
                all.push(self.literal(depth + 1)?);
                self.space();
                if !self.eat(",") && !self.rest.starts_with(']') {
                    return None;
                }
            }
        }
        if self.eat("{") {
            let mut all = Map::new();
            loop {
                self.space();
                if self.eat("}") {
                    return Some(all.into());
                }
                let key = self.string()?;
                self.space();
                self.eat(":").then_some(())?;
                all.insert(key, self.literal(depth + 1)?);
                self.space();
                if !self.eat(",") && !self.rest.starts_with('}') {
                    return None;
                }
            }
        }
        let end = self.rest.find([',', ')', ']', '}'])?;
        let (word, rest) = self.rest.split_at(end);
        self.rest = rest;
        match word.trim() {
            "True" | "true" => Some(true.into()),
            "False" | "false" => Some(false.into()),
            "None" | "null" => Some(Value::Null),
            number => serde_json::from_str(number).ok().filter(Value::is_number),
        }
    }

    fn string(&mut self) -> Option<String> {
        let triple = ["\"\"\"", "'''"]
            .into_iter()
            .find(|q| self.rest.starts_with(q));
        let quote =
            triple.or_else(|| ["\"", "'"].into_iter().find(|q| self.rest.starts_with(q)))?;
        self.eat(quote);
        let mut out = String::new();
        loop {
            if self.eat(quote) {
                return Some(out);
            }
            let mut chars = self.rest.chars();
            let mut c = chars.next()?;
            if c == '\\' {
                c = match chars.next()? {
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    c @ ('\\' | '\'' | '"') => c,
                    // Python keeps others as they are.
                    other => {
                        out.push('\\');
                        other
                    }
                };
            }
            out.push(c);
            self.rest = chars.as_str();
        }
    }
}

/// The name and arguments in a JSON call. OpenAI's own form has them one level down.
fn named(call: &Value) -> Option<(&str, Option<Map<String, Value>>)> {
    let call = call
        .get("function")
        .filter(|f| f.is_object())
        .unwrap_or(call);
    let name = call["name"].as_str()?;
    let args = call.get("arguments").or(call.get("parameters"));
    let args = match args {
        Some(Value::Object(args)) => Some(args.clone()),
        Some(Value::String(raw)) => Some(serde_json::from_str(raw).ok()?),
        Some(Value::Null) | None => None,
        Some(_) => return None,
    };
    Some((name, args))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tools() -> Vec<ToolSpec> {
        let tool = |name: &str, schema| ToolSpec {
            name: name.into(),
            description: String::new(),
            schema,
        };
        vec![
            tool(
                "read",
                json!({"type": "object", "required": ["path"], "properties":
                    {"path": {"type": "string"}, "from": {"type": "integer"}, "deep": {"type": "boolean"}}}),
            ),
            tool("ls", json!({"type": "object", "properties": {}})),
        ]
    }

    /// Text and calls, however the text was cut, with a check that what was streamed is the text.
    fn run(text: &str) -> (String, Vec<Call>) {
        let mut results = vec![];
        for size in [1, 3, 7, usize::MAX] {
            let mut filter = Filter::new(&tools());
            let mut out = vec![];
            let chars: Vec<char> = text.chars().collect();
            for piece in chars.chunks(size.min(chars.len().max(1))) {
                filter.push(&piece.iter().collect::<String>(), &mut out);
            }
            let result = filter.finish(&mut out);
            let texts = out.iter().filter_map(|d| match d {
                Delta::Text(t) => Some(t.as_str()),
                _ => None,
            });
            assert_eq!(texts.collect::<String>(), result.0, "{text}");
            results.push(result);
        }
        assert!(
            results.iter().all(|r| *r == results[0]),
            "{text}: {results:?}"
        );
        results.remove(0)
    }

    fn read(path: &str) -> Call {
        ("read".into(), json!({"path": path}))
    }

    #[test]
    fn knows_the_formats() {
        let ls = || ("ls".to_string(), json!({}));
        let cases = [
            (
                "<tool_call>\n{\"name\": \"read\", \"arguments\": {\"path\": \"a\"}}\n</tool_call>",
                vec![read("a")],
            ),
            (
                "<tool_call>{\"name\": \"ls\"}</tool_call>\n<tool_call>{\"name\": \"read\", \"arguments\": \"{\\\"path\\\": \\\"a\\\"}\"}",
                vec![ls(), read("a")],
            ),
            (
                "<tool_call>\n<function=read>\n<parameter=path>\na\n</parameter>\n<parameter=from>\n3\n</parameter>\n<parameter=deep>True</parameter>\n</function>\n</tool_call>",
                vec![("read".into(), json!({"path": "a", "from": 3, "deep": true}))],
            ),
            (
                "<function=read>{\"path\": \"a\"}</function>",
                vec![read("a")],
            ),
            ("<function=ls>\n</function>\n</tool_call>", vec![ls()]),
            (
                "{\"name\": \"read\", \"parameters\": {\"path\": \"a\"}}",
                vec![read("a")],
            ),
            (
                "<|python_tag|>{\"name\": \"read\", \"parameters\": {\"path\": \"a\"}}; {\"name\": \"ls\", \"parameters\": {}}<|eom_id|>",
                vec![read("a"), ls()],
            ),
            (
                "```json\n{\"name\": \"read\", \"arguments\": {\"path\": \"a\"}}\n```",
                vec![read("a")],
            ),
            (
                "[{\"type\": \"function\", \"function\": {\"name\": \"read\", \"parameters\": {\"path\": \"a\"}}}]",
                vec![read("a")],
            ),
            (
                "[read(path='it\\'s\\n\"a\"', from=2, deep=False), ls()]",
                vec![
                    (
                        "read".into(),
                        json!({"path": "it's\n\"a\"", "from": 2, "deep": false}),
                    ),
                    ls(),
                ],
            ),
            ("<|python_start|>[ls()]<|python_end|>", vec![ls()]),
            (
                "<｜tool▁calls▁begin｜><｜tool▁call▁begin｜>function<｜tool▁sep｜>read\n```json\n{\"path\": \"a\"}\n```<｜tool▁call▁end｜>\n<｜tool▁call▁begin｜>function<｜tool▁sep｜>ls\n```json\n{}\n```<｜tool▁call▁end｜><｜tool▁calls▁end｜><｜end▁of▁sentence｜>",
                vec![read("a"), ls()],
            ),
            (
                "<｜tool▁calls▁begin｜><｜tool▁call▁begin｜>read<｜tool▁sep｜>{\"path\": \"a\"}<｜tool▁call▁end｜><｜tool▁calls▁end｜>",
                vec![read("a")],
            ),
            (
                "<｜DSML｜function_calls>\n<｜DSML｜invoke name=\"read\">\n<｜DSML｜parameter name=\"path\" string=\"true\">a</｜DSML｜parameter>\n<｜DSML｜parameter name=\"from\" string=\"false\">5</｜DSML｜parameter>\n</｜DSML｜invoke>\n<｜DSML｜invoke name=\"ls\">\n</｜DSML｜invoke>\n</｜DSML｜function_calls>",
                vec![("read".into(), json!({"path": "a", "from": 5})), ls()],
            ),
            (
                "[TOOL_CALLS] [{\"name\": \"read\", \"arguments\": {\"path\": \"a\"}, \"id\": \"9\"}, {\"name\": \"ls\"}]</s>",
                vec![read("a"), ls()],
            ),
            (
                "[TOOL_CALLS]read[ARGS]{\"path\": \"a\"}[TOOL_CALLS]ls[CALL_ID]x1[ARGS]{}",
                vec![read("a"), ls()],
            ),
            (
                "<｜DSML｜ calls><｜DSML｜ invoke name=\"read\"><｜DSML｜ parameter name=\"path\">a</｜DSML｜ parameter></｜DSML｜ invoke></｜DSML｜ calls>",
                vec![read("a")],
            ),
        ];
        for (text, want) in cases {
            assert_eq!(run(text), (String::new(), want), "{text}");
        }
    }

    #[test]
    fn keeps_the_text_before_a_call() {
        let (text, calls) =
            run("I'll look.\n\n<tool_call>\n{\"name\": \"ls\", \"arguments\": {}}\n</tool_call>\n");
        assert_eq!((text.as_str(), calls.len()), ("I'll look.\n\n", 1));
        let (text, calls) = run(
            "Now 1 < 2.<｜tool▁calls▁begin｜><｜tool▁call▁begin｜>ls<｜tool▁sep｜>{}<｜tool▁call▁end｜>",
        );
        assert_eq!((text.as_str(), calls.len()), ("Now 1 < 2.", 1));
        let (text, calls) = run("See [1].[TOOL_CALLS]ls[ARGS]{}");
        assert_eq!((text.as_str(), calls.len()), ("See [1].", 1));
    }

    #[test]
    fn values_may_hold_the_marks() {
        let inner = "x </parameter> y\n  <parameter=no>\n";
        let text = format!(
            "<tool_call>\n<function=read>\n<parameter=path>\n{inner}\n</parameter>\n</function>\n</tool_call>"
        );
        assert_eq!(run(&text).1, [read(inner)]);
        let args = json!({"name": "read", "arguments": {"path": "</tool_call> <tool_call>"}});
        assert_eq!(
            run(&format!("<tool_call>{args}</tool_call>")).1,
            [read("</tool_call> <tool_call>")]
        );
    }

    #[test]
    fn text_about_calls_stays_text() {
        let call = "<tool_call>\n{\"name\": \"ls\", \"arguments\": {}}\n</tool_call>";
        for text in [
            // More text after it, code, or in the middle of a line.
            format!("{call}\nThat is how a call looks."),
            format!("Like this:\n```\n{call}\n```"),
            format!("Like this:\n```xml\n{call}"),
            "Write `<tool_call>{\"name\": \"ls\"}</tool_call>`".into(),
            "It prints <tool_call>{\"name\": \"ls\"}</tool_call>".into(),
            "The mark `<｜tool▁calls▁begin｜>` starts it.".into(),
            "<｜tool▁calls▁begin｜> is a mark.".into(),
            "[TOOL_CALLS] is another.".into(),
            "[TOOL_CALLS]fly[ARGS]{}".into(),
            "Say `[TOOL_CALLS]ls[ARGS]{}`".into(),
            "[TOOL".into(),
            // Unknown tools and unfinished calls.
            "<tool_call>{\"name\": \"fly\", \"arguments\": {}}</tool_call>".into(),
            "<function=fly></function>".into(),
            "<tool_call>".into(),
            "<function=read>\n<parameter=path>\nhalf".into(),
            "<tool_call>name</tool_call>".into(),
            // JSON and lists that are the answer.
            "{\"name\": \"fly\", \"arguments\": {}}".into(),
            "{\"name\": \"read\"}".into(),
            "{\"name\": \"read\", \"version\": \"1.0\"}".into(),
            "{\"name\": \"read\", \"parameters\": {}}".into(),
            "{\"name\": \"read\", \"parameters\": {\"path\": \"a\", \"other\": 1}}".into(),
            "{\"name\": \"ls\", \"parameters\": {}} would do it.".into(),
            "{\"a\": 1}".into(),
            "[1, 2]".into(),
            "[read this](http://x)".into(),
            "[ls]".into(),
            "[ls(now)]".into(),
            "```json\n{\"name\": \"rewind\"}\n```".into(),
            "```json\n{\"name\": \"ls\", \"arguments\": {}}\n```\nTry it.".into(),
            "```rust\nfn main() {}\n```".into(),
            "``".into(),
            "a < b and <function".into(),
            "<".into(),
            "".into(),
        ] {
            assert_eq!(run(&text), (text.clone(), vec![]));
        }
    }

    #[test]
    fn broken_json_is_still_a_call() {
        let raw = "{\"name\": \"read\", \"arguments\": {\"path\": \"a}";
        let (_, calls) = run(&format!("<tool_call>\n{raw}\n</tool_call>"));
        assert_eq!(calls, [("read".into(), Value::String(raw.into()))]);
        let (_, calls) = run("<｜tool▁call▁begin｜>read<｜tool▁sep｜>{\"path\"<｜tool▁call▁end｜>");
        assert_eq!(calls, [("read".into(), json!("{\"path\""))]);
        let (_, calls) = run("[TOOL_CALLS]read[ARGS]{\"path\"");
        assert_eq!(calls, [("read".into(), json!("{\"path\""))]);
    }

    #[test]
    fn streams_what_is_clear() {
        let mut filter = Filter::new(&tools());
        let mut out = vec![];
        for piece in [
            "Hel",
            "lo, a ",
            "<",
            " b\n",
            "<tool",
            "bar>\n",
            "  <tool_call>",
            "{",
        ] {
            filter.push(piece, &mut out);
        }
        let texts: Vec<_> = out
            .iter()
            .map(|d| match d {
                Delta::Text(t) => t.as_str(),
                _ => panic!(),
            })
            .collect();
        assert_eq!(texts.concat(), "Hello, a < b\n<toolbar>\n  ");
        assert_eq!(texts[..2], ["Hel", "lo, a "]);
    }

    #[test]
    fn thoughts_in_the_text() {
        for (text, thought, answer) in [
            ("<think>\nHm.</think>\n\nYes.", "Hm.", "Yes."),
            ("\n<think>Hm</think>", "Hm", ""),
            ("<think>a </thin b", "a </thin b", ""),
            ("<thinking>", "", "<thinking>"),
            ("See <think>a</think>.", "", "See <think>a</think>."),
        ] {
            for size in [1, 4, 100] {
                // Also without tools.
                for mut filter in [Filter::new(&tools()), Filter::default()] {
                    let mut out = vec![];
                    for piece in text.as_bytes().chunks(size) {
                        filter.push(std::str::from_utf8(piece).unwrap(), &mut out);
                    }
                    let (said, _) = filter.finish(&mut out);
                    let thoughts = out.iter().filter_map(|d| match d {
                        Delta::Thinking(t) => Some(t.as_str()),
                        _ => None,
                    });
                    assert_eq!(
                        (thoughts.collect::<String>().as_str(), said.as_str()),
                        (thought, answer)
                    );
                }
            }
        }
        let (_, calls) = run("<think>I need a list.</think>\n\n[ls()]");
        assert_eq!(calls.len(), 1);
    }

    #[test]
    fn nesting_has_an_end() {
        let deep = format!("[read(path={}", "[".repeat(100_000));
        assert_eq!(run_once(&deep), None);
        let deep = format!(
            "<tool_call>{{\"name\": \"read\", \"arguments\": {}",
            "[".repeat(100_000)
        );
        assert!(run_once(&deep).is_some_and(|c| c[0].1.is_string()));
    }

    fn run_once(text: &str) -> Option<Vec<Call>> {
        parse(text, &tools())
    }
}
