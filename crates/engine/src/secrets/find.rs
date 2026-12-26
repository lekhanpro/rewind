//! Finds values that look like credentials. A false alarm costs more than it seems, as the model then works with a word it
//! cannot read. So only three things count: formats that a service gives its keys, private keys, and values whose name says
//! what they are. A hash or a number by itself never does.

use regex::{Captures, Regex};
use std::ops::Range;
use std::sync::LazyLock;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub at: Range<usize>,
    /// Words with `_` between them, for the placeholder and for the user.
    pub kind: &'static str,
    /// Random enough to be hidden wherever else it turns up.
    pub anywhere: bool,
    /// The tool had cut the text here, so this may be a part only.
    pub cut: bool,
}

/// Every kind there is.
pub const KINDS: &[&str] = &[
    "anthropic_key",
    "openai_key",
    "openrouter_key",
    "aws_key",
    "github_token",
    "gitlab_token",
    "slack_token",
    "stripe_key",
    "google_key",
    "api_key",
    "private_key",
    "password",
    "token",
    "secret",
];

/// Formats that services give their keys, from their own documentation or from keys they show there.
static FORMATS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    let all = [
        ("anthropic_key", r"\bsk-ant-[A-Za-z0-9_-]{20,}"),
        ("openrouter_key", r"\bsk-or-v1-[0-9a-f]{64}\b"),
        (
            "openai_key",
            r"\bsk-(?:proj|svcacct|admin)-[A-Za-z0-9_-]{20,}|\bsk-[A-Za-z0-9]{32,}\b",
        ),
        ("aws_key", r"\b(?:AKIA|ASIA)[A-Z2-7]{16}\b"),
        (
            "github_token",
            r"\bgh[pousr]_[A-Za-z0-9]{36,255}\b|\bgithub_pat_[A-Za-z0-9_]{60,255}\b",
        ),
        ("gitlab_token", r"\bglpat-[A-Za-z0-9_-]{20,}"),
        (
            "slack_token",
            r"\bxox[abeoprs]-[A-Za-z0-9-]{20,}|\bxapp-[0-9]-[A-Za-z0-9-]{20,}",
        ),
        (
            "stripe_key",
            r"\b[rs]k_(?:live|test)_[A-Za-z0-9]{16,}\b|\bwhsec_[A-Za-z0-9+/=]{24,}",
        ),
        (
            "google_key",
            r"\bAIza[A-Za-z0-9_-]{35}|\bGOCSPX-[A-Za-z0-9_-]{28}",
        ),
        (
            "api_key",
            r"\bgsk_[A-Za-z0-9]{40,}\b|\bxai-[A-Za-z0-9]{60,}\b|\bhf_[A-Za-z0-9]{34,}\b|\bnpm_[A-Za-z0-9]{36}\b|\bpypi-[A-Za-z0-9_-]{60,}|\btvly-[A-Za-z0-9-]{24,}|\bSG\.[A-Za-z0-9_-]{22}\.[A-Za-z0-9_-]{43}|\bdo[opr]_v1_[0-9a-f]{64}\b|\blin_api_[A-Za-z0-9]{40}\b|\bshp(?:at|ca|pa|ss)_[0-9a-fA-F]{32}\b|\bdapi[0-9a-f]{32}\b",
        ),
        ("private_key", r"\bAGE-SECRET-KEY-1[0-9A-Z]{58}\b"),
    ];
    let one = |(kind, format): (&'static str, &str)| (kind, regex(format));
    all.into_iter().map(one).collect()
});

fn regex(text: &str) -> Regex {
    Regex::new(text).expect("a fixed expression")
}

/// The last word of the name decides: `API_KEY`, but not `API_KEY_FILE` or `max_tokens`. Those with `key` come first, or
/// `SECRET_KEY` would be taken for a `SECRET` with something after it.
static NAME: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)secret[_-]?key[_-]?base|(?:(?:api|app|access|secret|token|private|auth|encryption|signing|master|account|service|client|session|webhook|deploy|role|jwt)[_-]?)+key|[a-z0-9_-]?(?:passwords?|passwd|passphrase)|[_-]pass|(?-i:[a-z0-9]Pass)|pwd|secret|token|credentials?",
    )
});

/// What follows a name, however the language writes that. Without a sign between them it is an option, as in
/// `--token abc`, or prose.
static VALUE: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r#"^["']?(\s*(?::=|=>|:|=)\s*|[ \t]+)(?:"([^"\s\\]{16,})"|'([^'\s\\]{16,})'|`([^`\s\\]{16,})`|([A-Za-z0-9+/=_.~!@#%^*-]{16,})(\()?)"#,
    )
});

/// The same where a quote stands before the name, as in `- "PASSWORD=..."`. It ends at that quote.
static IN_QUOTES: LazyLock<[Regex; 2]> = LazyLock::new(|| {
    ['"', '\''].map(|q| regex(&format!(r#"\A=([^\s{q}]{{6,}}?)\\?(?:[\s{q}]|\z)"#)))
});

/// What `grep` with lines around a match puts before each: `2-`, or `.env-2-`.
static GREP: LazyLock<Regex> = LazyLock::new(|| regex(r"\A(?:.*-)?[0-9]+-"));

/// A call, an index or a path to a value, up to the bracket or the end.
static CODE: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"\A[&*!]?[A-Za-z_$][\w$]*((?:!?\.|\?\.|::|->)[A-Za-z_$][\w$]*)*(?:([(\[<])|[,;)]*\z)")
});

/// Where a tool of ours has left something out, as `cut_middle` and `kept` say it.
static CUT_AFTER: LazyLock<Regex> = LazyLock::new(|| regex(r"\A\n\[\.\.\. [0-9,]+ bytes "));
static CUT_BEFORE: LazyLock<Regex> =
    LazyLock::new(|| regex(r"\A\[\.\.\. [0-9,]+ bytes .* \.\.\.\]\z"));

/// What stands in for a value, as a whole: `$NAME`, `${...}`, `<...>`, `{{...}}`, `%NAME%`, `[...]`.
static TEMPLATE: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r#"\A(?:\$(?:[({'"]|\w+(?:\z|[/:.,;$\["')>-]))|<(?:.*>|[<(])|\{(?:.*\}|\z)|%(?:.*%\z|[({\[<]|[0-9.]*[a-z]\z)|\[(?:.*\]|\z)|\*\w+[,;)]*\z|\((?:.*\)|\z))"#,
    )
});

/// What follows a name in capitals: in a line of a .env file, before a command, or in the YAML of containers.
static VARIABLE: LazyLock<Regex> = LazyLock::new(|| {
    let line = r#"([^\s"'`]\S{5,})\r?$"#;
    let quoted = r#""([^"\s]{6,})"|'([^'\s]{6,})'"#;
    let word = r#"([^\s"'`;&|()<>]{6,})(?:$|[\s;&|)])"#;
    regex(&format!(
        r"(?m)\A(?:=(?:{line}|{quoted}|{word})|: (?:{line}|(?:{quoted})\r?$))"
    ))
});

static URL: LazyLock<Regex> = LazyLock::new(|| {
    regex(r#"[a-z0-9]://([^\s/:@"'<>`]*):([^\s/@"'<>`\[\](),]{4,})@([^\s/:"'<>`]+)"#)
});

static BEARER: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)\b(?:bearer|basic) ([A-Za-z0-9+/=_.~-]{16,})"));

static BEGIN: LazyLock<Regex> =
    LazyLock::new(|| regex(r"-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?-----"));
static END: LazyLock<Regex> =
    LazyLock::new(|| regex(r"-----END (?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?-----"));

/// Lines of keys have 64 to 76 letters.
const KEY_LINE: usize = 60;
static RUN: LazyLock<Regex> = LazyLock::new(|| regex(r"[A-Za-z0-9+/=]+"));

/// Everything in `text` that looks like a credential, in order and without overlaps.
pub fn find(text: &str) -> Vec<Found> {
    let mut all = vec![];
    let mut add = |at: Range<usize>, kind, anywhere| {
        let (before, after) = (&text[..at.start], &text[at.end..]);
        let line = before.strip_suffix('\n').map(|b| b.rsplit('\n').next());
        let cut = after.starts_with(" [line cut]")
            || CUT_AFTER.is_match(after)
            || line.flatten().is_some_and(|l| CUT_BEFORE.is_match(l));
        all.push(Found {
            at,
            kind,
            anywhere,
            cut,
        });
    };
    for (kind, format) in FORMATS.iter() {
        for m in format.find_iter(text).filter(|m| !made_up(m.as_str())) {
            add(m.range(), *kind, true);
        }
    }
    private_keys(text, &mut |at| {
        let long = at.len() >= KEY_LINE;
        add(at, "private_key", long);
    });
    for word in NAME.find_iter(text) {
        let (start, end) = (name_start(text, word.start()), word.end());
        let name = &text[start..end];
        if name.to_lowercase().contains("public") {
            continue;
        }
        let rest = &text[end..];
        if let Some(c) = VALUE.captures(rest)
            && let Some(value) = value_of(&c, 2)
            && (name.starts_with("--") || !c[1].trim().is_empty())
            && !(c.get(5).is_some() && (c.get(6).is_some() || is_code(&rest[value.clone()])))
            && random(&rest[value.clone()])
        {
            add(end + value.start..end + value.end, kind_of(name), true);
        }
        let capitals = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_';
        let listed = GREP.find(name).map_or(0, |g| g.end());
        let own = name[listed..].trim_start_matches(['-', '.']);
        let before = text[..end - own.len()].chars().next_back();
        let how = match before {
            Some('"') => &IN_QUOTES[0],
            Some('\'') => &IN_QUOTES[1],
            _ => &*VARIABLE,
        };
        if own.bytes().all(capitals)
            && before.is_none_or(|c| c.is_whitespace() || ":+-\"'".contains(c))
            && let Some(c) = how.captures(rest)
            && let Some(value) = value_of(&c, 1)
            && (rest[..value.start].ends_with(['"', '\''])
                || !is_expression(&rest[value.clone()], rest.starts_with(':')))
            && is_password(own, &rest[value.clone()])
        {
            let odd = is_odd(&rest[value.clone()]);
            add(end + value.start..end + value.end, kind_of(name), odd);
        }
    }
    for c in URL.captures_iter(text) {
        let password = &c[2];
        // Names that are kept free for examples.
        let free = [
            "example.com",
            "example.org",
            "example.net",
            ".example",
            ".test",
            ".invalid",
        ];
        if !made_up(password) && password != &c[1] && !free.iter().any(|f| c[3].ends_with(f)) {
            let at = c.get(2).map(|m| m.range()).unwrap_or_default();
            add(at, "password", is_odd(password));
        }
    }
    for c in BEARER.captures_iter(text).filter(|c| random(&c[1])) {
        let at = c.get(1).map(|m| m.range()).unwrap_or_default();
        add(at, "token", true);
    }
    // The first of several that begin in the same place is the one that knows most about it.
    all.sort_by_key(|f| (f.at.start, std::cmp::Reverse(f.at.end)));
    let mut end = 0;
    all.retain(|f| {
        let free = f.at.start >= end;
        if free {
            end = f.at.end;
        }
        free
    });
    all
}

/// Names can have a path before them, as in `spring.datasource.password`.
fn name_start(text: &str, at: usize) -> usize {
    let part = |b: &u8| b.is_ascii_alphanumeric() || b"_.-".contains(b);
    at - text.as_bytes()[..at]
        .iter()
        .rev()
        .take(100)
        .take_while(|b| part(b))
        .count()
}

/// Without quotes it may only say where the value is, as in `password: process.env.DB_2` or `token = IN_USE_2`.
fn is_code(value: &str) -> bool {
    let name = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_';
    let first = value.split('.').next().unwrap_or_default();
    let constant = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_';
    first.len() < value.len() && first.bytes().all(name)
        || value.contains('_') && value.bytes().all(constant)
}

/// The same where a password may stand without quotes: `z.string().min(1),`, `process.env.DB_2` or `Optional[str]`. No line
/// of YAML ends with a comma, but those of code do.
fn is_expression(value: &str, yaml: bool) -> bool {
    let Some(c) = CODE.captures(value) else {
        return yaml && value.ends_with([',', ';']);
    };
    let path = c.get(1).is_some();
    if c.get(2).is_some() {
        let end = value.trim_end_matches([',', ';', ':']);
        return path || end.ends_with(['(', ')', '[', ']', '{', '>']);
    }
    let known = ["process", "os", "env", "config", "settings", "self", "this"];
    let root = value.split(|c: char| !c.is_alphanumeric()).next();
    path && (yaml || root.is_some_and(|r| known.contains(&r)))
        || yaml && value.ends_with([',', ';', ')'])
}

fn value_of(c: &Captures, first: usize) -> Option<Range<usize>> {
    (first..c.len()).find_map(|n| c.get(n)).map(|m| m.range())
}

fn kind_of(name: &str) -> &'static str {
    let name = name.to_lowercase();
    match () {
        _ if name.ends_with("key") => "api_key",
        _ if name.ends_with("token") => "token",
        _ if name.contains("pass") || name.ends_with("pwd") => "password",
        _ => "secret",
    }
}

/// A variable whose name asks for a secret, and a value that somebody may have thought up.
fn is_password(name: &str, value: &str) -> bool {
    if made_up(value) {
        return false;
    }
    let plain = |s: &str| -> String {
        let letters = s.chars().filter(|c| c.is_alphanumeric());
        letters.flat_map(char::to_lowercase).collect()
    };
    // As in RESET_PASSWORD="reset-password", which is the name of something.
    let (n, v) = (plain(name), plain(value));
    if n.contains(&v) || v.contains(&n) || value.contains("://") || is_path(value) {
        return false;
    }
    let digit = value.bytes().any(|b| b.is_ascii_digit());
    let letter = value.bytes().any(|b| b.is_ascii_alphabetic());
    let sign = value.contains(|c: char| c.is_ascii_punctuation() && !"_-.,:/".contains(c));
    kind_of(name) == "password" && (digit || sign) || value.len() >= 8 && digit && letter
}

fn is_path(value: &str) -> bool {
    let start = ["./", "../", "~/"].iter().any(|s| value.starts_with(s));
    let first = value.strip_prefix('/').and_then(|v| v.split_once('/'));
    start || first.is_some_and(|(dir, _)| dir.bytes().all(|b| b.is_ascii_lowercase()))
}

/// Stands in for a value that is somewhere else or still has to be put there.
fn made_up(value: &str) -> bool {
    const WORDS: &[&str] = &[
        "admin",
        "changeit",
        "default",
        "development",
        "docker",
        "guest",
        "localhost",
        "minioadmin",
        "mysql",
        "optional",
        "pass",
        "passwd",
        "password",
        "postgres",
        "postgresql",
        "rabbitmq",
        "redis",
        "required",
        "root",
        "secret",
        "string",
        "test",
        "testing",
        "token",
        "undefined",
        "user",
        "username",
    ];
    const PARTS: &[&str] = &[
        "...",
        "****",
        "123456789",
        "abcdefgh",
        "change-me",
        "change_me",
        "changeme",
        "dummy",
        "example",
        "fake",
        "hidden_",
        "insert",
        "placeholder",
        "redacted",
        "replace",
        "xxxx",
        "your-",
        "your_",
        "yourkey",
        "yourpass",
    ];
    let low = value.to_lowercase();
    let mut letters: Vec<u8> = low.bytes().collect();
    letters.sort_unstable();
    letters.dedup();
    letters.len() < 4
        || TEMPLATE.is_match(value)
        || ["${", "{{", "$(", "#{"].iter().any(|s| value.contains(s))
        || WORDS.contains(&low.as_str())
        || PARTS.iter().any(|p| low.contains(p))
}

/// Whether it is a mix that stands for nothing else, wherever it turns up. Letters and digits alone could be a name in code,
/// and so could signs that code is made of.
fn is_odd(value: &str) -> bool {
    let has = |what: fn(&u8) -> bool| value.as_bytes().iter().any(what);
    let sign = has(|b| b.is_ascii_punctuation() && !b"_-.,:;/()[]{}<>=".contains(b));
    random(value)
        || value.len() >= 8 && has(u8::is_ascii_alphabetic) && has(u8::is_ascii_digit) && sign
}

/// Whether nobody would think of this value or say it: long, with digits spread among the letters. Names in code can be
/// long too, but they keep their digits together.
fn random(value: &str) -> bool {
    if value.len() < 16 || made_up(value) || is_path(value) || value.contains("://") {
        return false;
    }
    let bytes = value.as_bytes();
    let turns = bytes.windows(2).filter(|w| {
        w[0].is_ascii_digit() && w[1].is_ascii_alphabetic()
            || w[0].is_ascii_alphabetic() && w[1].is_ascii_digit()
    });
    let mut count = [0u32; 256];
    bytes.iter().for_each(|b| count[*b as usize] += 1);
    let n = bytes.len() as f32;
    let shares = count.iter().filter(|c| **c > 0).map(|c| *c as f32 / n);
    let bits: f32 = shares.map(|p| -p * p.log2()).sum();
    turns.count() >= 3 && bits >= 3.0
}

/// The lines of private keys, each by itself. So whatever stands before them stays: line numbers, the signs of a diff, or
/// the indentation of a YAML file.
fn private_keys(text: &str, add: &mut impl FnMut(Range<usize>)) {
    let mut done = 0;
    for begin in BEGIN.find_iter(text) {
        if begin.end() < done {
            continue;
        }
        let line_end = text[begin.end()..]
            .find('\n')
            .map_or(text.len(), |i| begin.end() + i);
        let rest = &text[begin.end()..line_end];
        // All in one line, with `\n` spelled out, as in JSON.
        if RUN.find_iter(rest).any(|r| r.len() >= KEY_LINE) {
            let end = END.find(rest).map_or(rest.len(), |e| e.start());
            let end = rest[..end].find(" [line cut]").unwrap_or(end);
            let body = rest[..end].trim_end_matches(['\r', '"', '\'', ' ', ',']);
            add(begin.end()..begin.end() + body.len());
            done = begin.end() + end;
            continue;
        }
        // A diff puts a sign before every line, which would pass for a part of the key.
        let start = text[..begin.start()].rfind('\n').map_or(0, |i| i + 1);
        let sign = text[start..begin.start()].ends_with('+');
        done = lines_of_key(text, line_end + 1, sign, add);
    }
    // The start was not shown.
    for end in END.find_iter(text).filter(|e| e.start() >= done) {
        let start = text[..end.start()].rfind('\n').map_or(0, |i| i + 1);
        let sign = text[start..end.start()].ends_with('+');
        let mut found = vec![];
        let mut at = start;
        while at > 0 {
            let from = text[..at - 1].rfind('\n').map_or(0, |i| i + 1);
            let Some(run) = run_in(&text[from..at - 1], sign) else {
                break;
            };
            // Only the last line can be short.
            if run.len() < KEY_LINE && !found.is_empty() {
                break;
            }
            found.push(from + run.start..from + run.end);
            at = from;
        }
        if found.iter().any(|f| f.len() >= KEY_LINE) {
            found.into_iter().rev().for_each(&mut *add);
        }
    }
}

/// Goes on from the line after BEGIN. Returns where the key ends.
fn lines_of_key(text: &str, from: usize, sign: bool, add: &mut impl FnMut(Range<usize>)) -> usize {
    let mut at = from.min(text.len());
    let mut began = false;
    for line in text[at..].split_inclusive('\n') {
        let whole = line.trim_end_matches(['\n', '\r']);
        if END.is_match(whole) {
            break;
        }
        let run = run_in(whole, sign);
        match run {
            Some(run) if run.len() >= KEY_LINE => {
                add(at + run.start..at + run.end);
                began = true;
            }
            // The last line, unless it is about something else.
            Some(run) if began => {
                add(at + run.start..at + run.end);
                let next = text[at + line.len()..].lines().next().unwrap_or_default();
                if run_in(next, sign).is_none_or(|r| r.len() >= KEY_LINE) {
                    return at + line.len();
                }
            }
            _ if began => break,
            // Old keys and those of PGP begin with lines such as `DEK-Info: ...` and an empty one.
            _ if whole.contains(": ")
                || whole.trim_matches(|c: char| !c.is_alphabetic()).is_empty() => {}
            _ => break,
        }
        at += line.len();
    }
    at
}

/// The part of a line that can belong to a key: the last word, and nothing after it but signs.
fn run_in(line: &str, sign: bool) -> Option<Range<usize>> {
    let line = line.trim_end_matches(['\r', '"', '\'', ',', '\\', ' ']);
    let line = line.strip_suffix("\\n").unwrap_or(line);
    let line = line.strip_suffix(" [line cut]").unwrap_or(line);
    let run = RUN
        .find_iter(line)
        .last()
        .filter(|m| m.end() == line.len())?;
    let before = line[..run.start()].chars().next_back();
    let alone = before.is_none_or(|c| "\t :-|\"'`".contains(c));
    let skip = (sign && run.as_str().starts_with('+')) as usize;
    let digits = run.as_str().bytes().all(|b| b.is_ascii_digit());
    (alone && !digits && run.len() > skip).then(|| run.start() + skip..run.end())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Made with `head -c 48 /dev/urandom | base64` and the like. Joined here, so that no scanner takes them for real.
    pub const LINE: &str = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7VJTUt9Us8cKj";

    fn all(text: &str) -> Vec<&str> {
        find(text).into_iter().map(|f| &text[f.at]).collect()
    }

    fn github() -> String {
        ["ghp", "_x7Kq2mVb9RtLw4Zc8NfYp3HsJd6GaUe1QoTi"].concat()
    }

    #[test]
    fn known_formats() {
        let tail = "q7Kx2mVb9RtLw4Zc8NfYp3HsJd6GaUe1QoTi5Bv0";
        for (start, tail) in [
            ("sk-ant-", tail),
            ("sk-proj-", tail),
            ("sk-", tail),
            ("AKIA", "J5K2QW7RT3YUPLM4"),
            ("glpat-", tail),
            ("xoxb-", "482910374655-q7Kx2mVb9RtLw4Zc"),
            ("sk_live_", tail),
            ("AIza", &tail[..35]),
            ("npm_", &tail[..36]),
            ("gsk_", tail),
        ] {
            let key = format!("{start}{tail}");
            assert_eq!(all(&format!("the key ({key}), used")), [&key], "{key}");
        }
        assert_eq!(
            all(&format!("https://{}@github.com/a/b", github())),
            [github()]
        );
        for no in [
            "sk-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
            "AKIAIOSFODNN7EXAMPLE",
            "ghp_123456789012345678901234567890123456",
            "sk-ant-api03-your-key-goes-here-1234",
            "task-0123456789abcdef0123456789abcdef01",
            "sk-toggleable__content",
        ] {
            assert!(all(no).is_empty(), "{no}");
        }
    }

    #[test]
    fn named_values() {
        let v = "q7Kx2mVb9RtLw4Zc8NfYp3Hs";
        for text in [
            format!("API_KEY={v}"),
            format!("    3\texport STRIPE_SECRET=\"{v}\""),
            format!("{{\"clientSecret\": \"{v}\", \"a\": 1}}"),
            format!("const apiKey = '{v}';"),
            format!("app.yml:12:  auth_token: {v}"),
            format!("deploy --token {v} --now"),
            format!("Authorization: Bearer {v}"),
            format!("https://x.y/a?access_token={v}&b=1"),
            format!("DB_PASS={v}"),
            format!("smtpPass: '{v}'"),
            format!("SECRET_KEY={v}"),
            format!("DJANGO_SECRET_KEY = \"{v}\""),
            format!("{{\"secretKey\": \"{v}\"}}"),
            format!("secret_key = '{v}'"),
            format!("SECRET_KEY_BASE={v}"),
            format!("SUPABASE_SERVICE_ROLE_KEY={v}"),
        ] {
            assert_eq!(all(&text), [v], "{text}");
        }
        for (text, want) in [
            ("DB_PASSWORD=hunter22", "hunter22"),
            ("POSTGRES_PASSWORD: tr0ub4dor", "tr0ub4dor"),
            ("DB_PASSWORD=p$w'0r\"d;x", "p$w'0r\"d;x"),
            ("PGPASSWORD=s3cr3t! psql -h db", "s3cr3t!"),
            ("+MAIL_PASSWORD='correct#horse'", "correct#horse"),
            ("postgres://app:hunter2@db.internal/app", "hunter2"),
            ("redis://:q8Wd-ax@cache:6379/0", "q8Wd-ax"),
            // Names of nodemailer, Rails, Django and Supabase.
            ("SMTP_PASS=s3cr3t!x", "s3cr3t!x"),
            ("JWT_KEY=k3yk4rd99", "k3yk4rd99"),
            ("SECRET_KEY=hunter22x", "hunter22x"),
            // Signs that could be code, or begin a template.
            ("A_PASSWORD=ab(c9x", "ab(c9x"),
            ("A_PASSWORD=hunter.22", "hunter.22"),
            ("A_PASSWORD=%9fQz7Lm", "%9fQz7Lm"),
            ("A_PASSWORD='$9f!Qz7L'", "$9f!Qz7L"),
            ("A_PASSWORD: '*9fQz-7L'", "*9fQz-7L"),
            // What grep prints around a match, and names in quotes.
            ("1:DB_HOST=x\n2-DB_PASSWORD=hunter22", "hunter22"),
            (".env-2-DB_PASSWORD=hunter22", "hunter22"),
            ("app/.env-12-DB_PASSWORD=hunter22", "hunter22"),
            ("  - \"POSTGRES_PASSWORD=tr0ub4dor\"", "tr0ub4dor"),
            ("[\"A=1\", \"DB_PASSWORD=tr0ub4dor\", 'B']", "tr0ub4dor"),
            ("sh -c 'PGPASSWORD=s3cr3t! psql'", "s3cr3t!"),
            (r#""env: \"DB_PASSWORD=tr0ub4dor\"""#, "tr0ub4dor"),
        ] {
            assert_eq!(all(text), [want], "{text}");
        }
    }

    #[test]
    fn ordinary_text_is_left_alone() {
        for text in [
            "checksum = \"9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08\"",
            "\"integrity\": \"sha512-v2kDEe57lecTulaDIuNTPy3Ry4gLGJ6Z1O3vE1krgXZNrsQ+LFTGHVxVjcXPs17LhbZVGedAJv8XZ1tvj5FvSg==\"",
            "golang.org/x/net v0.1.0 h1:hZ/3BUoy5aId7sCpA/Tc5lt8DkFgdVS2onTpJsZ/fl0=",
            "commit 4b825dc642cb6eb9a060e54bf8d69288fbee4904",
            "let token = self.tokens.next_token_2(input)?;",
            "password = get_password_from_vault_v2_or_env1(name)",
            "const password = process.env.DB_PASSWORD_2_A3_B4_C5;",
            "token: Option<SecretToken2>,",
            "max_tokens: 128000",
            "API_KEY_FILE=/run/secrets/api_key_1a2b3c4d5e6f",
            "PRIVATE_KEY=./certs/k8s2a1b/server3c.pem",
            "NEXT_PUBLIC_API_KEY=q7Kx2mVb9RtLw4Zc8NfYp3Hs",
            "RESET_PASSWORD=reset-password-1",
            "PASSWORD=$1",
            "PASSWORD=${DB_PASSWORD:-x1y2z3}",
            "PASSWORD=changeme123",
            "DB_PASSWORD=postgres",
            "API_KEY=<your key 1>",
            "private_key = ed25519.Ed25519PrivateKey.from_private_bytes(secret)",
            "postgresql://[user[:password]@][host][:port][/dbname]",
            "ssh://me:opensesame@example.com/repo",
            "SECRET_TOKEN = \"hunter22\"",
            "pub const ERROR_INVALID_PASSWORD: WIN32_ERROR = 86u32;",
            "const LINK_TOKEN: _type_5 = _type_5::LINK;",
            "expect(login({ password: 'hunter22' })).toBe(true)",
            "postgres://postgres:postgres@localhost:5432/test",
            "postgres://user:password@localhost/db",
            "http://${USER}:${PASS}@host/",
            "ssh://git@github.com:22/a/b",
            "-----BEGIN PRIVATE KEY-----\nlet parser = SecretKeyParserFactory",
            "`-----BEGIN PRIVATE KEY-----` begins a key, and what comes after it is hidden up to the end of the key.",
            "-----BEGIN CERTIFICATE-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7VJTUt9Us8cKj",
            "123e4567-e89b-12d3-a456-426614174000",
            "DATABASE_URL: z.string().min(1),\nAUTH_SECRET: z.string().min(1),\nSMTP_PASSWORD: z.string().min(1),",
            "DB_PASSWORD: Joi.string().min(8).required(),",
            "DB_PASSWORD: z.string({",
            "DB_PASSWORD: str(),",
            "API_KEY: process.env.STRIPE_LIVE_2,",
            "DB_PASSWORD: Optional[str]",
            "    DB_PASSWORD=os.environ[\"PG_1\"],",
            "    API_KEY=settings.API_KEY2,",
            "DB_PASSWORD: dbPass1,",
            "DB_PASS: Secret<string2>;",
            "PASSWORD=%s2 PASSWORD=%PG_PASS1% PASSWORD=$PG_PASS1",
            "PASSWORD=\"$HOME/pw1\"",
            "PASSWORD='{{ vault.pw1 }}' PASSWORD={vault_pw1}",
            "\"API_KEY={key_1}\"",
            "PASS: test_utf8_v2_x86",
            "BYPASS=2-pass-x264",
            "SECRET_KEY_FILE=/run/k3ys/1a2b",
        ] {
            assert!(all(text).is_empty(), "{text}: {:?}", all(text));
        }
    }

    #[test]
    fn only_what_nobody_would_write_is_hidden_everywhere() {
        let anywhere = |text: &str| find(text)[0].anywhere;
        assert!(anywhere("DB_PASSWORD=q7Kx2mVb9RtLw4Zc8N"));
        assert!(anywhere("DB_PASSWORD=C0rrect#horse9"));
        assert!(!anywhere("DB_PASSWORD=hunter22"));
        assert!(!anywhere("API_TOKEN=myService2"));
    }

    #[test]
    fn private_keys_line_by_line() {
        let (a, b, c) = (LINE, LINE.replace("MIIE", "x9Qa"), "AbC1=");
        let key = |before: &str, eol: &str| {
            let lines = [
                "-----BEGIN RSA PRIVATE KEY-----",
                a,
                &b,
                c,
                "-----END RSA PRIVATE KEY-----",
            ];
            let lines = lines.map(|l| format!("{before}{l}{eol}"));
            format!("one{eol}{}two{eol}", lines.concat())
        };
        for (before, eol) in [
            ("", "\n"),
            ("    ", "\n"),
            ("+", "\n"),
            ("-", "\n"),
            ("", "\r\n"),
            ("   12\t", "\n"),
            ("a/b.pem-3-", "\n"),
        ] {
            assert_eq!(all(&key(before, eol)), [a, &b, c], "{before:?} {eol:?}");
        }
        // Parts of it.
        let whole = key("", "\n");
        let middle = whole.find(&b).unwrap();
        assert_eq!(all(&whole[..middle]), [a]);
        assert_eq!(all(&whole[middle..]), [&b, c]);
        // With a head of its own, and in one line.
        let old = format!(
            "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,1F\n\n{a}\n{c}\n-----END RSA PRIVATE KEY-----"
        );
        assert_eq!(all(&old), [a, c]);
        let body = format!("\\n{a}\\n{c}\\n");
        let json = format!(
            "{{\"private_key\": \"-----BEGIN PRIVATE KEY-----{body}-----END PRIVATE KEY-----\\n\", \"x\": 1}}"
        );
        assert_eq!(all(&json), [&body]);
    }

    #[test]
    fn what_was_cut_off_is_known_as_such() {
        let key = github();
        let cut = |text: String| find(&text)[0].cut;
        assert!(cut(format!("x {key} [line cut]")));
        assert!(cut(format!("x {key}\n[... 12 bytes cut ...]\ny")));
        assert!(cut(format!("x\n[... 12 bytes cut ...]\n{key}")));
        let kept = "[... 17,019 bytes cut here. The whole output is in /tmp/rewind/output-1-1.txt: `read` ...]";
        assert!(cut(format!("x {key}\n{kept}\ny")));
        assert!(cut(format!("x\n{kept}\n{key}")));
        assert!(!cut(format!("x {key}\n[exit code 0]")));
        assert!(!cut(format!("{kept}\nx\n{key}\nz")));
    }
}
