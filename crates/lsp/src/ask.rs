//! Questions about the code: where something is defined, who uses it, what it is and what there is. The servers that
//! look for problems answer them, on the files of the layer in question.

use crate::{
    Diagnostics, Shared,
    client::{Client, from_uri},
    map::{self, Scan, cut, find_word},
    table::Kind,
    work::Work,
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use rw_core::{CodeAsk, CodeWant, LayerId};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use tokio::time::Instant;

/// How long an answer may take, with the start of the server.
const WAIT: Duration = Duration::from_secs(60);
/// How long the look for languages may take.
const LOOK: Duration = Duration::from_secs(3);
const MAX_USES: usize = 40;
const MAX_SYMBOLS: usize = 150;
const MAX_FOUND: usize = 30;
const MAX_HOVER: usize = 1_500;

/// A place in a file.
struct Place {
    path: PathBuf,
    /// From 0.
    line: usize,
    /// Where the name begins, in bytes.
    at: usize,
}

/// A place in an answer. The path is a whole one when it is outside of the project.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Spot {
    path: PathBuf,
    /// From 1.
    line: u32,
}

impl Diagnostics {
    /// The languages of the project that a server is installed for, as far as it is known to work. None when there is no
    /// code that anything here could say something about.
    pub async fn spoken(&self, layer: LayerId) -> Option<Vec<String>> {
        let shared = &self.shared;
        let spoken = shared.languages(layer).await?;
        let works = shared.works().clone();
        let works = |language: &str, path: &Path| {
            let mut mine = works.iter();
            let mine = mine.find(|w| w.language == language && w.cares(path));
            mine.is_none_or(|w| w.may_answer(&w.status().3))
        };
        let all = spoken.into_iter().filter(|(l, p)| works(l, p));
        Some(all.map(|(l, _)| l).collect())
    }

    /// Answers in a few lines, with `path:line` and the line itself for each place.
    pub async fn ask(&self, layer: LayerId, ask: CodeAsk) -> Result<String> {
        let (shared, until) = (self.shared.clone(), Instant::now() + WAIT);
        // On its own, so that a server is not left with half of its files when nobody waits any more.
        let work = tokio::spawn(async move { shared.answer(layer, ask, until).await });
        match tokio::time::timeout_at(until + LOOK, work).await {
            Ok(done) => done.context("internal error: the question crashed")?,
            Err(_) => bail!("It takes too long. Ask again later, and use `grep` meanwhile."),
        }
    }
}

fn servers(shared: &Shared, path: &Path) -> bool {
    let mut tools = shared.tools.iter();
    tools.any(|t| t.id(path).is_some() && matches!(t.kind, Kind::Server(_)))
}

impl Shared {
    /// Looked up once, since the walk takes a moment in a large project.
    async fn languages(&self, layer: LayerId) -> Option<Vec<(String, PathBuf)>> {
        let mut spoken = self.spoken.lock().await;
        if spoken.is_none() {
            *spoken = self.look_for_languages(layer).await.ok()?;
        }
        spoken.clone()
    }

    async fn look_for_languages(&self, layer: LayerId) -> Result<Option<Vec<(String, PathBuf)>>> {
        // One file for each ending is enough to tell.
        let ends: Arc<Mutex<BTreeMap<String, PathBuf>>> = Arc::default();
        let to = ends.clone();
        let each = move |f: &rw_layers::Found| {
            if let Some(end) = f.path.extension().and_then(|e| e.to_str()) {
                let mut to = to.lock().unwrap_or_else(PoisonError::into_inner);
                if !to.contains_key(end) {
                    to.insert(end.into(), f.path.into());
                }
            }
            true
        };
        self.cx.files.walk(Some(layer), LOOK, each).await?;
        let ends = std::mem::take(&mut *ends.lock().unwrap_or_else(PoisonError::into_inner));
        let (mut code, mut out): (bool, Vec<(String, PathBuf)>) = (false, vec![]);
        for path in ends.into_values() {
            code |= map::knows(&path);
            if !servers(self, &path) {
                continue;
            }
            for work in self
                .works_for(Some(layer), std::slice::from_ref(&path))
                .await
            {
                if work.may_answer(&work.status().3)
                    && !out.iter().any(|(l, _)| *l == work.language)
                {
                    out.push((work.language.clone(), path.clone()));
                }
            }
        }
        Ok((code || !out.is_empty()).then_some(out))
    }

    async fn scan(&self, layer: LayerId) -> Result<Scan> {
        self.scanner.scan(&self.cx.files, Some(layer)).await
    }

    async fn answer(
        self: Arc<Self>,
        layer: LayerId,
        ask: CodeAsk,
        until: Instant,
    ) -> Result<String> {
        let path = ask.path.as_deref();
        let symbol = ask
            .symbol
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match ask.want {
            CodeWant::Map => {
                let at = path.unwrap_or(Path::new(""));
                return self.scan(layer).await?.map(at, ask.tokens);
            }
            CodeWant::Symbols => match (path, symbol) {
                (Some(path), _) => return self.file_symbols(layer, path, until).await,
                (None, Some(symbol)) => return self.search(layer, symbol, until).await,
                (None, None) => bail!(
                    "Give `path` for what a file contains, or `symbol` to look for a name in the whole project. `map` shows \
                     the most important of all files."
                ),
            },
            _ => {}
        }
        // Where the question is about.
        let place = match (path, symbol) {
            (Some(path), _) => self.place(layer, path, symbol, ask.line).await?,
            (None, Some(symbol)) => {
                let mut found = self.named(layer, symbol, until).await?;
                let lines = async |list: &[Spot]| self.lines(layer, list).await;
                if ask.want == CodeWant::Definition && !found.is_empty() {
                    found.truncate(MAX_FOUND);
                    return Ok(lines(&found).await);
                }
                match found.as_slice() {
                    [] => bail!(
                        "Nothing here is called `{symbol}`. Look for it with `grep`, then give `path` and `line` of a place that \
                         has it."
                    ),
                    [one] => {
                        let last = last_part(symbol);
                        self.place(layer, &one.path, Some(last), Some(one.line))
                            .await?
                    }
                    more => {
                        let some = &more[..more.len().min(MAX_FOUND)];
                        return Ok(format!(
                            "There are {} things called `{symbol}`. Ask again with `path` and `line` of the one you mean:\n{}",
                            more.len(),
                            lines(some).await
                        ));
                    }
                }
            }
            (None, None) => bail!("Give `symbol`, or the `path` and `line` where it stands."),
        };
        self.about(layer, ask.want, place, until).await
    }

    /// Finds the name in the file, on the line if that is given.
    async fn place(
        &self,
        layer: LayerId,
        path: &Path,
        symbol: Option<&str>,
        line: Option<u32>,
    ) -> Result<Place> {
        let text = self.text(layer, path).await;
        let text = text.with_context(|| format!("There is no text file {}.", path.display()))?;
        let name = symbol.map(last_part);
        let all: Vec<&str> = text.lines().collect();
        let place = |line: usize, at| Place {
            path: path.into(),
            line,
            at,
        };
        let Some(n) = line else {
            let name = name.context("Give `symbol`, or the `line` where it stands.")?;
            let mut found = all.iter().enumerate();
            let found = found.find_map(|(n, l)| Some(place(n, find_word(l, name)?)));
            return found.with_context(|| format!("`{name}` is not in {}.", path.display()));
        };
        let n = n.max(1) as usize - 1;
        let on = |n: usize| {
            let text = all.get(n)?;
            match name {
                Some(name) => Some(place(n, find_word(text, name)?)),
                None => Some(place(n, text.len() - text.trim_start().len())),
            }
        };
        // Models count wrong by a line or two.
        let near = [n, n + 1, n.wrapping_sub(1), n + 2, n.wrapping_sub(2)];
        let near = if name.is_some() {
            &near[..]
        } else {
            &near[..1]
        };
        near.iter().find_map(|n| on(*n)).with_context(|| {
            let is = all
                .get(n)
                .map_or("not there".into(), |l| cut(l.trim_start()));
            let what = name.map_or(String::new(), |n| format!("`{n}` is not at "));
            format!("{what}{}:{}, which is: {is}", path.display(), n + 1)
        })
    }

    async fn text(&self, layer: LayerId, path: &Path) -> Option<String> {
        let data = self.cx.files.peek(Some(layer), path).await.ok()??;
        String::from_utf8(data).ok().filter(|t| t.len() < 1 << 20)
    }

    async fn server(&self, layer: LayerId, path: &Path) -> Result<Arc<Work>> {
        ensure!(
            servers(self, path),
            "No language server knows files like {}. Use `grep`, or `map` with this path.",
            path.display()
        );
        let works = self.works_for(Some(layer), &[path.into()]).await;
        let work = works.into_iter().find(|w| w.may_answer(&w.status().3));
        let work = work.with_context(|| {
            format!(
                "No language server for {} is installed or works here. Use `grep`, or `map` with this path.",
                path.display()
            )
        })?;
        self.make_room(&work).await;
        Ok(work)
    }

    async fn about(
        self: &Arc<Self>,
        layer: LayerId,
        want: CodeWant,
        place: Place,
        until: Instant,
    ) -> Result<String> {
        let work = self.server(layer, &place.path).await?;
        self.tick();
        let text = self.text(layer, &place.path).await.unwrap_or_default();
        let line = text.lines().nth(place.line).unwrap_or("").to_string();
        let uri = crate::client::uri(&self.cx.files.project().join(&place.path));
        let (method, needs) = match want {
            CodeWant::Uses => ("textDocument/references", "referencesProvider"),
            CodeWant::Hover => ("textDocument/hover", "hoverProvider"),
            _ => ("textDocument/definition", "definitionProvider"),
        };
        let question = async |client: &Client| {
            ensure!(client.can(needs), "it cannot do that");
            let column = client.column(&line, place.at);
            let mut params = json!({
                "textDocument": {"uri": uri},
                "position": {"line": place.line, "character": column},
            });
            if want == CodeWant::Uses {
                params["context"] = json!({"includeDeclaration": false});
            }
            client.ask(method, params, until).await
        };
        let answer = work.ask(&self.cx, layer, Some(&place.path), until, question);
        let answer = answer.await.map_err(sentence)?;
        let here = format!("{}:{}", place.path.display(), place.line + 1);
        if want == CodeWant::Hover {
            let text = hover(&answer);
            ensure!(
                !text.is_empty(),
                "Nothing is known about what stands at {here}."
            );
            return Ok(text);
        }
        let mut spots = self.spots(&answer);
        if want == CodeWant::Definition {
            ensure!(
                !spots.is_empty(),
                "No definition is known for what stands at {here}."
            );
            return Ok(self.lines(layer, &spots).await);
        }
        spots.sort();
        spots.dedup();
        ensure!(
            !spots.is_empty(),
            "Nothing uses what stands at {here}, as far as the language server knows."
        );
        Ok(self.uses(layer, &spots).await)
    }

    async fn uses(&self, layer: LayerId, spots: &[Spot]) -> String {
        let mut files: BTreeMap<&Path, usize> = BTreeMap::new();
        for s in spots {
            *files.entry(&s.path).or_default() += 1;
        }
        let shown = &spots[..spots.len().min(MAX_USES)];
        let mut out = match (spots.len(), files.len()) {
            (1, _) => String::new(),
            (n, 1) => format!("{n} uses in one file\n"),
            (n, f) => format!("{n} uses in {f} files\n"),
        };
        out += &self.lines(layer, shown).await;
        if spots.len() > shown.len() {
            let mut more: BTreeMap<&Path, usize> = BTreeMap::new();
            for s in &spots[shown.len()..] {
                *more.entry(&s.path).or_default() += 1;
            }
            let some = more.iter().take(20);
            let some: Vec<_> = some
                .map(|(p, n)| format!("{} ({n})", p.display()))
                .collect();
            let rest = match more.len() > some.len() {
                true => format!(" and {} more files", more.len() - some.len()),
                false => String::new(),
            };
            out += &format!(
                "and {} more in {}{rest}\n",
                spots.len() - shown.len(),
                some.join(", ")
            );
        }
        out
    }

    /// Definitions with exactly this name, as the servers know them, or else as the scan sees them.
    async fn named(
        self: &Arc<Self>,
        layer: LayerId,
        symbol: &str,
        until: Instant,
    ) -> Result<Vec<Spot>> {
        let name = last_part(symbol);
        let (found, trouble) = self.symbols(layer, name, until).await;
        let mut exact: Vec<_> = found.into_iter().filter(|f| f.name == name).collect();
        // `Type::name` and `module.name`: those that belong to it, if that can be told.
        let owner = symbol[..symbol.len() - name.len()].trim_end_matches([':', '.', '#', '/']);
        if !owner.is_empty() {
            let owner = last_part(owner);
            let fits = |f: &Named| find_word(&f.inside, owner).is_some();
            if exact.iter().any(fits) {
                exact.retain(fits);
            }
        }
        let mut spots: Vec<Spot> = exact.into_iter().map(|f| f.spot).collect();
        spots.sort();
        spots.dedup();
        if spots.is_empty() {
            let scan = self.scan(layer).await?;
            let all = scan.named(name).into_iter();
            spots = all
                .map(|(path, d)| Spot {
                    path: path.into(),
                    line: d.line,
                })
                .collect();
        }
        match (spots.is_empty(), trouble) {
            (true, Some(why)) => Err(why),
            _ => Ok(spots),
        }
    }

    /// What the servers of all languages find for a name in the whole project, and why one could not say.
    async fn symbols(
        self: &Arc<Self>,
        layer: LayerId,
        name: &str,
        until: Instant,
    ) -> (Vec<Named>, Option<anyhow::Error>) {
        let languages = self.languages(layer).await.unwrap_or_default();
        let (mut out, mut trouble) = (vec![], None);
        for (_, path) in languages {
            let answer = async {
                let work = self.server(layer, &path).await?;
                self.tick();
                let question = async |client: &Client| {
                    ensure!(client.can("workspaceSymbolProvider"), "it cannot do that");
                    client
                        .ask("workspace/symbol", json!({"query": name}), until)
                        .await
                };
                // Some know only the project of a file that is open.
                work.ask(&self.cx, layer, Some(&path), until, question)
                    .await
            };
            match answer.await {
                Ok(answer) => out.extend(self.symbols_in(&answer)),
                Err(e) => trouble = Some(sentence(e)),
            }
        }
        (out, trouble)
    }

    async fn search(
        self: &Arc<Self>,
        layer: LayerId,
        symbol: &str,
        until: Instant,
    ) -> Result<String> {
        let name = last_part(symbol);
        let (mut found, trouble) = self.symbols(layer, name, until).await;
        found.sort_by_key(|f| (f.name != name, f.name.len()));
        let mut spots: Vec<Spot> = vec![];
        for f in found {
            if !spots.contains(&f.spot) {
                spots.push(f.spot);
            }
        }
        if spots.is_empty() {
            let scan = self.scan(layer).await?;
            let all = scan.named(name).into_iter();
            spots.extend(all.map(|(p, d)| Spot {
                path: p.into(),
                line: d.line,
            }));
        }
        if spots.is_empty() {
            return Err(
                trouble.unwrap_or_else(|| anyhow!("Nothing here is called like `{symbol}`."))
            );
        }
        let more = spots.len().saturating_sub(MAX_FOUND);
        let mut out = self.lines(layer, &spots[..spots.len() - more]).await;
        if more > 0 {
            out += &format!("and {more} more\n");
        }
        Ok(out)
    }

    async fn file_symbols(
        self: &Arc<Self>,
        layer: LayerId,
        path: &Path,
        until: Instant,
    ) -> Result<String> {
        let text = self.text(layer, path).await;
        let text = text.with_context(|| format!("There is no text file {}.", path.display()))?;
        let work = self.server(layer, path).await?;
        self.tick();
        let uri = crate::client::uri(&self.cx.files.project().join(path));
        let question = async |client: &Client| {
            ensure!(client.can("documentSymbolProvider"), "it cannot do that");
            let params = json!({"textDocument": {"uri": uri}});
            client
                .ask("textDocument/documentSymbol", params, until)
                .await
        };
        let answer = work.ask(&self.cx, layer, Some(path), until, question).await;
        let answer = answer.map_err(sentence)?;
        let mut all = vec![];
        outline(&answer, 0, &mut all);
        all.sort();
        all.dedup_by_key(|(line, _)| *line);
        ensure!(
            !all.is_empty(),
            "{} defines nothing that has a name.",
            path.display()
        );
        let lines: Vec<&str> = text.lines().collect();
        let mut out = String::new();
        for (line, depth) in all.iter().take(MAX_SYMBOLS) {
            let code = lines.get(*line as usize - 1).map_or("", |l| l.trim_start());
            out += &format!(
                "{}:{line}: {}{}\n",
                path.display(),
                "  ".repeat(*depth),
                cut(code)
            );
        }
        if all.len() > MAX_SYMBOLS {
            out += &format!("and {} more\n", all.len() - MAX_SYMBOLS);
        }
        Ok(out)
    }

    /// The places in the answer to a question for places.
    fn spots(&self, answer: &Value) -> Vec<Spot> {
        let list = match answer {
            Value::Array(list) => list.iter().collect(),
            Value::Null => vec![],
            one => vec![one],
        };
        let mut out: Vec<Spot> = vec![];
        for item in list {
            // A place, or a link to one.
            let (uri, range) = match item["targetUri"].is_string() {
                true => (&item["targetUri"], &item["targetSelectionRange"]),
                false => (&item["uri"], &item["range"]),
            };
            let spot = self.spot(uri, range);
            out.extend(spot.filter(|s| !out.contains(s)));
        }
        out
    }

    fn spot(&self, uri: &Value, range: &Value) -> Option<Spot> {
        let path = from_uri(uri.as_str()?)?;
        let rel = path
            .strip_prefix(self.cx.files.project())
            .map(Path::to_path_buf);
        Some(Spot {
            path: rel.unwrap_or(path),
            line: range["start"]["line"].as_u64()? as u32 + 1,
        })
    }

    /// Those of the project that an answer to `workspace/symbol` names.
    fn symbols_in(&self, answer: &Value) -> Vec<Named> {
        let one = |item: &Value| {
            let place = &item["location"];
            let spot = self.spot(&place["uri"], &place["range"])?;
            // Some add brackets: `run()`.
            let name = item["name"].as_str()?.split('(').next()?;
            Some(Named {
                name: name.into(),
                inside: item["containerName"].as_str().unwrap_or("").into(),
                spot,
            })
        };
        let all = answer.as_array().into_iter().flatten();
        all.filter_map(one)
            .filter(|n| n.spot.path.is_relative())
            .collect()
    }

    /// `path:line: ` and what stands there. Files outside of the project are named but not read.
    async fn lines(&self, layer: LayerId, spots: &[Spot]) -> String {
        let mut texts: HashMap<&Path, Option<String>> = HashMap::new();
        let mut out = String::new();
        for s in spots {
            if !texts.contains_key(s.path.as_path()) {
                let text = match s.path.is_relative() {
                    true => self.text(layer, &s.path).await,
                    false => None,
                };
                texts.insert(&s.path, text);
            }
            let text = texts[s.path.as_path()].as_deref();
            let line = text.and_then(|t| t.lines().nth(s.line as usize - 1));
            out += &match line {
                Some(line) => format!(
                    "{}:{}: {}\n",
                    s.path.display(),
                    s.line,
                    cut(line.trim_start())
                ),
                None if s.path.is_absolute() => {
                    format!("{}:{} (outside of the project)\n", s.path.display(), s.line)
                }
                None => format!("{}:{}\n", s.path.display(), s.line),
            };
        }
        out
    }
}

struct Named {
    name: String,
    /// What it belongs to.
    inside: String,
    spot: Spot,
}

/// Errors on the way read like notes to oneself. For the model they are sentences.
fn sentence(e: anyhow::Error) -> anyhow::Error {
    let text = format!("{e:#}");
    let mut chars = text.chars();
    let first = chars.next().map(|c| c.to_uppercase().to_string());
    let end = if text.ends_with('.') { "" } else { "." };
    anyhow!("{}{}{end}", first.unwrap_or_default(), chars.as_str())
}

/// `name` of `Type::name` and `module.name`.
fn last_part(symbol: &str) -> &str {
    let bare = symbol.trim_end_matches("()");
    let last = bare.rsplit([':', '.', '#', '/']).next();
    last.filter(|l| !l.is_empty()).unwrap_or(bare)
}

/// The line and depth of what a file defines, but not what lies inside of functions.
fn outline(answer: &Value, depth: usize, out: &mut Vec<(u32, usize)>) {
    for item in answer.as_array().into_iter().flatten() {
        let range = match item["selectionRange"].is_object() {
            true => &item["selectionRange"],
            false => &item["location"]["range"],
        };
        if let Some(line) = range["start"]["line"].as_u64() {
            out.push((line as u32 + 1, depth));
        }
        // Methods, constructors and functions.
        if !matches!(item["kind"].as_u64(), Some(6 | 9 | 12)) && depth < 6 {
            outline(&item["children"], depth + 1, out);
        }
    }
}

/// The text of a hover in any of the forms it can have.
fn hover(answer: &Value) -> String {
    fn text(v: &Value) -> String {
        match v {
            Value::String(s) => s.clone(),
            Value::Array(list) => list.iter().map(text).collect::<Vec<_>>().join("\n"),
            v => v["value"].as_str().unwrap_or("").into(),
        }
    }
    let all = text(&answer["contents"]);
    // Rulers and the marks around code say nothing.
    let noise = |l: &&str| !l.starts_with("```") && !matches!(l.trim(), "---" | "___" | "***");
    let mut out = String::new();
    for line in all.trim().lines().map(str::trim_end).filter(noise) {
        if line.is_empty() && (out.is_empty() || out.ends_with("\n\n")) {
            continue;
        }
        if out.len() + line.len() > MAX_HOVER {
            out += "[cut]\n";
            break;
        }
        out += line;
        out.push('\n');
    }
    out.trim_end().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_come_in_many_forms() {
        assert_eq!(last_part("a::B::c"), "c");
        assert_eq!(last_part("mod.f()"), "f");
        assert_eq!(last_part("::"), "::");
        let md = json!({"contents": {"kind": "markdown", "value": "```rust\nfn x()\n```\n---\n\n\nSays x."}});
        assert_eq!(hover(&md), "fn x()\n\nSays x.");
        let old = json!({"contents": [{"language": "c", "value": "int x"}, "more"]});
        assert_eq!(hover(&old), "int x\nmore");
        assert_eq!(hover(&Value::Null), "");
        assert!(hover(&json!({"contents": "long line\n".repeat(500)})).len() < MAX_HOVER + 20);
        let at = |line: u32| json!({"start": {"line": line, "character": 0}});
        let tree = json!([{
            "kind": 5, "selectionRange": at(1),
            "children": [{"kind": 6, "selectionRange": at(2), "children": [{"kind": 13, "selectionRange": at(3)}]}],
        }, {"kind": 12, "location": {"range": at(8)}}]);
        let mut out = vec![];
        outline(&tree, 0, &mut out);
        assert_eq!(out, [(2, 0), (3, 1), (9, 0)]);
        assert_eq!(sentence(anyhow!("it ended")).to_string(), "It ended.");
    }
}
