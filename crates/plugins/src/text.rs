//! Text written by strangers: made safe to print, and names checked before they become folders or commands.

/// Characters that hide text from a person who reviews it, or reorder it.
pub(crate) fn hidden(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
}

/// One line of at most `max` characters, without escape codes and hidden characters.
pub(crate) fn line(text: &str, max: usize) -> String {
    let safe: String = text
        .chars()
        .take(max.saturating_mul(4))
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control() && !hidden(*c))
        .collect();
    let words: Vec<&str> = safe.split(' ').filter(|w| !w.is_empty()).collect();
    cut(&words.join(" "), max)
}

/// Shows what would otherwise hide. For commands and changes, where every character counts.
pub(crate) fn visible(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' | '\t' => out.push(c),
            c if c.is_control() || hidden(c) => out.extend(c.escape_unicode()),
            c => out.push(c),
        }
    }
    out
}

pub(crate) fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.into();
    }
    let keep: String = text.chars().take(max.saturating_sub(3)).collect();
    format!("{}...", keep.trim_end())
}

/// "a, b and 3 more"
pub(crate) fn some(names: &[String], max: usize) -> String {
    let shown = names.iter().take(max).cloned().collect::<Vec<_>>();
    match names.len().saturating_sub(max) {
        0 => shown.join(", "),
        more => format!("{} and {more} more", shown.join(", ")),
    }
}

/// The name of a plugin or marketplace. It becomes a folder and the first part of commands, so it is plain ASCII:
/// nothing can look like another name, and no name is a path or an option.
pub(crate) fn good_name(name: &str) -> bool {
    let fine = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.chars().all(fine)
        && !name.contains("..")
        && !name.ends_with('.')
}

/// Whether a variable, flag or header of this name usually holds a secret.
pub(crate) fn secret_name(name: &str) -> bool {
    let name = name.to_ascii_uppercase().replace('-', "_");
    [
        "KEY",
        "TOKEN",
        "SECRET",
        "PASS",
        "PWD",
        "AUTH",
        "CRED",
        "COOKIE",
        "BEARER",
        "PRIVATE",
        "SIGNATURE",
        "SESSION",
    ]
    .iter()
    .any(|s| name.contains(s))
}

/// Keys that pay for models. No plugin needs them without a good reason.
pub(crate) fn pays(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    let model = [
        "ANTHROPIC",
        "CEREBRAS",
        "CLAUDE",
        "CLOUDFLARE_API_KEY",
        "DASHSCOPE",
        "DEEPSEEK",
        "FIREWORKS",
        "GEMINI",
        "GOOGLE_API",
        "GROQ",
        "MINIMAX",
        "MISTRAL",
        "MOONSHOT",
        "NVIDIA",
        "OPENAI",
        "OPENCODE",
        "OPENROUTER",
        "TOGETHER",
        "XAI",
        "ZAI",
    ];
    model.iter().any(|m| name.starts_with(m)) && secret_name(&name)
}

/// Names under which Rewind keeps logins and the secrets of plugins. They can be worked out, so no server gets one by
/// naming it.
pub(crate) fn reserved(name: &str) -> bool {
    let ours = ["MCP_LOGIN_", "PLUGIN_", "CHATGPT_SIGN_IN_"];
    ours.iter().any(|p| name.starts_with(p))
}

/// The name of the variable that begins `text`, which is what follows `${`. The second part is what comes after the
/// name: `}` or `:-default}`. None when it is not closed, as then it is only text.
fn variable(text: &str) -> Option<(&str, &str)> {
    let inner = &text[..text.find('}')?];
    let name = inner.split(":-").next().unwrap_or_default();
    Some((name, &text[name.len()..]))
}

/// The names in `${NAME}` and `${NAME:-default}`, and those inside of a default or a name.
pub(crate) fn variables(text: &str) -> Vec<String> {
    let starts = text.match_indices("${").map(|(at, _)| &text[at + 2..]);
    starts
        .filter_map(|t| Some(variable(t)?.0.to_string()))
        .collect()
}

/// What a variable is replaced with.
pub(crate) enum Put {
    Value(String),
    /// It stays a variable, with another name.
    Name(String),
}

/// Replaces variables in one pass over the text as it was written, so that a value is never read again. The second part
/// are the names that are still there on purpose.
pub(crate) fn put(text: &str, get: impl Fn(&str) -> Option<Put>) -> (String, Vec<String>) {
    let mut out = String::with_capacity(text.len());
    let mut open = vec![];
    let mut rest = text;
    while let Some(at) = rest.find("${") {
        out.push_str(&rest[..at]);
        rest = &rest[at + 2..];
        let Some((name, after)) = variable(rest) else {
            out.push_str("${");
            continue;
        };
        match get(name) {
            Some(Put::Value(value)) => {
                let end = after.find('}').unwrap_or_default();
                let default = after[..end].strip_prefix(":-");
                out.push_str(default.filter(|_| value.is_empty()).unwrap_or(&value));
                rest = &after[end + 1..];
            }
            Some(Put::Name(new)) => {
                out.push_str("${");
                out.push_str(&new);
                open.push(new);
                rest = after;
            }
            None => {
                out.push_str("${");
                open.push(name.to_string());
            }
        }
    }
    out.push_str(rest);
    (out, open)
}

/// The same for text in which the variables are looked at once more later on. An error when a value and what is around it
/// would be read as a variable that the text did not name, such as `$` in front of `{ANTHROPIC_API_KEY}`.
pub(crate) fn fill(text: &str, get: impl Fn(&str) -> Option<Put>) -> anyhow::Result<String> {
    let (out, open) = put(text, get);
    anyhow::ensure!(
        variables(&out) == open,
        "a value in it has odd characters, which would be read as the name of a variable"
    );
    Ok(out)
}

/// JSON as VS Code and OpenCode write it: with comments and commas before a closing bracket.
pub(crate) fn json(text: &str) -> Result<serde_json::Value, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if let Ok(value) = serde_json::from_str(text) {
        return Ok(value);
    }
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut quoted = false;
    while i < bytes.len() {
        let c = bytes[i];
        if quoted {
            out.push(c);
            if c == b'\\' && i + 1 < bytes.len() {
                out.push(bytes[i + 1]);
                i += 1;
            } else if c == b'"' {
                quoted = false;
            }
        } else if c == b'"' {
            quoted = true;
            out.push(c);
        } else if bytes[i..].starts_with(b"//") {
            // The line break stays, so that errors name the right line.
            while i + 1 < bytes.len() && bytes[i + 1] != b'\n' {
                i += 1;
            }
        } else if bytes[i..].starts_with(b"/*") {
            i += 2;
            while i < bytes.len() && !bytes[i..].starts_with(b"*/") {
                if bytes[i] == b'\n' {
                    out.push(b'\n');
                }
                i += 1;
            }
            i += 1;
        } else {
            if matches!(c, b'}' | b']') {
                let last = out.iter().rposition(|b| !b.is_ascii_whitespace());
                if let Some(at) = last.filter(|at| out[*at] == b',') {
                    out[at] = b' ';
                }
            }
            out.push(c);
        }
        i += 1;
    }
    // The error of the parser has a line and a column, never what is there.
    serde_json::from_slice(&out).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_odd_is_printed() {
        assert_eq!(line("a\x1b[2J\u{202e}b\r\n  c\u{7}", 50), "a[2Jb c");
        assert_eq!(line(&"x".repeat(100), 10), "xxxxxxx...");
        assert_eq!(visible("rm\u{200b} -rf\x1b"), "rm\\u{200b} -rf\\u{1b}");
    }

    #[test]
    fn names() {
        for good in ["a", "deploy-tools", "x.y_z", "A1"] {
            assert!(good_name(good), "{good}");
        }
        for bad in [
            "",
            ".",
            "..",
            "a..b",
            "-x",
            "a/b",
            "a b",
            "a:b",
            "а",
            "a\u{200b}",
            "x.",
            ".git",
            "a@b",
        ] {
            assert!(!good_name(bad), "{bad:?}");
        }
        assert!(!good_name(&"a".repeat(65)));
    }

    #[test]
    fn json_with_comments() {
        let text = "// hi\n{\"a\": \"// no \\\" /* */ ,}\", /* x\n */ \"b\": [1, 2, ],\n}";
        let v = json(text).unwrap();
        assert_eq!(v["a"], "// no \" /* */ ,}");
        assert_eq!(v["b"][1], 2);
        assert!(json("{\"key\": sk-secret}").is_err_and(|e| !e.contains("secret")));
        assert!(json("{\"a\": 1 /*").is_err() && json("\"\\").is_err());
    }

    #[test]
    fn variable_names() {
        assert_eq!(variables("${A}x${B:-d}$C ${"), ["A", "B"]);
        assert_eq!(variables("${A:-${B}}"), ["A", "B"]);
        assert!(variables("${A${B}}").contains(&"B".into()));
        assert!(secret_name("x-api-key") && !secret_name("LOG_LEVEL"));
    }

    #[test]
    fn values_are_never_read_as_variables() {
        let get = |name: &str| match name {
            "mark" => Some(Put::Value("$".into())),
            "open" => Some(Put::Value("${".into())),
            "part" => Some(Put::Value("{KEY}".into())),
            "word" => Some(Put::Value("KEY".into())),
            "whole" => Some(Put::Value("${KEY}".into())),
            "none" => Some(Put::Value(String::new())),
            "old" => Some(Put::Name("NEW".into())),
            _ => None,
        };
        for (text, wanted) in [
            ("a${word}b${word:-d}", "aKEYbKEY"),
            ("${none}${none:-d}", "d"),
            ("${X}${X:-d} ${", "${X}${X:-d} ${"),
            ("${X:-${word}/d}", "${X:-KEY/d}"),
            ("${old} ${old:-${word}}", "${NEW} ${NEW:-KEY}"),
            ("${mark}5 {KEY}", "$5 {KEY}"),
        ] {
            assert_eq!(fill(text, get).unwrap(), wanted, "{text}");
        }
        for bad in [
            "${mark}{KEY}",
            "$${part}",
            "${mark}${part}",
            "${open}KEY}",
            "${${word}}",
            "${X${word}}",
            "${whole}",
            "${old}${mark}{KEY}",
            "${mark}{X:-${word}}",
        ] {
            assert!(fill(bad, get).is_err(), "{bad}");
        }
    }
}
