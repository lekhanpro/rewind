//! Answers in a given shape: checking them, finding them in a reply, and making some up for the preview.

use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, RandomState};
use std::sync::atomic::{AtomicU32, Ordering};

/// Places in a reply where an answer could begin that are tried.
const MAX_STARTS: usize = 200;
const MAX_ERRORS: usize = 6;
const MAX_DEPTH: usize = 100;
/// Steps of one check. Schemas that refer to themselves could otherwise take for ever.
const MAX_STEPS: u32 = 1_000_000;
/// Values in one made-up answer.
const MAX_MADE: u64 = 2_000;

/// The checks are our own, since the usual library would make the whole program larger by seven megabytes. Tests compare
/// the two.
pub struct Shape {
    schema: Value,
    patterns: HashMap<String, Regex>,
    steps: AtomicU32,
}

/// Parts of schemas that say something about a value and that are not looked at here.
const UNKNOWN: [&str; 7] = [
    "$dynamicRef",
    "$recursiveRef",
    "additionalItems",
    "dependencies",
    "dependentSchemas",
    "unevaluatedItems",
    "unevaluatedProperties",
];
const TYPES: [&str; 7] = [
    "object", "array", "string", "integer", "number", "boolean", "null",
];

impl Shape {
    pub fn new(schema: &Value) -> Result<Shape> {
        if !schema.is_object() {
            bail!("the schema has to be an object such as {{ type: 'object', properties: {{…}} }}");
        }
        let mut shape = Shape {
            schema: schema.clone(),
            patterns: HashMap::new(),
            steps: AtomicU32::new(0),
        };
        shape.read(schema, schema, "", 0)?;
        Ok(shape)
    }

    /// Goes through the schema once, so that mistakes are found before anybody is asked.
    fn read(&mut self, root: &Value, schema: &Value, path: &str, depth: usize) -> Result<()> {
        let at = if path.is_empty() {
            String::new()
        } else {
            format!(" at {path}")
        };
        ensure!(depth < MAX_DEPTH, "the schema is nested too deeply");
        let s = match schema {
            Value::Bool(_) => return Ok(()),
            Value::Object(s) => s,
            other => bail!("the schema is wrong{at}: {other} is not a schema"),
        };
        if let Some(part) = UNKNOWN.iter().find(|u| s.contains_key(**u)) {
            bail!("the schema uses `{part}`{at}, which cannot be checked here");
        }
        let names = |key: &str| -> Result<Vec<&str>> {
            let Some(list) = s.get(key) else {
                return Ok(vec![]);
            };
            let names: Option<Vec<_>> = list
                .as_array()
                .map(|l| l.iter().filter_map(Value::as_str).collect());
            names
                .filter(|n| Some(n.len()) == list.as_array().map(Vec::len))
                .with_context(|| {
                    format!("the schema is wrong{at}: `{key}` has to be a list of names")
                })
        };
        let types = match s.get("type") {
            Some(Value::String(t)) => vec![t.as_str()],
            _ => names("type")?,
        };
        if let Some(t) = types.iter().find(|t| !TYPES.contains(t)) {
            bail!("the schema is wrong{at}: there is no type `{t}`");
        }
        let required = names("required")?;
        for key in [
            "minimum",
            "maximum",
            "exclusiveMinimum",
            "exclusiveMaximum",
            "multipleOf",
        ] {
            let wrong = s.get(key).is_some_and(|v| !v.is_number());
            ensure!(
                !wrong,
                "the schema is wrong{at}: `{key}` has to be a number"
            );
        }
        for key in [
            "minItems",
            "maxItems",
            "minLength",
            "maxLength",
            "minProperties",
            "maxProperties",
        ] {
            let wrong = s.get(key).is_some_and(|v| v.as_u64().is_none());
            ensure!(
                !wrong,
                "the schema is wrong{at}: `{key}` has to be a whole number"
            );
        }
        ensure!(
            s.get("enum").is_none_or(Value::is_array),
            "the schema is wrong{at}: `enum` has to be a list"
        );
        if let Some(target) = s.get("$ref") {
            let known = target.as_str().and_then(|t| target_of(root, t));
            ensure!(
                known.is_some(),
                "the schema is wrong{at}: `$ref` {target} is not in it"
            );
        }
        let mut pattern = |text: &str| -> Result<()> {
            let made = Regex::new(text).with_context(|| {
                format!("the schema{at} has a pattern that cannot be used here")
            })?;
            self.patterns.insert(text.into(), made);
            Ok(())
        };
        match s.get("pattern") {
            Some(Value::String(text)) => pattern(text)?,
            Some(_) => bail!("the schema is wrong{at}: `pattern` has to be text"),
            None => {}
        }
        for key in object(s, "patternProperties")
            .into_iter()
            .flatten()
            .map(|(k, _)| k)
        {
            pattern(key)?;
        }
        let properties = object(s, "properties");
        if s.get("additionalProperties") == Some(&false.into())
            && !s.contains_key("patternProperties")
        {
            for name in required {
                // No answer could satisfy it, so it is better to say so before paying for one.
                ensure!(
                    properties.is_some_and(|p| p.contains_key(name)),
                    "the schema contradicts itself{at}: `{name}` is required, but not among the properties, and others are \
                     not allowed"
                );
            }
        }
        for key in ["properties", "patternProperties", "$defs", "definitions"] {
            ensure!(
                s.get(key).is_none_or(Value::is_object),
                "the schema is wrong{at}: `{key}` has to be an object"
            );
            for (name, inner) in object(s, key).into_iter().flatten() {
                let below = if key == "properties" {
                    format!("{path}/{name}")
                } else {
                    format!("{path}/{key}/{name}")
                };
                self.read(root, inner, &below, depth + 1)?;
            }
        }
        for key in ["allOf", "anyOf", "oneOf", "prefixItems"] {
            let Some(list) = s.get(key) else { continue };
            let list = list
                .as_array()
                .with_context(|| format!("the schema is wrong{at}: `{key}` has to be a list"))?;
            for inner in list {
                self.read(root, inner, path, depth + 1)?;
            }
        }
        for key in [
            "items",
            "additionalProperties",
            "not",
            "if",
            "then",
            "else",
            "contains",
            "propertyNames",
        ] {
            if let Some(inner) = s.get(key) {
                let below = if key == "items" {
                    format!("{path}/0")
                } else {
                    path.into()
                };
                self.read(root, inner, &below, depth + 1)?;
            }
        }
        Ok(())
    }

    /// Added to the prompt, so that it works with every model and every other program.
    pub fn ask(&self) -> String {
        format!(
            "\n\nEnd with your answer as JSON that fits this schema. The last reply has to be only the JSON, without any \
             other text:\n{}",
            self.schema
        )
    }

    /// The next prompt after a reply that did not fit, because of `problem`.
    pub fn again(&self, problem: &str) -> String {
        format!(
            "Your last reply could not be used: {problem}. Reply with only the JSON, corrected so that it fits this schema:\n{}",
            self.schema
        )
    }

    /// The answer in a reply, or what is wrong, in words for the model.
    pub fn answer(&self, reply: &str) -> Result<Value, String> {
        let mut first = None;
        for value in candidates(reply) {
            match self.fits(&value) {
                Ok(()) => return Ok(value),
                Err(e) => first = first.or(Some(e)),
            }
        }
        Err(first.unwrap_or_else(|| "there was no JSON in it".into()))
    }

    pub fn fits(&self, value: &Value) -> Result<(), String> {
        let mut errors = vec![];
        self.steps.store(0, Ordering::Relaxed);
        self.check(&self.schema, value, "", 0, &mut errors);
        if errors.is_empty() {
            return Ok(());
        }
        errors.truncate(MAX_ERRORS);
        Err(errors.join("; "))
    }

    fn good(&self, schema: &Value, value: &Value, depth: usize) -> bool {
        let mut errors = vec![];
        self.check(schema, value, "", depth + 1, &mut errors);
        errors.is_empty()
    }

    fn check(
        &self,
        schema: &Value,
        value: &Value,
        path: &str,
        depth: usize,
        errors: &mut Vec<String>,
    ) {
        let mut wrong = |what: String| {
            errors.push(match path {
                "" => what,
                path => format!("{path}: {what}"),
            });
        };
        let s = match schema {
            Value::Object(s) => s,
            Value::Bool(false) => return wrong("is not allowed".into()),
            _ => return,
        };
        if depth > MAX_DEPTH || self.steps.fetch_add(1, Ordering::Relaxed) > MAX_STEPS {
            return wrong("is nested too deeply".into());
        }
        let types = match s.get("type") {
            Some(Value::Array(types)) => types.iter().filter_map(Value::as_str).collect(),
            other => other
                .and_then(Value::as_str)
                .into_iter()
                .collect::<Vec<_>>(),
        };
        if !types.is_empty() && !types.iter().any(|t| is_a(value, t)) {
            return wrong(format!(
                "has to be {}, not {}",
                types.join(" or "),
                show(value)
            ));
        }
        if let Some(all) = s.get("enum").and_then(Value::as_array)
            && !all.iter().any(|v| same(v, value))
        {
            let all: Vec<_> = all.iter().map(Value::to_string).collect();
            wrong(format!(
                "has to be one of {}, not {}",
                all.join(", "),
                show(value)
            ));
        }
        if let Some(only) = s.get("const").filter(|v| !same(v, value)) {
            wrong(format!("has to be {only}, not {}", show(value)));
        }
        let limit = |key: &str| s.get(key).and_then(Value::as_f64);
        let mut size = |n: usize, least: &str, most: &str, what: &str| {
            if let Some(least) = limit(least).filter(|l| (n as f64) < *l) {
                wrong(format!("needs {least} {what} at least, not {n}"));
            }
            if let Some(most) = limit(most).filter(|m| n as f64 > *m) {
                wrong(format!("can have {most} {what} at most, not {n}"));
            }
        };
        match value {
            Value::String(text) => {
                size(text.chars().count(), "minLength", "maxLength", "characters");
                let pattern = s.get("pattern").and_then(Value::as_str);
                if pattern
                    .and_then(|p| self.patterns.get(p))
                    .is_some_and(|p| !p.is_match(text))
                {
                    wrong(format!(
                        "has to match {}, not {}",
                        pattern.unwrap_or_default(),
                        show(value)
                    ));
                }
            }
            Value::Number(n) => {
                let n = n.as_f64().unwrap_or_default();
                let bad = |key: &str, bad: fn(f64, f64) -> bool| limit(key).filter(|l| bad(n, *l));
                if let Some(l) = bad("minimum", |n, l| n < l) {
                    wrong(format!("has to be {l} or more, not {n}"));
                }
                if let Some(l) = bad("maximum", |n, l| n > l) {
                    wrong(format!("has to be {l} or less, not {n}"));
                }
                if let Some(l) = bad("exclusiveMinimum", |n, l| n <= l) {
                    wrong(format!("has to be more than {l}, not {n}"));
                }
                if let Some(l) = bad("exclusiveMaximum", |n, l| n >= l) {
                    wrong(format!("has to be less than {l}, not {n}"));
                }
                if let Some(l) = bad("multipleOf", |n, l| {
                    l > 0.0 && ((n / l) - (n / l).round()).abs() > 1e-9
                }) {
                    wrong(format!("has to be a multiple of {l}, not {n}"));
                }
            }
            Value::Array(list) => {
                size(list.len(), "minItems", "maxItems", "items");
                let twice = |(n, v): (usize, &Value)| list[..n].iter().any(|w| same(v, w));
                if s.get("uniqueItems") == Some(&true.into()) && list.iter().enumerate().any(twice)
                {
                    wrong("has the same item twice".into());
                }
                if let Some(one) = s.get("contains")
                    && !list.iter().any(|v| self.good(one, v, depth))
                {
                    wrong("does not have the item it needs".into());
                }
                let first = s
                    .get("prefixItems")
                    .and_then(Value::as_array)
                    .map_or(&[][..], |p| p);
                for (n, v) in list.iter().enumerate() {
                    if let Some(inner) = first.get(n).or(s.get("items")) {
                        self.check(inner, v, &format!("{path}/{n}"), depth + 1, errors);
                    }
                }
            }
            Value::Object(map) => {
                size(map.len(), "minProperties", "maxProperties", "properties");
                for name in s
                    .get("required")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if name.as_str().is_some_and(|n| !map.contains_key(n)) {
                        wrong(format!("{name} is missing"));
                    }
                }
                for (name, needs) in object(s, "dependentRequired").into_iter().flatten() {
                    let needs = needs
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str);
                    for need in needs.filter(|n| map.contains_key(name) && !map.contains_key(*n)) {
                        wrong(format!("{need:?} is missing, which `{name}` needs"));
                    }
                }
                for (name, v) in map {
                    let below = format!("{path}/{name}");
                    if let Some(names) = s.get("propertyNames")
                        && !self.good(names, &name.as_str().into(), depth)
                    {
                        errors.push(format!("{below}: this name is not allowed"));
                    }
                    let mut known = false;
                    if let Some(inner) = object(s, "properties").and_then(|p| p.get(name)) {
                        known = true;
                        self.check(inner, v, &below, depth + 1, errors);
                    }
                    for (pattern, inner) in object(s, "patternProperties").into_iter().flatten() {
                        if self.patterns.get(pattern).is_some_and(|p| p.is_match(name)) {
                            known = true;
                            self.check(inner, v, &below, depth + 1, errors);
                        }
                    }
                    if let Some(inner) = s.get("additionalProperties").filter(|_| !known) {
                        self.check(inner, v, &below, depth + 1, errors);
                    }
                }
            }
            _ => {}
        }
        if let Some(target) = s
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|t| target_of(&self.schema, t))
        {
            self.check(target, value, path, depth + 1, errors);
        }
        let list = |key: &str| s.get(key).and_then(Value::as_array);
        for inner in list("allOf").into_iter().flatten() {
            self.check(inner, value, path, depth + 1, errors);
        }
        let below = |what: &str| {
            if path.is_empty() {
                what.to_string()
            } else {
                format!("{path}: {what}")
            }
        };
        if let Some(any) = list("anyOf")
            && !any.iter().any(|inner| self.good(inner, value, depth))
        {
            errors.push(below("fits none of the forms in `anyOf`"));
        }
        if let Some(one) = list("oneOf") {
            let n = one
                .iter()
                .filter(|inner| self.good(inner, value, depth))
                .count();
            if n != 1 {
                errors.push(below(&format!(
                    "has to fit one of the forms in `oneOf`, and fits {n}"
                )));
            }
        }
        if s.get("not").is_some_and(|not| self.good(not, value, depth)) {
            errors.push(below("has the form that `not` rules out"));
        }
        if let Some(condition) = s.get("if") {
            let then = if self.good(condition, value, depth) {
                "then"
            } else {
                "else"
            };
            if let Some(inner) = s.get(then) {
                self.check(inner, value, path, depth + 1, errors);
            }
        }
    }
}

fn object<'a>(s: &'a Map<String, Value>, key: &str) -> Option<&'a Map<String, Value>> {
    s.get(key).and_then(Value::as_object)
}

/// Only what is in the schema itself. Nothing is ever fetched.
fn target_of<'a>(root: &'a Value, target: &str) -> Option<&'a Value> {
    root.pointer(target.strip_prefix('#')?)
}

fn is_a(value: &Value, kind: &str) -> bool {
    match kind {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        "number" => value.is_number(),
        _ => value.is_i64() || value.is_u64() || value.as_f64().is_some_and(|n| n.fract() == 0.0),
    }
}

/// 1 and 1.0 are the same.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a == b || a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(k, v)| b.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

fn show(value: &Value) -> String {
    let text = value.to_string();
    match text.char_indices().nth(60) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text,
    }
}

/// Every value that starts somewhere in the text: all of it, then what stands in it from the left.
fn candidates(text: &str) -> impl Iterator<Item = Value> {
    let text = text.trim();
    let whole = serde_json::from_str(text).ok();
    let mut from = 0;
    let mut tries = 0;
    whole.into_iter().chain(std::iter::from_fn(move || {
        while tries < MAX_STARTS {
            tries += 1;
            from += text[from..].find(['{', '['])?;
            let mut found = serde_json::Deserializer::from_str(&text[from..]).into_iter();
            if let Some(Ok(value)) = found.next() {
                from += found.byte_offset();
                return Some(value);
            }
            from += 1;
        }
        None
    }))
}

/// Makes up answers for a run that asks nobody.
pub struct Sample {
    /// How long lists are, if they may.
    pub items: usize,
    pub yes: bool,
    texts: RefCell<HashSet<String>>,
    chance: RandomState,
    made: Cell<u64>,
}

/// What made-up texts consist of.
const WORDS: &str = "the a this one every some handler parser module request response user session file path config \
    test error value list table index cache client server query result field token state event message build release \
    reads writes checks returns skips needs keeps drops misses holds uses sends changes covers after before when while \
    without from into with only twice once later first empty wrong unused shared local remote slow missing extra old \
    new large nested public";

impl Sample {
    pub fn new(items: usize, yes: bool) -> Self {
        Self {
            items,
            yes,
            texts: Default::default(),
            chance: RandomState::new(),
            made: Cell::new(0),
        }
    }

    pub fn text(&self) -> String {
        let words: Vec<&str> = WORDS.split_whitespace().collect();
        let mut texts = self.texts.borrow_mut();
        // Never the same twice, since scripts remove what they have seen. Other words each time, so that a script cannot
        // simply tell that it is being looked at.
        for n in 0u64.. {
            let mut chance = self.chance.hash_one((texts.len(), n));
            let text: Vec<_> = (0..4 + chance % 5)
                .map(|_| {
                    chance = self.chance.hash_one(chance);
                    words[chance as usize % words.len()]
                })
                .collect();
            let text = text.join(" ");
            if texts.insert(text.clone()) {
                return text;
            }
        }
        unreachable!("there are far more texts than that")
    }

    pub fn answer(&self, schema: &Value) -> Value {
        self.made.set(0);
        self.value(schema, schema, 0)
    }

    fn value(&self, root: &Value, schema: &Value, depth: usize) -> Value {
        self.made.set(self.made.get() + 1);
        if depth > 12 || self.made.get() > MAX_MADE {
            return Value::Null;
        }
        if let Some(target) = schema.get("$ref").and_then(Value::as_str) {
            let target = target.strip_prefix('#').and_then(|p| root.pointer(p));
            return target.map_or(Value::Null, |t| self.value(root, t, depth + 1));
        }
        if let Some(value) = schema.get("const") {
            return value.clone();
        }
        if let Some(all) = schema.get("enum").and_then(Value::as_array) {
            let one = if self.yes { all.last() } else { all.first() };
            return one.cloned().unwrap_or_default();
        }
        for either in ["anyOf", "oneOf"] {
            let options = schema.get(either).and_then(Value::as_array);
            if let Some(first) = options.and_then(|o| o.first()) {
                return self.value(root, first, depth + 1);
            }
        }
        let number = |key: &str| schema.get(key).and_then(Value::as_u64);
        let kind = match schema.get("type") {
            Some(Value::Array(kinds)) => kinds.first().and_then(Value::as_str),
            kind => kind.and_then(Value::as_str),
        };
        match kind {
            Some("array") => {
                let most = number("maxItems").unwrap_or(u64::MAX).min(200) as usize;
                let least = (number("minItems").unwrap_or(0) as usize).min(most);
                let any = json!({"type": "string"});
                let items = schema.get("items").unwrap_or(&any);
                let count = self.items.clamp(least, most);
                (0..count)
                    .map(|_| self.value(root, items, depth + 1))
                    .collect()
            }
            Some("string") => self.text().into(),
            Some("boolean") => self.yes.into(),
            Some("integer" | "number") => {
                let end = if self.yes { "maximum" } else { "minimum" };
                schema.get(end).cloned().unwrap_or_else(|| 1.into())
            }
            Some("null") => Value::Null,
            _ => {
                let mut out = Map::new();
                let mut parts = vec![schema];
                parts.extend(
                    schema
                        .get("allOf")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten(),
                );
                for part in parts {
                    let properties = part.get("properties").and_then(Value::as_object);
                    for (name, inner) in properties.into_iter().flatten() {
                        out.insert(name.clone(), self.value(root, inner, depth + 1));
                    }
                }
                out.into()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bugs() -> Value {
        json!({"type": "object", "required": ["bugs"], "properties": {
            "bugs": {"type": "array", "items": {"type": "object", "required": ["line"],
                "properties": {"line": {"type": "integer"}, "real": {"type": "boolean"}}}}}})
    }

    #[test]
    fn finds_the_answer_in_a_reply() {
        let shape = Shape::new(&bugs()).unwrap();
        let want = json!({"bugs": [{"line": 3}]});
        for reply in [
            r#"{"bugs":[{"line":3}]}"#,
            "Here you are:\n```json\n{\"bugs\": [{\"line\": 3}]}\n```\nBye {",
            "I looked at [a] and {b} and {\"x\": 1}.\n{\"bugs\":[{\"line\":3}]}",
        ] {
            assert_eq!(shape.answer(reply).unwrap(), want, "{reply}");
        }
        assert_eq!(shape.answer("none").unwrap_err(), "there was no JSON in it");
        let wrong = shape.answer(r#"{"bugs":[{"line":"3"}]}"#).unwrap_err();
        assert_eq!(wrong, "/bugs/0/line: has to be integer, not \"3\"");
        // Must not take long.
        assert!(shape.answer(&"[{".repeat(50_000)).is_err());
    }

    #[test]
    fn refuses_schemas_nobody_can_satisfy() {
        let no = |s: Value| Shape::new(&s).err().unwrap().to_string();
        let inner = json!({"type": "object", "required": ["b"], "properties": {}, "additionalProperties": false});
        let e = no(json!({"type": "object", "properties": {"a": inner}}));
        assert!(e.contains("at /a: `b` is required"), "{e}");
        assert!(no(json!("x")).contains("has to be an object"));
        assert!(no(json!({"type": "strin"})).contains("there is no type `strin`"));
        // Nothing is ever fetched.
        assert!(no(json!({"$ref": "https://example.com/x.json"})).contains("wrong"));
        assert!(no(json!({"$ref": "file:///etc/passwd"})).contains("wrong"));
    }

    #[test]
    fn made_up_texts_differ() {
        let all = [Sample::new(1, true), Sample::new(1, true)];
        let texts = all.iter().flat_map(|s| (0..5000).map(|_| s.text()));
        let texts: HashSet<_> = texts.collect();
        assert!(texts.len() > 9_990, "{}", texts.len());
        assert!(texts.iter().all(|t| t.split(' ').count() >= 4));
    }

    #[test]
    fn made_up_answers_fit() {
        let schema = json!({"type": "object", "required": ["n", "k", "t", "o"], "properties": {
            "n": {"type": "integer", "minimum": 2, "maximum": 9}, "k": {"enum": ["a", "b"]},
            "t": {"type": "array", "minItems": 2, "maxItems": 3, "items": {"$ref": "#/$defs/t"}},
            "o": {"anyOf": [{"type": "null"}, {"type": "string"}]}},
            "$defs": {"t": {"type": "object", "properties": {"real": {"type": "boolean"}}}}});
        let shape = Shape::new(&schema).unwrap();
        for (items, yes, count) in [(1, false, 2), (5, true, 3)] {
            let made = Sample::new(items, yes).answer(&schema);
            assert_eq!(shape.fits(&made), Ok(()), "{made}");
            assert_eq!(made["t"].as_array().unwrap().len(), count);
            assert_eq!(made["t"][0]["real"], yes);
        }
    }

    /// Schemas and values from a small set of parts, put together by chance, judged by us and by the usual library.
    #[test]
    fn agrees_with_the_usual_library() {
        let mut seed = 7u64;
        let mut roll = move |n: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        fn value(roll: &mut impl FnMut(usize) -> usize, depth: usize) -> Value {
            match roll(if depth > 2 { 8 } else { 10 }) {
                0 => Value::Null,
                1 => true.into(),
                2 => 1.into(),
                3 => json!(1.0),
                4 => json!(2.5),
                5 => (-3).into(),
                6 => "ab".into(),
                7 => "äbc".into(),
                8 => (0..roll(4)).map(|_| value(roll, depth + 1)).collect(),
                _ => (0..roll(4))
                    .map(|_| {
                        (
                            ["a", "b", "xc"][roll(3)].to_string(),
                            value(roll, depth + 1),
                        )
                    })
                    .collect::<Map<_, _>>()
                    .into(),
            }
        }
        fn schema(roll: &mut impl FnMut(usize) -> usize, depth: usize) -> Value {
            let mut s = Map::new();
            for _ in 0..=roll(3) {
                let mut inner = || {
                    if depth > 2 {
                        json!({"type": "integer"})
                    } else {
                        schema(roll, depth + 1)
                    }
                };
                let one = inner();
                let (key, v) = match roll(24) {
                    0..4 => ("type", TYPES[roll(7)].into()),
                    4 => ("type", json!([TYPES[roll(6)], "null"])),
                    5 => ("enum", json!([1, "ab", [1], {"a": 1}])),
                    6 => ("const", value(roll, 2)),
                    7..10 => ("properties", json!({"a": one, "b": {"type": "string"}})),
                    10 => ("required", json!(["a"])),
                    11 => ("additionalProperties", [json!(false), one][roll(2)].clone()),
                    12 => ("patternProperties", json!({"^x": one})),
                    13 | 14 => ("items", one),
                    15 => ("prefixItems", json!([one, {"type": "null"}])),
                    16 => (
                        [
                            "minItems",
                            "maxItems",
                            "minLength",
                            "maxLength",
                            "minProperties",
                            "maxProperties",
                        ][roll(6)],
                        roll(4).into(),
                    ),
                    17 => (
                        ["minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum"][roll(4)],
                        json!([1.0, 2.5, -3.0][roll(3)]),
                    ),
                    18 => (
                        ["anyOf", "oneOf", "allOf"][roll(3)],
                        json!([one, {"type": "string"}]),
                    ),
                    19 => (["not", "contains", "if", "then", "else"][roll(5)], one),
                    20 => ("pattern", "^ä|b$".into()),
                    21 => ("uniqueItems", true.into()),
                    22 => ("multipleOf", json!(0.5)),
                    _ => ("$ref", "#/$defs/t".into()),
                };
                s.insert(key.into(), v);
            }
            if depth == 0 {
                s.insert("$defs".into(), json!({"t": {"type": ["array", "integer"]}}));
            }
            s.into()
        }
        let (mut good, mut bad) = (0, 0);
        for _ in 0..4000 {
            let s = schema(&mut roll, 0);
            let Ok(theirs) = jsonschema::validator_for(&s) else {
                panic!("{s}")
            };
            // Theirs does not mind contradictions.
            let Ok(ours) = Shape::new(&s) else { continue };
            for _ in 0..12 {
                let v = value(&mut roll, 0);
                let fits = theirs.is_valid(&v);
                assert_eq!(ours.fits(&v).is_ok(), fits, "{s}\n{v}\n{:?}", ours.fits(&v));
                *(if fits { &mut good } else { &mut bad }) += 1;
            }
        }
        assert!(good > 5000 && bad > 5000, "{good} {bad}");
    }

    #[test]
    fn mistakes_are_named() {
        let schema = json!({"type": "object", "required": ["a"], "additionalProperties": false, "properties": {
            "a": {"enum": ["x", "y"]}, "b": {"type": "array", "minItems": 2, "items": {"type": ["number", "null"], "minimum": 0}}}});
        let shape = Shape::new(&schema).unwrap();
        let e = shape.fits(&json!({"b": [-1], "c": 1})).unwrap_err();
        assert_eq!(
            e,
            "\"a\" is missing; /b: needs 2 items at least, not 1; /b/0: has to be 0 or more, not -1; /c: is not allowed"
        );
        let e = shape.fits(&json!({"a": "z"})).unwrap_err();
        assert_eq!(e, "/a: has to be one of \"x\", \"y\", not \"z\"");
        let no = |s: Value| Shape::new(&s).err().unwrap().to_string();
        assert!(
            no(json!({"properties": {"a": {"unevaluatedItems": false}}}))
                .contains("uses `unevaluatedItems` at /a")
        );
        assert!(no(json!({"required": "a"})).contains("`required` has to be a list of names"));
        assert!(no(json!({"pattern": "(?=x)"})).contains("pattern that cannot be used"));
        assert!(
            no(json!({"properties": {"a": "string"}}))
                .contains("at /a: \"string\" is not a schema")
        );
        // Schemas that contain themselves.
        let twice = Shape::new(&json!({"anyOf": [{"$ref": "#"}, {"$ref": "#"}]})).unwrap();
        assert!(twice.fits(&json!(1)).is_err());
        let wide = json!({"type": "object", "properties": {"c": {"type": "array", "items": {"$ref": "#"}}}});
        assert!(Sample::new(5, true).answer(&wide)["c"].is_array());
        let shape = Shape::new(&json!({"$ref": "#"})).unwrap();
        assert!(shape.fits(&json!(1)).is_err());
        let tree = json!({"type": "object", "properties": {"next": {"$ref": "#"}, "n": {"type": "integer"}}});
        assert_eq!(
            Shape::new(&tree)
                .unwrap()
                .fits(&json!({"next": {"next": {"n": "x"}}}))
                .unwrap_err(),
            "/next/next/n: has to be integer, not \"x\""
        );
    }
}
