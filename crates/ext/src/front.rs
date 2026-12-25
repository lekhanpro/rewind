//! The settings at the top of a markdown file. They are YAML in name, but many files in use are not valid YAML (a
//! description with a colon in it is common), so this reads the small part that such files use, line by line. It
//! has no aliases, tags or recursion, so a hostile header costs no more than its length.

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Value {
    Text(String),
    List(Vec<String>),
    /// A mapping, or a list of mappings.
    Map(Vec<Vec<(String, String)>>),
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Front(Vec<(String, Value)>);

impl Front {
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
    pub fn text(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            Value::Text(t) if !t.trim().is_empty() => Some(t.trim()),
            _ => None,
        }
    }
    pub fn flag(&self, key: &str) -> Option<bool> {
        match self.text(key)?.to_ascii_lowercase().as_str() {
            "true" | "yes" | "on" | "1" => Some(true),
            "false" | "no" | "off" | "0" => Some(false),
            _ => None,
        }
    }
    /// A list, or text split at commas that are not inside brackets, as in `Read, Bash(a, b)`.
    pub fn list(&self, key: &str) -> Option<Vec<String>> {
        match self.get(key)? {
            Value::List(l) => Some(l.clone()),
            Value::Text(t) => Some(split(t)),
            Value::Map(_) => None,
        }
    }
    pub fn maps(&self, key: &str) -> &[Vec<(String, String)>] {
        match self.get(key) {
            Some(Value::Map(m)) => m,
            _ => &[],
        }
    }
}

/// The header and what follows it. Without a complete header everything is the body.
pub(crate) fn parse(text: &str) -> (Front, &str) {
    let none = (Front::default(), text);
    let Some(rest) = text.strip_prefix("---") else {
        return none;
    };
    let Some((first, rest)) = rest.split_once('\n') else {
        return none;
    };
    if !first.trim().is_empty() {
        return none;
    }
    let mut at = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            return (read(&rest[..at]), &rest[at + line.len()..]);
        }
        at += line.len();
    }
    none
}

fn read(text: &str) -> Front {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = vec![];
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        i += 1;
        if line.starts_with([' ', '\t', '-', '#']) {
            continue;
        }
        let Some((key, rest)) = pair(line) else {
            continue;
        };
        // Everything that belongs to this key: indented lines, blank ones, and list items at the same level.
        let from = i;
        while i < lines.len()
            && (lines[i].trim().is_empty()
                || lines[i].starts_with([' ', '\t'])
                || lines[i].starts_with("- ")
                || lines[i] == "-"
                || (rest.starts_with(['[', '{']) && lines[i].starts_with([']', '}'])))
        {
            i += 1;
        }
        out.push((key, value(rest, &lines[from..i])));
    }
    Front(out)
}

fn value(rest: &str, block: &[&str]) -> Value {
    let rest = rest.trim();
    if rest.starts_with(['|', '>'])
        && rest[1..]
            .split('#')
            .next()
            .unwrap_or("")
            .trim()
            .chars()
            .all(|c| matches!(c, '+' | '-' | '0'..='9'))
    {
        return Value::Text(literal(block, rest.starts_with('>')));
    }
    if rest.is_empty() || rest.starts_with('#') {
        return nested(block);
    }
    let mut all = rest.to_string();
    for line in block.iter().map(|l| l.trim()).filter(|l| !l.is_empty()) {
        all.push(' ');
        all.push_str(line);
    }
    if let Some(inner) = all.strip_prefix('[') {
        let inner = inner.rsplit_once(']').map_or(inner, |i| i.0);
        return Value::List(split(inner));
    }
    if let Some(inner) = all.strip_prefix('{') {
        let inner = inner.rsplit_once('}').map_or(inner, |i| i.0);
        let pairs = split_raw(inner);
        let pairs = pairs.iter().filter_map(|p| pair(p.trim()));
        return Value::Map(vec![pairs.map(|(k, v)| (k, scalar(v))).collect()]);
    }
    Value::Text(scalar(&all))
}

fn literal(block: &[&str], fold: bool) -> String {
    let indent = |l: &&&str| l.len() - l.trim_start().len();
    let least = block.iter().filter(|l| !l.trim().is_empty());
    let least = least.map(|l| indent(&l)).min().unwrap_or(0);
    let lines: Vec<&str> = block.iter().map(|l| l.get(least..).unwrap_or("")).collect();
    let text = lines.join("\n");
    let text = text.trim();
    if !fold {
        return text.into();
    }
    text.split("\n\n")
        .map(|p| p.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>()
        .join("\n")
}

fn nested(block: &[&str]) -> Value {
    let mut items: Vec<String> = vec![];
    let mut maps: Vec<Vec<(String, String)>> = vec![];
    for line in block {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (new, line) = match line.strip_prefix("- ") {
            Some(l) => (true, l.trim()),
            None => (false, line),
        };
        let quoted = line.starts_with(['"', '\'']);
        match pair(line).filter(|_| !quoted || !new) {
            Some((key, v)) => {
                if new || maps.is_empty() {
                    maps.push(vec![]);
                }
                maps.last_mut().expect("just added").push((key, scalar(v)));
            }
            None if new => items.push(scalar(line)),
            // Text that runs on from the item above, or plain text that starts on its own line.
            None => match items.last_mut() {
                Some(last) => {
                    last.push(' ');
                    last.push_str(line);
                }
                None => items.push(format!("\n{line}")),
            },
        }
    }
    match (maps.is_empty(), items.first()) {
        (false, _) => Value::Map(maps),
        (true, Some(first)) if first.starts_with('\n') => {
            Value::Text(items.join(" ").trim().into())
        }
        _ => Value::List(items),
    }
}

/// `key: value`. The colon must be followed by a space or nothing.
fn pair(line: &str) -> Option<(String, &str)> {
    let mut from = 0;
    if let Some(q) = line.chars().next().filter(|c| matches!(c, '"' | '\'')) {
        from = line[1..].find(q)? + 2;
    }
    let at = from + line[from..].find(':')?;
    let rest = &line[at + 1..];
    let key = scalar(&line[..at]);
    ((rest.is_empty() || rest.starts_with([' ', '\t'])) && !key.is_empty())
        .then(|| (key, rest.trim()))
}

fn scalar(text: &str) -> String {
    let text = text.trim();
    let inner = |q: char| {
        let rest = text.strip_prefix(q)?;
        // The last quote, so that one in the middle that should have been escaped does no harm.
        Some(&rest[..rest.rfind(q)?])
    };
    if let Some(t) = inner('\'') {
        return t.replace("''", "'");
    }
    if let Some(t) = inner('"') {
        let mut out = String::new();
        let mut chars = t.chars();
        while let Some(c) = chars.next() {
            match (c, if c == '\\' { chars.next() } else { None }) {
                ('\\', Some('n')) => out.push('\n'),
                ('\\', Some('t')) => out.push('\t'),
                ('\\', Some(c @ ('"' | '\\' | '/' | ' '))) => out.push(c),
                ('\\', Some(c)) => {
                    out.push('\\');
                    out.push(c);
                }
                _ => out.push(c),
            }
        }
        return out;
    }
    let text = text.find(" #").map_or(text, |i| &text[..i]);
    text.trim_end().into()
}

fn split(text: &str) -> Vec<String> {
    let parts = split_raw(text);
    let parts = parts.iter().map(|p| scalar(p));
    parts.filter(|p| !p.is_empty()).collect()
}

fn split_raw(text: &str) -> Vec<&str> {
    let (mut out, mut from, mut depth, mut quote) = (vec![], 0, 0usize, None);
    for (i, c) in text.char_indices() {
        match (quote, c) {
            (Some(q), c) if q == c => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'')
                if matches!(text[from..i].trim_end().chars().last(), None | Some(':')) =>
            {
                quote = Some(c);
            }
            (None, '(' | '[' | '{') => depth += 1,
            (None, ')' | ']' | '}') => depth = depth.saturating_sub(1),
            (None, ',') if depth == 0 => {
                out.push(&text[from..i]);
                from = i + 1;
            }
            _ => {}
        }
    }
    out.push(&text[from..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_real_files_hold() {
        let (f, body) = parse(
            "---\nname: \"pdf\"\ndescription: Use when: the user says \"PDF\" # note\nlong: >-\n  one\n  two\n\n  three\n\
             lit: |\n  a\n    b\nlist:\n  - Read\n  - \"Bash(git: *)\"\nsame:\n- x\nflow: [a, 'b, c', d]\nmulti: [a,\n  b\n]\n\
             tools: Read, Bash(a, b)\npermissions:\n  - action: edit\n    effect: deny\n  - action: bash\n    effect: allow\n\
             map:\n  write: false\ninline: {edit: deny, x: \"y, z\"}\nyes: Yes\nwrap: starts\n  and goes on\n---\nbody\n---\n",
        );
        assert_eq!(body, "body\n---\n");
        assert_eq!(f.text("name"), Some("pdf"));
        assert_eq!(
            f.text("description"),
            Some("Use when: the user says \"PDF\"")
        );
        assert_eq!(f.text("long"), Some("one two\nthree"));
        assert_eq!(f.text("lit"), Some("a\n  b"));
        assert_eq!(f.list("list").unwrap(), ["Read", "Bash(git: *)"]);
        assert_eq!(f.list("same").unwrap(), ["x"]);
        assert_eq!(f.list("flow").unwrap(), ["a", "b, c", "d"]);
        assert_eq!(f.list("multi").unwrap(), ["a", "b"]);
        assert_eq!(f.list("tools").unwrap(), ["Read", "Bash(a, b)"]);
        assert_eq!(f.maps("permissions").len(), 2);
        assert_eq!(
            f.maps("permissions")[0][1],
            ("effect".into(), "deny".into())
        );
        assert_eq!(f.maps("map")[0][0], ("write".into(), "false".into()));
        assert_eq!(f.maps("inline")[0][1], ("x".into(), "y, z".into()));
        assert_eq!(f.flag("yes"), Some(true));
        assert_eq!(f.text("wrap"), Some("starts and goes on"));
    }

    #[test]
    fn broken_headers_are_body_and_nothing_panics() {
        for text in [
            "",
            "---",
            "---\n",
            "---\nname: x\n",
            "--- x\na: b\n---\n",
            "a\n---\nb: c\n---\n",
        ] {
            assert_eq!(parse(text).1, text);
        }
        let bits = [
            "---\n", "a", ":", " ", "\n", "- ", "[", "]", "{", "}", "\"", "'", "|", ">", "\\", "é",
            "#", ",",
        ];
        let mut seed = 7u64;
        for _ in 0..20_000 {
            let mut text = String::from("---\n");
            for _ in 0..24 {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                text.push_str(bits[(seed >> 33) as usize % bits.len()]);
            }
            text.push_str("\n---\n");
            let _ = parse(&text);
        }
    }
}
