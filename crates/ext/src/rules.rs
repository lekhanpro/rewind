//! Instructions for the model that lie in the project: AGENTS.md, CLAUDE.md and what they import.

use crate::front;
use crate::places::{Origin, Places};
use crate::read::{self, show, walk};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

/// Of all files loaded at the start. Those nearest to the project get room first.
const MAX_TOTAL: usize = 32_000;
/// Of what one touched file brings in.
const MAX_NEARER: usize = 16_000;
const MAX_SOURCE: usize = 256 * 1024;
const MAX_IMPORTS: usize = 30;
const MAX_DEPTH: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub path: PathBuf,
    pub origin: Origin,
    pub text: String,
    /// Shown to the model: `AGENTS.md` or `~/.config/rewind/AGENTS.md`.
    pub title: String,
}

#[derive(Clone, Debug, Default)]
pub struct Rules {
    /// Broadest first, so that the nearest has the last word.
    pub start: Vec<Rule>,
    /// From `.claude/rules`, for certain files only.
    scoped: Vec<(GlobSet, Rule)>,
}

struct Loader<'a> {
    places: &'a Places,
    warnings: &'a mut Vec<String>,
    /// Real paths, so that a CLAUDE.md that is a link to AGENTS.md counts once.
    seen: HashSet<PathBuf>,
}

impl Rules {
    pub(crate) fn load(places: &Places, warnings: &mut Vec<String>) -> Rules {
        let mut l = Loader {
            places,
            warnings,
            seen: HashSet::new(),
        };
        let mut start = vec![];
        for path in [
            places.config.join("AGENTS.md"),
            places.home.join(".claude/CLAUDE.md"),
            places.home.join(".codex/AGENTS.md"),
        ] {
            // They tend to say the same, so only the first is used.
            if let Some(rule) = l.file(&path, Origin::User) {
                start.push(rule);
                break;
            }
        }
        for root in places.roots.iter().rev() {
            start.extend(l.folder(root));
        }
        let mut scoped = vec![];
        let dir = places.project.join(".claude/rules");
        let markdown = |p: &Path| p.extension().is_some_and(|e| e == "md");
        for path in walk(&dir, places.fence(Origin::Project), 4, 100, &markdown) {
            let Some(mut rule) = l.file(&path, Origin::Project) else {
                continue;
            };
            let (front, body) = front::parse(&rule.text);
            let globs = front.list("paths");
            rule.text = body.trim().into();
            match globs.map(|g| globs_of(&g)) {
                Some(Some(set)) => scoped.push((set, rule)),
                Some(None) => l.warnings.push(format!(
                    "{} was ignored: its paths are not valid",
                    rule.title
                )),
                None => start.push(rule),
            }
        }
        fit(&mut start, MAX_TOTAL);
        Rules { start, scoped }
    }

    /// What else applies once the model works on `file`: instructions in the folders between the project and the file,
    /// and rules for such files. Each is returned once per `seen`; keep one for each run.
    pub fn nearer(&self, places: &Places, file: &Path, seen: &mut HashSet<PathBuf>) -> Vec<Rule> {
        let rel = file.strip_prefix(&places.project).unwrap_or(file);
        let plain = |c| matches!(c, Component::Normal(_) | Component::CurDir);
        if !rel.components().all(plain) {
            return vec![];
        }
        let mut warnings = vec![];
        let mut l = Loader {
            places,
            warnings: &mut warnings,
            seen: HashSet::new(),
        };
        // Known already, whatever way they are reached again.
        l.seen
            .extend(self.start.iter().filter_map(|r| r.path.canonicalize().ok()));
        let mut out = vec![];
        let mut dir = places.project.clone();
        for part in rel.parent().into_iter().flat_map(Path::components).take(40) {
            dir.push(part);
            out.extend(l.folder(&dir));
        }
        let scoped = self.scoped.iter().filter(|(set, _)| set.is_match(rel));
        out.extend(scoped.map(|(_, r)| r.clone()));
        out.retain(|r| seen.insert(r.path.clone()));
        fit(&mut out, MAX_NEARER);
        out
    }

    /// For the system prompt. Empty when there are none.
    pub fn text(&self) -> String {
        render(&self.start)
    }
}

pub fn render(rules: &[Rule]) -> String {
    let parts = rules.iter().map(|r| {
        let whose = match r.origin {
            Origin::User => "the user's own instructions",
            Origin::Project => "project instructions",
        };
        format!("# {} ({whose})\n\n{}", r.title, r.text)
    });
    parts.collect::<Vec<_>>().join("\n\n")
}

/// Shortens the list to `max` bytes, the last ones first in line for room.
fn fit(rules: &mut Vec<Rule>, max: usize) {
    let mut room = max;
    for rule in rules.iter_mut().rev() {
        if rule.text.len() > room {
            let mut end = room;
            while !rule.text.is_char_boundary(end) {
                end -= 1;
            }
            rule.text.truncate(end);
            if end > 0 {
                rule.text.push_str("\n[The rest was cut.]");
            }
            room = 0;
        } else {
            room -= rule.text.len();
        }
    }
    rules.retain(|r| !r.text.is_empty());
}

fn globs_of(patterns: &[String]) -> Option<GlobSet> {
    let mut set = GlobSetBuilder::new();
    let mut any = false;
    for p in patterns.iter().take(64).filter(|p| p.len() <= 300) {
        let p = p.trim_start_matches("./");
        if let Ok(glob) = GlobBuilder::new(p).literal_separator(true).build() {
            set.add(glob);
            any = true;
        }
    }
    set.build().ok().filter(|_| any)
}

impl Loader<'_> {
    /// AGENTS.override.md replaces AGENTS.md, as in Codex. CLAUDE.md is read as well, unless it says the same.
    fn folder(&mut self, dir: &Path) -> Vec<Rule> {
        let mut out: Vec<Rule> = vec![];
        for names in [
            &["AGENTS.override.md", "AGENTS.md"][..],
            &["CLAUDE.md", ".claude/CLAUDE.md"],
            &["AGENTS.local.md"],
            &["CLAUDE.local.md"],
        ] {
            let found = names
                .iter()
                .find_map(|n| self.file(&dir.join(n), Origin::Project));
            if let Some(rule) = found.filter(|r| out.iter().all(|o| o.text != r.text)) {
                out.push(rule);
            }
        }
        out
    }

    fn file(&mut self, path: &Path, origin: Origin) -> Option<Rule> {
        let text = self.read(path, origin)?;
        let mut text = strip_comments(&text);
        self.imports(&mut text, path, origin);
        let text = text.trim();
        (!text.is_empty()).then(|| Rule {
            path: path.into(),
            origin,
            text: text.into(),
            title: self.places.short(path),
        })
    }

    fn read(&mut self, path: &Path, origin: Origin) -> Option<String> {
        match read::text(path, self.places.fence(origin), MAX_SOURCE) {
            Ok(Some(t)) => {
                let new = path.canonicalize().is_ok_and(|real| self.seen.insert(real));
                new.then_some(t.text)
            }
            Ok(None) => None,
            Err(e) => {
                self.warnings.push(e);
                None
            }
        }
    }

    /// Adds the text of every `@file` after the file that names it.
    fn imports(&mut self, text: &mut String, path: &Path, origin: Origin) {
        let mut count = 0;
        let places = self.places;
        // A stack, so that what a file imports comes right after it.
        let mut todo: Vec<(PathBuf, usize)> = vec![];
        let add = |todo: &mut Vec<_>, text: &str, from: &Path, depth: usize| {
            if depth < MAX_DEPTH {
                let found = mentions(text).into_iter().rev();
                todo.extend(found.map(|m| (places.resolve(&m, from), depth + 1)));
            }
        };
        add(&mut todo, text, path, 0);
        while let Some((file, depth)) = todo.pop() {
            // Most words with an @ are people, packages or decorators.
            if !file.is_file() {
                continue;
            }
            count += 1;
            if count > MAX_IMPORTS || text.len() > MAX_SOURCE {
                self.warnings.push(format!(
                    "{} imports too much; the rest was left out",
                    show(path)
                ));
                return;
            }
            let Some(more) = self.read(&file, origin) else {
                continue;
            };
            let more = strip_comments(&more);
            text.push_str(&format!(
                "\n\n[{}]\n{}",
                self.places.short(&file),
                more.trim()
            ));
            add(&mut todo, &more, &file, depth);
        }
    }
}

impl Places {
    fn resolve(&self, mention: &str, from: &Path) -> PathBuf {
        match mention.strip_prefix("~/") {
            Some(rest) => self.home.join(rest),
            None => from.parent().unwrap_or(from).join(mention),
        }
    }
}

/// Lines with whether they are inside a fenced code block.
fn fenced(text: &str) -> impl Iterator<Item = (&str, bool)> {
    let mut fence: Option<&str> = None;
    text.split_inclusive('\n').map(move |line| {
        let t = line.trim_start();
        let mark = ["```", "~~~"].into_iter().find(|m| t.starts_with(m));
        match (fence, mark) {
            (None, Some(m)) => {
                fence = Some(m);
                (line, true)
            }
            (Some(f), Some(m)) if f == m => {
                fence = None;
                (line, true)
            }
            (f, _) => (line, f.is_some()),
        }
    })
}

/// HTML comments that begin a line. A person who reads the rendered page does not see them, so neither does the model.
fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut inside = false;
    for (line, code) in fenced(text) {
        let mut rest = line;
        if inside {
            let Some((_, after)) = rest.split_once("-->") else {
                continue;
            };
            inside = false;
            rest = after;
        } else if code {
            out.push_str(line);
            continue;
        }
        while rest.trim_start().starts_with("<!--") {
            match rest.split_once("-->") {
                Some((_, after)) => rest = after,
                None => {
                    inside = true;
                    rest = "";
                }
            }
        }
        out.push_str(rest);
    }
    out
}

/// Every `@path` outside code, in order.
fn mentions(text: &str) -> Vec<String> {
    let mut out = vec![];
    for (line, code) in fenced(text) {
        if code || !line.contains('@') {
            continue;
        }
        let mut span = false;
        let mut before = ' ';
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '`' {
                span = !span;
            } else if c == '@' && !span && before.is_whitespace() {
                let mut path = String::new();
                while let Some(c) = chars.next_if(|c| !c.is_whitespace() && *c != '`') {
                    match (c, chars.peek()) {
                        ('\\', Some(' ')) => path.extend(chars.next()),
                        _ => path.push(c),
                    }
                }
                let path = path.trim_end_matches([',', ';', ':', '.', ')']);
                if !path.is_empty() && path.len() < 1_000 && out.len() < 200 {
                    out.push(path.into());
                }
                before = '@';
                continue;
            }
            before = c;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_imports_outside_code() {
        let text = "see @a.md, and `@b.md` mail me@c.md\n```\n@d.md\n```\n(@e.md) @~/f\\ g.md.\n@h";
        assert_eq!(mentions(text), ["a.md", "~/f g.md", "h"]);
    }

    #[test]
    fn strips_comments_outside_code() {
        let text = "a\n<!-- x\ny --> b\n<!-- z -->\n```\n<!-- keep -->\n```\nc <!-- inline -->\n<!-- open\nend";
        let want = "a\n b\n\n```\n<!-- keep -->\n```\nc <!-- inline -->\n";
        assert_eq!(strip_comments(text), want);
    }
}
