//! A workflow file: the `meta` block, which is read without running anything, and the script after it.

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fmt;
use std::sync::Arc;

/// Longer files are surely not scripts.
pub const MAX_SCRIPT: usize = 512 * 1024;
const MAX_DEPTH: usize = 32;

#[derive(Clone, Debug, PartialEq)]
pub struct Script {
    /// What errors call it, such as `review.js`.
    pub file: String,
    pub meta: Meta,
    /// As written.
    pub source: Arc<str>,
    /// `project` or the name of a plugin, when it is from there. Such scripts look for others among their own first.
    pub group: Option<String>,
    /// Where the word `export` begins, which is not allowed inside a function.
    export: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Meta {
    pub name: String,
    pub description: String,
    /// When the model should choose it.
    #[serde(default, rename = "whenToUse", skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    #[serde(default)]
    pub phases: Vec<Phase>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Phase {
    pub title: String,
    #[serde(default)]
    pub detail: String,
    /// For the reader only. The model an agent gets is the one its call names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// What is wrong with a script, and where.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptError {
    pub file: String,
    /// From 1. 0 when it has no place in the script.
    pub line: u32,
    pub message: String,
    /// That line of the script.
    pub code: String,
}

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        if self.line == 0 {
            return write!(f, "{}: {}", self.file, self.message);
        }
        write!(f, "{}:{}: {}", self.file, self.line, self.message)?;
        if !self.code.is_empty() {
            write!(f, "\n  {} | {}", self.line, self.code)?;
        }
        Ok(())
    }
}

impl std::error::Error for ScriptError {}

impl ScriptError {
    pub fn at(file: &str, source: &str, line: u32, message: impl Into<String>) -> Self {
        let code = line
            .checked_sub(1)
            .and_then(|l| source.lines().nth(l as usize));
        let code = code.unwrap_or_default().trim();
        let mut short: String = code.chars().take(160).collect();
        if short.len() < code.len() {
            short.push('…');
        }
        Self {
            file: file.into(),
            line,
            message: message.into(),
            code: short,
        }
    }
}

impl Script {
    /// Reads the `meta` block. The rest is only looked at when it runs.
    pub fn parse(file: &str, source: &str) -> Result<Script, ScriptError> {
        let mut p = Parser { s: source, at: 0 };
        let error = |at: usize, message: String| {
            let line = source[..at].matches('\n').count() as u32 + 1;
            ScriptError::at(file, source, line, message)
        };
        if source.len() > MAX_SCRIPT {
            return Err(error(0, "The script is too long.".into()));
        }
        p.eat("\u{feff}");
        p.space();
        let start = p.at;
        let export = p.word("export").then_some(start);
        if !(p.word("const") && p.word("meta") && p.eat("=")) {
            return Err(error(
                start,
                "A workflow starts with `export const meta = { name: '…', description: '…' }`."
                    .into(),
            ));
        }
        p.space();
        let at = p.at;
        let value = p.value(0).map_err(|e| {
            error(
                p.at.min(source.len()),
                format!("`meta` has to be plain values, without variables, calls or `${{}}`: {e}"),
            )
        })?;
        let meta = Meta::deserialize(value).map_err(|e| error(at, format!("In `meta`: {e}")))?;
        if let Err(e) = check_name(&meta.name) {
            return Err(error(at, format!("In `meta`: {e}")));
        }
        if meta.description.trim().is_empty() {
            return Err(error(at, "In `meta`: the description is empty".into()));
        }
        Ok(Script {
            file: file.into(),
            meta,
            source: source.into(),
            group: None,
            export,
        })
    }

    /// The script as the inside of a function. Every line keeps its number.
    pub(crate) fn body(&self) -> String {
        let mut body = self.source.to_string();
        if let Some(at) = self.export {
            body.replace_range(at..at + "export".len(), "      ");
        }
        body
    }
}

/// Names become commands and file names.
pub fn check_name(name: &str) -> Result<()> {
    let fine = |c: char| c.is_ascii_alphanumeric() || "-_".contains(c);
    if name.is_empty() || name.len() > 64 || !name.chars().all(fine) {
        bail!("the name `{name}` has to be 1 to 64 letters, digits, `-` or `_`");
    }
    Ok(())
}

/// Reads plain values as JavaScript writes them.
struct Parser<'a> {
    s: &'a str,
    at: usize,
}

impl Parser<'_> {
    fn rest(&self) -> &str {
        &self.s[self.at..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += c.len_utf8();
        Some(c)
    }

    fn eat(&mut self, what: &str) -> bool {
        self.space();
        let found = self.rest().starts_with(what);
        if found {
            self.at += what.len();
        }
        found
    }

    fn word(&mut self, word: &str) -> bool {
        self.space();
        let mut after = match self.rest().strip_prefix(word) {
            Some(after) => after.chars(),
            None => return false,
        };
        let whole = !after.next().is_some_and(in_name);
        if whole {
            self.at += word.len();
        }
        whole
    }

    /// Spaces and comments.
    fn space(&mut self) {
        loop {
            let rest = self.rest();
            let trimmed = rest.trim_start();
            let skip = if let Some(comment) = trimmed.strip_prefix("//") {
                comment.find('\n').map_or(comment.len(), |n| n + 1) + 2
            } else if let Some(comment) = trimmed.strip_prefix("/*") {
                comment.find("*/").map_or(comment.len(), |n| n + 2) + 2
            } else {
                0
            };
            self.at += rest.len() - trimmed.len() + skip;
            if skip == 0 {
                return;
            }
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value> {
        if depth > MAX_DEPTH {
            bail!("it is nested too deeply");
        }
        self.space();
        match self.peek() {
            Some('{') => self.object(depth),
            Some('[') => {
                self.at += 1;
                let mut out = vec![];
                while !self.eat("]") {
                    out.push(self.value(depth + 1)?);
                    if !self.eat(",") && !self.rest().starts_with(']') {
                        bail!("a `,` or `]` is missing");
                    }
                }
                Ok(out.into())
            }
            Some('\'' | '"' | '`') => self.string().map(Value::from),
            Some(c) if c.is_ascii_digit() || "-+.".contains(c) => self.number(),
            Some(c) if in_name(c) => {
                let name = self.name();
                Ok(match &*name {
                    "true" => true.into(),
                    "false" => false.into(),
                    "null" | "undefined" => Value::Null,
                    _ => bail!("`{name}` is not one"),
                })
            }
            Some(c) => bail!("`{c}` is not expected here"),
            None => bail!("the file ends too early"),
        }
    }

    fn object(&mut self, depth: usize) -> Result<Value> {
        self.at += 1;
        let mut out = Map::new();
        while !self.eat("}") {
            let key = match self.peek() {
                Some('\'' | '"') => self.string()?,
                Some(c) if in_name(c) => self.name(),
                Some(c) => bail!("`{c}` is not expected here"),
                None => bail!("the file ends too early"),
            };
            if !self.eat(":") {
                bail!("a `:` is missing after `{key}`");
            }
            let value = self.value(depth + 1)?;
            // Left out, as in JavaScript.
            if !value.is_null() {
                out.insert(key, value);
            }
            if !self.eat(",") && !self.rest().starts_with('}') {
                bail!("a `,` or `}}` is missing");
            }
        }
        Ok(out.into())
    }

    fn name(&mut self) -> String {
        let rest = self.rest();
        let len = rest.find(|c| !in_name(c)).unwrap_or(rest.len());
        let name = rest[..len].to_string();
        self.at += len;
        name
    }

    fn number(&mut self) -> Result<Value> {
        let rest = self.rest();
        let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || "+-._".contains(c)));
        let text = &rest[..end.unwrap_or(rest.len())];
        let plain = text.replace('_', "");
        let plain = plain.strip_prefix('+').unwrap_or(&plain);
        let len = text.len();
        let value = match plain.parse::<i64>() {
            Ok(n) => n.into(),
            Err(_) => match plain.parse::<f64>() {
                Ok(n) if n.is_finite() => n.into(),
                _ => bail!("`{text}` is not a number"),
            },
        };
        self.at += len;
        Ok(value)
    }

    fn string(&mut self) -> Result<String> {
        let start = self.at;
        let quote = self.next();
        let mut out = String::new();
        loop {
            let Some(c) = self.next() else {
                self.at = start;
                bail!("this text has no end");
            };
            match c {
                _ if Some(c) == quote => return Ok(out),
                '$' if quote == Some('`') && self.peek() == Some('{') => {
                    bail!("`${{}}` is not allowed here")
                }
                '\n' if quote != Some('`') => {
                    self.at = start;
                    bail!("this text has no end")
                }
                '\\' => self.escape(&mut out)?,
                c => out.push(c),
            }
        }
    }

    fn escape(&mut self, out: &mut String) -> Result<()> {
        match self.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('0') => out.push('\0'),
            Some('\n') => {}
            Some(kind @ ('u' | 'x')) => {
                let mut unit = self.hex(kind)?;
                if (0xd800..0xdc00).contains(&unit) && self.rest().starts_with("\\u") {
                    self.at += 2;
                    let low = self.hex('u')?;
                    unit = 0x10000 + ((unit - 0xd800) << 10) + (low.wrapping_sub(0xdc00) & 0x3ff);
                }
                out.push(char::from_u32(unit).unwrap_or(char::REPLACEMENT_CHARACTER));
            }
            Some(c) => out.push(c),
            None => bail!("the file ends too early"),
        }
        Ok(())
    }

    fn hex(&mut self, kind: char) -> Result<u32> {
        let rest = self.rest();
        let (digits, len) = match rest.strip_prefix('{').and_then(|r| r.split_once('}')) {
            Some((digits, _)) if kind == 'u' => (digits, digits.len() + 2),
            _ => {
                let n = if kind == 'u' { 4 } else { 2 };
                (rest.get(..n).unwrap_or_default(), n)
            }
        };
        let Ok(unit) = u32::from_str_radix(digits, 16) else {
            bail!("`\\{kind}` is not followed by a code")
        };
        self.at += len;
        Ok(unit)
    }
}

fn in_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrong(source: &str) -> String {
        Script::parse("x.js", source).unwrap_err().to_string()
    }

    #[test]
    fn reads_meta_as_people_write_it() {
        let s = Script::parse(
            "a.js",
            "// hello\n/* and\n more */\nexport const meta = {\n  name: 'find-flaky', \"description\": \"It\\'s \\u00e9 \\u{1F600} \\ud83d\\ude00\",\n  whenToUse: `always\nor never`, // why not\n  phases: [{ title: 'Scan', detail: 'x', model: undefined, extra: [1, -2.5, 1_000, true,], }, ],\n}\nreturn 1",
        )
        .unwrap();
        assert_eq!(s.meta.name, "find-flaky");
        assert_eq!(s.meta.description, "It's é 😀 😀");
        assert_eq!(s.meta.when.as_deref(), Some("always\nor never"));
        assert_eq!(s.meta.phases.len(), 1);
        assert_eq!(s.meta.phases[0].model, None);
        assert_eq!(s.body().len(), s.source.len());
        assert!(s.body().contains("\n       const meta"));
    }

    #[test]
    fn says_where_meta_is_wrong() {
        let e = wrong("export const meta = {\n  name: 'x',\n  description: make('x'),\n}");
        assert!(
            e.starts_with("x.js:3: `meta` has to be plain values"),
            "{e}"
        );
        assert!(e.contains("`make` is not one"), "{e}");
        assert!(e.ends_with("3 | description: make('x'),"), "{e}");
        assert!(wrong("export const meta = { name: `a${1}`, description: 'x' }").contains("${}"));
        assert!(wrong("const x = 1").contains("starts with `export const meta"));
        assert!(wrong("").contains("starts with"));
        assert!(wrong("export const meta = { name: 'a b', description: 'x' }").contains("`a b`"));
        assert!(wrong("export const meta = { name: 'a' }").contains("description"));
        assert!(wrong("export const meta = { name: 'a', description: ' ' }").contains("empty"));
        assert!(wrong("export const meta = { name: 'a").contains("no end"));
        assert!(wrong("export const meta = { name: '\\u12'").contains("not followed"));
        assert!(wrong(&format!("export const meta = {}", "[".repeat(99))).contains("deeply"));
        assert!(wrong("export const meta = { ...x }").contains("`.` is not expected"));
    }
}
