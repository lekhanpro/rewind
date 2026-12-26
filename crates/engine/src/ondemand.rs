//! Tools of MCP servers that are described to the model only when it asks for them. A few servers can bring hundreds, and
//! their descriptions would go along with every request. When they take more than a share of the context, the model gets
//! their names and one tool that adds those it wants.
//!
//! The list of names is made once for each run and in the same order every time, so it stays in the provider's cache. A
//! tool that is added goes to the end. That changes what comes before the conversation, so most providers read the
//! conversation anew once; tools stay added for the rest of the conversation, to pay that only once.

use crate::compact::Part;
use crate::context::{estimate, specs_size};
use crate::run::Run;
use crate::text::one_line;
use crate::tools;
use rw_core::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const TOOL: &str = "load_tools";
const MAX_LINE: usize = 100;
const MAX_FOUND: usize = 20;
/// Names are worth this many tokens even in a small context.
const MIN_LIST: usize = 1_000;

/// The one tool that stands for `specs`. None when they are small enough to be sent as they are: up to `percent` of the
/// context, in tokens.
pub fn stand_in(specs: &[ToolSpec], context_tokens: usize, percent: u8) -> Option<ToolSpec> {
    let share = context_tokens / 100 * percent as usize;
    if specs.is_empty() || specs_size(specs) <= share {
        return None;
    }
    let mut specs: Vec<&ToolSpec> = specs.iter().collect();
    specs.sort_by(|a, b| a.name.cmp(&b.name));
    let lines = specs.iter().map(|s| line(s, MAX_LINE));
    let mut list = lines.collect::<Vec<_>>().join("\n");
    let room = share.max(MIN_LIST);
    if estimate(list.len()) > room {
        let names: Vec<_> = specs.iter().map(|s| s.name.as_str()).collect();
        list = names.join("\n");
    }
    if estimate(list.len()) > room {
        // Only what they begin with. `search` finds the rest.
        let mut count: BTreeMap<&str, usize> = BTreeMap::new();
        for s in &specs {
            let start = s.name.rfind("__").map_or("", |i| &s.name[..i + 2]);
            *count.entry(start).or_default() += 1;
        }
        let lines = count.iter().map(|(s, n)| format!("{s}* ({n} tools)"));
        list = lines.collect::<Vec<_>>().join("\n");
    }
    Some(ToolSpec {
        name: TOOL.into(),
        description: format!(
            "Add tools of the user's MCP servers, which are only listed here. Those in `names` are there from your next \
             reply on and stay. Ask for all you will need at once. `search` looks for words in the names and descriptions.\n\n\
             {list}"
        ),
        schema: json!({
            "type": "object",
            "properties": {
                "names": {"type": "array", "items": {"type": "string"}, "description": "Whole names of tools to add."},
                "search": {"type": "string", "description": "Words to look for. Adds nothing."},
            },
            "additionalProperties": false,
        }),
    })
}

fn line(spec: &ToolSpec, max: usize) -> String {
    match one_line(&spec.description, max) {
        none if none.is_empty() => spec.name.clone(),
        about => format!("{}: {about}", spec.name),
    }
}

fn wanted(args: &Value) -> Vec<String> {
    match &args["names"] {
        Value::String(one) => vec![one.clone()],
        Value::Array(all) => all
            .iter()
            .filter_map(|n| n.as_str().map(String::from))
            .collect(),
        _ => vec![],
    }
}

impl Run {
    /// Takes the tools called `extra` away again if they are too large, but for those that this conversation has asked for.
    pub fn put_off_tools(&mut self, extra: &[String], parts: &[Part]) {
        let is_extra = |t: &ToolSpec| extra.contains(&t.name);
        let large: Vec<_> = self.tools.iter().filter(|t| is_extra(t)).cloned().collect();
        let percent = self.engine.opts.limits.mcp_percent;
        let Some(tool) = stand_in(&large, self.context_tokens, percent) else {
            return;
        };
        self.tools.retain(|t| !is_extra(t));
        self.tools.push(tool);
        self.waiting = large;
        // In the same order as then, so that the request begins as the last one did.
        let calls = parts.iter().flat_map(|p| &p.messages);
        let calls = calls.filter_map(|m| match m {
            Message::Assistant { calls, .. } => Some(calls),
            _ => None,
        });
        for call in calls.flatten() {
            let names = match call.name == TOOL {
                true => tools::args(call, false).map_or(vec![], |a| wanted(&a)),
                false => vec![call.name.clone()],
            };
            for name in names {
                self.add_tool(&name);
            }
        }
    }

    /// The tool of this name, or the only one whose name ends so, moved to those the model has.
    fn add_tool(&mut self, name: &str) -> Option<ToolSpec> {
        let whole = self.waiting.iter().position(|t| t.name == name);
        let at = whole.or_else(|| {
            let end = format!("__{name}");
            let fits = |t: &ToolSpec| t.name.ends_with(&end);
            let one = self.waiting.iter().filter(|t| fits(t)).count() == 1;
            self.waiting.iter().position(|t| one && fits(t))
        })?;
        let spec = self.waiting.remove(at);
        self.tools.push(spec.clone());
        Some(spec)
    }

    pub fn load_tools(&mut self, args: &Value) -> anyhow::Result<String> {
        let (names, search) = (wanted(args), args["search"].as_str().unwrap_or("").trim());
        anyhow::ensure!(
            !names.is_empty() || !search.is_empty(),
            "Give `names` to add tools, or words to `search` for."
        );
        let (mut added, mut out) = (vec![], vec![]);
        for name in &names {
            if self.tools.iter().any(|t| t.name == *name) {
                added.push(name.clone());
            } else {
                match self.add_tool(name) {
                    Some(spec) => added.push(spec.name),
                    None => out.push(format!("There is no tool `{name}`.")),
                }
            }
        }
        if !added.is_empty() {
            out.insert(
                0,
                format!("You have these from now on: {}.", added.join(", ")),
            );
        }
        if !search.is_empty() {
            let words: Vec<String> = search.split_whitespace().map(str::to_lowercase).collect();
            let hits = |t: &ToolSpec| {
                let text = format!("{} {}", t.name, t.description).to_lowercase();
                words.iter().filter(|w| text.contains(&**w)).count()
            };
            let mut found: Vec<_> = self.waiting.iter().map(|t| (hits(t), t)).collect();
            found.retain(|f| f.0 > 0);
            found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.name.cmp(&b.1.name)));
            let more = found.len().saturating_sub(MAX_FOUND);
            out.push(match found.is_empty() {
                true => format!("No tool that could be added has to do with \"{search}\"."),
                false => "Found, but not added:".into(),
            });
            out.extend(found.iter().take(MAX_FOUND).map(|(_, t)| line(t, 200)));
            if more > 0 {
                out.push(format!("and {more} more. Other words may fit better."));
            }
        }
        let out = out.join("\n");
        anyhow::ensure!(!added.is_empty() || !search.is_empty(), out);
        Ok(out)
    }

    /// A call of a tool that was only listed. The model guessed its arguments, so it is told them first.
    pub fn too_early(&mut self, name: &str) -> anyhow::Result<()> {
        if !self.waiting.iter().any(|t| t.name == name) {
            return Ok(());
        }
        let Some(spec) = self.add_tool(name) else {
            return Ok(());
        };
        anyhow::bail!(
            "`{name}` was only listed until now, so nothing was done. You have it from now on. Call it again, with these \
             arguments: {}",
            spec.schema
        )
    }
}
