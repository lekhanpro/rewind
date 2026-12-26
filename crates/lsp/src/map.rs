//! What the files of a project define, found by looking at the beginning of each line. That needs no parser for each
//! language, works on code that is half written, and is right often enough for a map: it says where to look.

use anyhow::{Result, ensure};
use rw_core::LayerId;
use rw_layers::Layers;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

/// Files that are looked at, and how large one may be. Larger ones are data, or made by a program.
const MAX_FILES: usize = 8_000;
const MAX_FILE: u64 = 512 << 10;
const TIME: Duration = Duration::from_secs(10);
/// Of one line in a map, in characters.
const MAX_LINE: usize = 100;
/// More mentions in one file do not make a name more important.
const MOST_IN_ONE: u16 = 3;
/// Room for a map, in tokens.
pub const TOKENS: usize = 1_500;
const MOST_TOKENS: usize = 10_000;
/// As the engine counts them.
const BYTES_PER_TOKEN: usize = 3;

/// How definitions look in one family of languages.
struct Family {
    ends: &'static [&'static str],
    /// Words that can stand before the keyword.
    before: &'static [&'static str],
    /// The name comes after these.
    keys: &'static [&'static str],
    /// Functions have no keyword: a line at the margin with a name before its first bracket is one.
    bare: bool,
}

const FAMILIES: &[Family] = &[
    Family {
        ends: &["rs"],
        before: &["pub", "async", "unsafe", "const", "default", "extern"],
        keys: &[
            "fn",
            "struct",
            "enum",
            "trait",
            "type",
            "union",
            "mod",
            "const",
            "static",
            "macro_rules!",
        ],
        bare: false,
    },
    Family {
        ends: &["py", "pyi"],
        before: &["async"],
        keys: &["def", "class"],
        bare: false,
    },
    Family {
        ends: &[
            "ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "vue", "svelte",
        ],
        before: &["export", "default", "declare", "abstract", "async", "const"],
        keys: &[
            "function",
            "function*",
            "class",
            "interface",
            "type",
            "enum",
            "namespace",
            "const",
            "let",
            "var",
        ],
        bare: false,
    },
    Family {
        ends: &["go"],
        before: &[],
        keys: &["func", "type", "var", "const"],
        bare: false,
    },
    Family {
        ends: &[
            "java", "kt", "kts", "cs", "scala", "swift", "dart", "php", "groovy",
        ],
        before: &[
            "public",
            "private",
            "protected",
            "internal",
            "fileprivate",
            "open",
            "static",
            "final",
            "abstract",
            "sealed",
            "partial",
            "readonly",
            "data",
            "case",
            "inline",
            "suspend",
            "override",
            "implicit",
            "inner",
            "enum",
            "annotation",
            "indirect",
            "base",
            "value",
            "strictfp",
            "operator",
            "infix",
        ],
        keys: &[
            "class",
            "interface",
            "enum",
            "record",
            "object",
            "trait",
            "struct",
            "protocol",
            "extension",
            "actor",
            "mixin",
            "typealias",
            "typedef",
            "function",
            "func",
            "fun",
            "def",
            "@interface",
        ],
        bare: false,
    },
    Family {
        ends: &["rb"],
        before: &[],
        keys: &["class", "module", "def"],
        bare: false,
    },
    Family {
        ends: &["ex", "exs"],
        before: &[],
        keys: &["defmodule", "def", "defp", "defmacro", "defprotocol"],
        bare: false,
    },
    Family {
        ends: &["lua"],
        before: &["local"],
        keys: &["function"],
        bare: false,
    },
    Family {
        ends: &["zig"],
        before: &["pub", "export", "extern", "inline"],
        keys: &["fn", "const", "var"],
        bare: false,
    },
    Family {
        ends: &["c", "h", "cc", "cpp", "cxx", "hh", "hpp", "hxx", "m", "mm"],
        before: &["typedef", "static", "template", "export"],
        keys: &[
            "struct",
            "class",
            "enum",
            "union",
            "namespace",
            "@interface",
            "@protocol",
            "#define",
        ],
        bare: true,
    },
];

fn family(path: &Path) -> Option<&'static Family> {
    let end = path.extension()?.to_str()?;
    FAMILIES.iter().find(|f| f.ends.contains(&end))
}

/// Whether definitions in such files are found.
pub fn knows(path: &Path) -> bool {
    family(path).is_some()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Definition {
    pub name: String,
    /// From 1.
    pub line: u32,
    /// The line itself, with how deep it is inside others.
    pub text: String,
    pub inside: bool,
    /// Others cannot mean it when they use the name.
    own: bool,
    word: u32,
}

/// What one file holds.
#[derive(Debug, Default)]
pub struct Facts {
    pub all: Vec<Definition>,
    /// How often it mentions each name, by a hash of the name.
    words: HashMap<u32, u16>,
}

/// All files of a project as one layer sees them.
#[derive(Default)]
pub struct Scan {
    files: BTreeMap<PathBuf, Arc<Facts>>,
    /// There are more.
    cut: bool,
}

type Mark = (PathBuf, i64, i64, u64);

/// Keeps what it knows of files, so that the next look only reads those that changed.
#[derive(Clone, Default)]
pub struct Scanner(Arc<Mutex<HashMap<Mark, Arc<Facts>>>>);

/// Names of different languages have nothing to do with each other.
fn hash(family: &Family, word: &str) -> u32 {
    // FNV. Two names that meet only make a file a little too important.
    let language = family.ends[0].bytes();
    language
        .chain(word.bytes())
        .fold(0x811c_9dc5, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193))
}

fn is_part(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// The names in a text, with where each begins.
fn words(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let start = at + text[at..].find(is_part)?;
        let rest = &text[start..];
        let end = start + rest.find(|c| !is_part(c)).unwrap_or(rest.len());
        at = end;
        Some((start, &text[start..end]))
    })
}

/// Where `name` stands as a word of its own, in bytes.
pub fn find_word(line: &str, name: &str) -> Option<usize> {
    if name.chars().all(is_part) {
        return words(line).find(|w| w.1 == name).map(|w| w.0);
    }
    line.find(name)
}

fn name_at(text: &str) -> Option<&str> {
    let text = text.trim_start_matches(['*', '&', ' ']);
    let end = text
        .find(|c| !is_part(c) && c != '?' && c != '!')
        .unwrap_or(text.len());
    let name = text[..end].trim_end_matches(['?', '!']);
    let first = name.chars().next()?;
    (!first.is_numeric() && name != "_").then_some(name)
}

/// The name that this line defines.
fn defined<'a>(family: &Family, line: &'a str, margin: bool) -> Option<&'a str> {
    let mut rest = line;
    let mut moved = false;
    for _ in 0..8 {
        let word = rest.split(|c: char| c.is_whitespace() || c == '(' || c == '<' || c == '"');
        let word = word.into_iter().next()?;
        let after = &rest[word.len()..];
        if family.keys.contains(&word) {
            let mut after = after.trim_start();
            // `const fn`, `enum class` and `data class`: the last keyword counts.
            let next = after.split(|c: char| !is_part(c) && c != '!').next()?;
            let twice = family.keys.contains(&next) || family.before.contains(&next);
            if twice && after[next.len()..].starts_with(char::is_whitespace) {
                (rest, moved) = (after, true);
                continue;
            }
            // The type that a function of Go belongs to.
            if word == "func" && after.starts_with('(') {
                after = after.split_once(')')?.1.trim_start();
            }
            let name = name_at(after.strip_prefix("self.").unwrap_or(after))?;
            // `local.name` and `Some::Name`: the last part.
            let whole = after
                .split(|c: char| !is_part(c) && !".:".contains(c))
                .next();
            let last = whole.and_then(|w| w.rsplit(['.', ':']).find(|p| !p.is_empty()));
            return Some(last.filter(|_| family.ends != ["go"]).unwrap_or(name));
        }
        if !family.before.contains(&word) {
            break;
        }
        // `pub(crate)`, `extern "C"` and `template <typename T>`.
        let mut after = after.trim_start();
        for (open, close) in [('(', ')'), ('"', '"'), ('<', '>')] {
            if let Some(inner) = after.strip_prefix(open) {
                after = inner.split_once(close)?.1.trim_start();
            }
        }
        (rest, moved) = (after, true);
    }
    if !family.bare || !margin {
        return None;
    }
    // `static int name(`, `void Type::name(`, but not `name(...)`, which is a call or a macro.
    let head = rest.split_once('(')?.0.trim_end();
    if line.trim_end().ends_with(';') || line.starts_with(['#', '}', '{', '/', '*']) {
        return None;
    }
    let start = head.rfind(|c| !is_part(c)).map_or(0, |i| i + 1);
    let name = name_at(&head[start..])?;
    let words = [
        "if", "for", "while", "switch", "return", "else", "do", "sizeof", "case",
    ];
    let first = words_of(head).next()?;
    let typed = moved || words_of(head).count() > 1;
    (typed && !words.contains(&name) && !words.contains(&first) && !head.contains('='))
        .then_some(name)
}

/// Whether only this file can use it, as far as the line says.
fn is_own(family: &Family, code: &str, name: &str) -> bool {
    let starts = |words: &[&str]| words.iter().any(|w| code.starts_with(w));
    match family.ends[0] {
        // A module is known by what is in it.
        "rs" => {
            !code.starts_with("pub") && !code.starts_with("macro_rules!") || code.contains(" mod ")
        }
        "py" | "lua" => name.starts_with('_') || code.starts_with("local "),
        "ts" => !code.starts_with("export"),
        "zig" => !code.starts_with("pub"),
        "java" => starts(&["private ", "fileprivate "]),
        "ex" => starts(&["defp "]),
        "c" => code.starts_with("static "),
        _ => false,
    }
}

/// How much a name says by itself. `Session` and `open_layer` are rarely anything else, `next` and `one` often are.
fn distinct(name: &str) -> u32 {
    let mixed = name.contains(char::is_uppercase) || name.trim_matches('_').contains('_');
    if mixed && name.len() > 3 || name.len() > 9 {
        4
    } else {
        1
    }
}

/// Tests, examples and the like say less about how a project is built.
fn is_aside(path: &Path) -> bool {
    let name = path.file_stem().and_then(|n| n.to_str()).unwrap_or("");
    let part = |p: &std::ffi::OsStr| {
        let names = [
            "test",
            "tests",
            "__tests__",
            "spec",
            "bench",
            "benches",
            "examples",
            "fixtures",
            "testdata",
            "vendor",
        ];
        names.iter().any(|n| p == *n)
    };
    path.iter().any(part)
        || name.starts_with("test_")
        || ["_test", "_tests", ".test", ".spec", "_spec"]
            .iter()
            .any(|e| name.ends_with(e))
}

/// The line without comments and what is in quotes, whose words are only words.
fn bare<'a>(line: &'a str, hash_begins: bool, out: &mut Vec<&'a str>) {
    out.clear();
    let bytes = line.as_bytes();
    let (mut from, mut at) = (0, 0);
    while at < bytes.len() {
        let c = bytes[at];
        let ends =
            c == b'#' && hash_begins || c == b'/' && matches!(bytes.get(at + 1), Some(b'/' | b'*'));
        if ends || c == b'*' && line[..at].trim().is_empty() {
            break;
        }
        // A single quote alone is a lifetime or an apostrophe.
        let closes = |q: u8| {
            let mut n = at + 1;
            while n < bytes.len() && bytes[n] != q {
                n += if bytes[n] == b'\\' { 2 } else { 1 };
            }
            (n < bytes.len()).then_some(n)
        };
        if matches!(c, b'"' | b'\'' | b'`')
            && let Some(end) = closes(c)
        {
            out.push(&line[from..at]);
            (from, at) = (end + 1, end + 1);
            continue;
        }
        at += 1;
    }
    out.push(&line[from..at]);
}

fn words_of(text: &str) -> impl Iterator<Item = &str> {
    words(text).map(|w| w.1)
}

fn look(path: &Path, text: &str) -> Facts {
    let mut out = Facts::default();
    let Some(family) = family(path) else {
        return out;
    };
    let python = family.ends.contains(&"py");
    let hash_begins = python || matches!(family.ends[0], "rb" | "ex");
    // There a dot is followed by a method, and not by something of a module.
    let methods = matches!(family.ends[0], "rs" | "c" | "java");
    let mut pieces = vec![];
    let mut quiet = false;
    for (n, line) in text.lines().enumerate() {
        // Long comments and texts, as far as one can tell from outside.
        let was = quiet;
        if python {
            let marks = line.matches("\"\"\"").count() + line.matches("'''").count();
            quiet ^= marks % 2 == 1;
        } else if let Some(open) = line.rfind("/*").filter(|_| !quiet) {
            quiet = !line[open..].contains("*/") && !line[..open].contains("//");
        } else if quiet {
            quiet = !line.contains("*/");
        }
        let code = line.trim_start();
        if was || code.is_empty() || line.len() > 2_000 {
            continue;
        }
        bare(line, hash_begins, &mut pieces);
        for piece in &pieces {
            for (at, word) in words(piece).filter(|w| w.1.len() > 2) {
                if !(methods && piece[..at].ends_with('.')) {
                    let count = out.words.entry(hash(family, word)).or_default();
                    *count = count.saturating_add(1);
                }
            }
        }
        let depth = line.len() - code.len();
        let Some(name) = defined(family, code, depth == 0) else {
            continue;
        };
        let deep: usize = line[..depth]
            .chars()
            .map(|c| if c == '\t' { 4 } else { 1 })
            .sum();
        out.all.push(Definition {
            name: name.into(),
            line: n as u32 + 1,
            text: format!("{}{}", " ".repeat(deep.min(12)), cut(code)),
            inside: depth > 0,
            own: is_own(family, code, name),
            word: hash(family, name),
        });
    }
    out
}

/// One line of code, short enough for a list.
pub fn cut(code: &str) -> String {
    let code = code.trim_end().trim_end_matches(['{', ' ']);
    let mut out: String = code
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_LINE)
        .collect();
    if out.len() < code.len() {
        out.push('…');
    }
    out
}

impl Scanner {
    /// Reads what it does not know yet of the files as seen from `layer`.
    pub async fn scan(&self, files: &Layers, layer: Option<LayerId>) -> Result<Scan> {
        let known = self.clone();
        let out = Arc::new(Mutex::new((Scan::default(), HashSet::new())));
        let to = out.clone();
        let whole = files
            .walk(layer, TIME, move |f| {
                if family(f.path).is_none() || f.size() > MAX_FILE {
                    return true;
                }
                let mark = f.mark();
                let mut known = known.0.lock().unwrap_or_else(PoisonError::into_inner);
                let facts = known.entry(mark.clone()).or_insert_with(|| {
                    let data = f.read().unwrap_or_default();
                    Arc::new(look(f.path, &String::from_utf8_lossy(&data)))
                });
                let mut to = to.lock().unwrap_or_else(PoisonError::into_inner);
                to.0.files.insert(f.path.into(), facts.clone());
                to.1.insert(mark);
                to.0.files.len() < MAX_FILES
            })
            .await?;
        let (mut scan, seen) =
            std::mem::take(&mut *out.lock().unwrap_or_else(PoisonError::into_inner));
        scan.cut = !whole;
        let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        // Lanes of a race see different files at the same time, so older ones stay for a while.
        if known.len() > MAX_FILES * 2 {
            known.retain(|mark, _| seen.contains(mark));
        }
        Ok(scan)
    }
}

impl Scan {
    /// Where things with exactly this name are defined.
    pub fn named(&self, name: &str) -> Vec<(&Path, &Definition)> {
        let mut out = vec![];
        for (path, facts) in &self.files {
            out.extend(
                facts
                    .all
                    .iter()
                    .filter(|d| d.name == name)
                    .map(|d| (path.as_path(), d)),
            );
        }
        out
    }

    /// The files at and below `at` with what they define, those first that others refer to most, in about `tokens`.
    pub fn map(&self, at: &Path, tokens: Option<usize>) -> Result<String> {
        let room = tokens.unwrap_or(TOKENS).clamp(100, MOST_TOKENS) * BYTES_PER_TOKEN;
        let mine: Vec<_> = self
            .files
            .iter()
            .filter(|(p, _)| p.starts_with(at))
            .collect();
        ensure!(
            !mine.is_empty(),
            "There is no code that this knows at {}. Use `ls` or `glob`.",
            at.display()
        );
        // Of one file everything counts, also what lies inside of others.
        let alone = mine.len() == 1 && mine[0].0 == at;

        // How often each name is mentioned in files that do not define it, and in how many it is defined.
        let mut names: HashMap<u32, (u32, u32)> = HashMap::new();
        for d in mine.iter().flat_map(|(_, f)| &f.all).filter(|d| !d.own) {
            names.entry(d.word).or_default();
        }
        for facts in self.files.values() {
            let mut here: Vec<u32> = facts.all.iter().map(|d| d.word).collect();
            here.sort_unstable();
            here.dedup();
            for d in facts.all.iter().filter(|d| !d.own && !d.inside) {
                if let Some((_, homes)) = names.get_mut(&d.word) {
                    *homes += 1;
                }
            }
            for (word, count) in &facts.words {
                if let Some((used, _)) = names.get_mut(word)
                    && here.binary_search(word).is_err()
                {
                    *used += (*count).min(MOST_IN_ONE) as u32;
                }
            }
        }
        // A name that many files have, such as `main`, says little about any of them.
        let score = |path: &Path, d: &Definition| {
            if d.own {
                return 0;
            }
            let (used, homes) = names.get(&d.word).copied().unwrap_or_default();
            let homes = homes.max(1);
            let aside = if is_aside(path) { 8 } else { 1 };
            used * 16 * distinct(&d.name) / (homes * homes * aside)
        };
        let mut picks: Vec<(u32, usize, &Definition)> = vec![];
        let mut weight = vec![0; mine.len()];
        for (n, (path, facts)) in mine.iter().enumerate() {
            for d in facts.all.iter().filter(|d| alone || !d.inside) {
                let score = score(path, d);
                weight[n] += score;
                picks.push((score, n, d));
            }
        }
        if !alone {
            picks
                .sort_by_key(|(score, n, d)| (std::cmp::Reverse((*score, weight[*n])), *n, d.line));
        }
        let all = picks.len();
        let (mut used, mut shown): (usize, BTreeMap<usize, Vec<&Definition>>) =
            (0, BTreeMap::new());
        let mut left = 0;
        for (_, n, d) in picks {
            let head = match shown.contains_key(&n) {
                true => 0,
                false => mine[n].0.as_os_str().len() + 1,
            };
            let size = head + d.text.len() + 8;
            if used + size > room {
                left += 1;
                // Something shorter may still fit, but not much.
                if left > 20 {
                    break;
                }
                continue;
            }
            used += size;
            shown.entry(n).or_default().push(d);
        }
        let mut order: Vec<usize> = shown.keys().copied().collect();
        order.sort_by_key(|n| (std::cmp::Reverse(weight[*n]), *n));
        let (mut out, mut lines) = (String::new(), 0);
        for n in order {
            let mut list = shown.remove(&n).unwrap_or_default();
            list.sort_by_key(|d| d.line);
            lines += list.len();
            out += &format!("{}\n", mine[n].0.display());
            for d in list {
                out += &format!("{:>5}  {}\n", d.line, d.text);
            }
        }
        if lines < all {
            let whole = if self.cut { "at least " } else { "" };
            out += &format!(
                "[{lines} of {whole}{all} definitions in {} files, those that others refer to most. `path` shows one folder or \
                 file, `tokens` allows more.]\n",
                mine.len()
            );
        } else if self.cut {
            out += "[There are more files than were looked at.]\n";
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(path: &str, text: &str) -> Vec<String> {
        let facts = look(Path::new(path), text);
        let all = facts.all.iter();
        all.map(|d| format!("{}{}:{}", if d.inside { "  " } else { "" }, d.line, d.name))
            .collect()
    }

    #[test]
    fn definitions_are_found_in_many_languages() {
        for (path, text, want) in [
            (
                "a.rs",
                "pub(crate) async fn one<T>(x: T) {\n    let fnord = 1;\n}\npub struct Two;\nimpl Two {\n    pub const fn three() {}\n}\n\
                 const FOUR: u8 = 4;\nmacro_rules! five {\n}\nunsafe extern \"C\" fn six() {}\n/* fn no() {}\nfn never() {}\n*/\nuse x;\n",
                &["1:one", "4:Two", "  6:three", "8:FOUR", "9:five", "11:six"][..],
            ),
            (
                "a.py",
                "class A(B):\n    async def go(self):\n        pass\n\"\"\"\ndef no(): pass\n\"\"\"\ndef top(): pass\ndefine = 1\n",
                &["1:A", "  2:go", "7:top"],
            ),
            (
                "a.tsx",
                "export default async function Page() {}\nexport const x = 1;\nconst { y } = z;\nexport interface Props {\nexport const enum E {}\n\
                 import type { T } from 'x';\nfunction* gen() {}\n",
                &["1:Page", "2:x", "4:Props", "5:E", "7:gen"],
            ),
            (
                "a.go",
                "package main\nfunc main() {\n}\nfunc (s *Server) Run(x int) {\ntype Server struct {\nvar (\n",
                &["2:main", "4:Run", "5:Server"],
            ),
            (
                "A.java",
                "public final class A extends B {\n    private int x = f(1);\n    enum K { A }\n}\n",
                &["1:A", "  3:K"],
            ),
            (
                "a.kt",
                "data class P(val x: Int)\nfun f() {}\n",
                &["1:P", "2:f"],
            ),
            (
                "a.rb",
                "module M\n  class C < D\n    def self.make\n    def ok?\n",
                &["1:M", "  2:C", "  3:make", "  4:ok"],
            ),
            (
                "a.cpp",
                "#include <x>\n#define MAX(a) a\nstatic int add(int a) {\nvoid Box::open(int x)\n{\n  if (x) f(x);\n}\nint decl(int);\nTEST(a, b)\n\
                 typedef struct node {\nenum class Color {\nif (x) {\n",
                &["2:MAX", "3:add", "4:open", "10:node", "11:Color"],
            ),
            (
                "a.lua",
                "local function f()\nfunction M.g(x)\n",
                &["1:f", "2:g"],
            ),
            ("a.md", "def x(): pass", &[]),
        ] {
            assert_eq!(found(path, text), want, "{path}");
        }
    }

    fn scan(files: &[(&str, &str)]) -> Scan {
        let one = |(p, t): &(&str, &str)| (PathBuf::from(p), Arc::new(look(Path::new(p), t)));
        Scan {
            files: files.iter().map(one).collect(),
            cut: false,
        }
    }

    #[test]
    fn what_others_use_comes_first_and_it_stays_small() {
        let many: String = (0..300)
            .map(|n| format!("fn lonely_{n}() {{}}\n"))
            .collect();
        let s = scan(&[
            ("a_lonely.rs", &many),
            (
                "core.rs",
                "pub fn hub() {}\npub struct Kind;\nimpl Kind {\n    fn inner() {}\n}\n",
            ),
            ("u1.rs", "fn main() { hub(); hub(); let k = Kind; }"),
            ("u2.rs", "fn main() { hub(); }"),
        ]);
        let map = s.map(Path::new(""), None).unwrap();
        assert!(
            map.starts_with("core.rs\n    1  pub fn hub() {}\n    2  pub struct Kind;\n"),
            "{map}"
        );
        assert!(!map.contains("inner"));
        assert!(map.len() < TOKENS * BYTES_PER_TOKEN + 300, "{}", map.len());
        assert!(map.contains("of 304 definitions in 4 files"), "{map}");
        assert!(s.map(Path::new(""), Some(300)).unwrap().len() < 300 * BYTES_PER_TOKEN + 300);
        let one = s.map(Path::new("core.rs"), None).unwrap();
        assert_eq!(
            one,
            "core.rs\n    1  pub fn hub() {}\n    2  pub struct Kind;\n    4      fn inner() {}\n"
        );
        assert!(s.map(Path::new("gone"), None).is_err());
        assert_eq!(s.named("hub").len(), 1);
        // Words in comments and quotes, and methods of the same name, are no mentions.
        let s = scan(&[
            ("a.rs", "pub fn next_one() {}\npub fn used_once() {}\n"),
            (
                "b.rs",
                "// next_one next_one\nlet x = \"next_one\"; x.next_one(); 'a: used_once(b'\"');",
            ),
        ]);
        let map = s.map(Path::new(""), Some(1)).unwrap();
        assert_eq!(map.lines().next(), Some("a.rs"));
        let mut at = vec![];
        bare("f('\\'', \"a // b\") // c", false, &mut at);
        assert_eq!(at, ["f(", ", ", ") "]);
        let first = s.map(Path::new(""), Some(150)).unwrap();
        assert!(first.contains("used_once"), "{first}");
    }

    #[test]
    fn words_are_whole() {
        assert_eq!(find_word("let new_x = x;", "x"), Some(12));
        assert_eq!(find_word("é.go(go)", "go"), Some(3));
        assert_eq!(find_word("a::b", "a::b"), Some(0));
        assert_eq!(find_word("xx", "x"), None);
    }

    #[test]
    fn odd_text_does_no_harm() {
        let bits = [
            "fn", " ", "(", ")", "é", "\n", "\t", "*", "/*", "*/", "\"\"\"", "pub", "func",
            "struct", "class", ":", ".", "\"", "<", "template",
        ];
        let mut seed = 7u64;
        for n in 0..30_000 {
            let mut text = String::new();
            for _ in 0..12 {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                text.push_str(bits[(seed >> 33) as usize % bits.len()]);
            }
            let ends = ["rs", "py", "go", "cpp", "ts", "java", "rb", "lua"];
            look(Path::new(&format!("a.{}", ends[n % ends.len()])), &text);
        }
    }
}
