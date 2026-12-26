//! The `code` tool: where things are in the project, as language servers know it, and a map that needs none.

use crate::run::Run;
use crate::text::cut_middle;
use crate::tools::{self, CANCELLED};
use anyhow::{Context, ensure};
use rw_core::*;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;

pub const TOOL: &str = "code";

#[derive(Deserialize)]
struct Args {
    action: Action,
    #[serde(alias = "name", alias = "query")]
    symbol: Option<String>,
    #[serde(alias = "file_path", alias = "file")]
    path: Option<String>,
    line: Option<u32>,
    tokens: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    #[serde(alias = "overview")]
    Map,
    #[serde(
        alias = "define",
        alias = "goto_definition",
        alias = "go_to_definition"
    )]
    Definition,
    #[serde(alias = "references", alias = "find_references")]
    Uses,
    Hover,
    Symbols,
}

/// `languages` are those that a server can be asked about.
fn spec(languages: &[String]) -> ToolSpec {
    let s = |d: &str| json!({"type": "string", "description": d});
    let n = |d: &str| json!({"type": "integer", "minimum": 1, "description": d});
    let map = "`map` lists files with what they define, those first that the rest of the project refers to most: a quick start \
               in code you do not know. With `path` it shows one folder, or all of one file.";
    let mut actions = vec!["map"];
    let mut about = format!("Find your way in the code. {map}");
    let mut properties = json!({
        "path": s("File or folder, relative to the project."),
        "tokens": n("For map: about how long it may be. 1500 by default."),
    });
    if !languages.is_empty() {
        actions.extend(["definition", "uses", "hover", "symbols"]);
        about = format!(
            "Find your way in the code, on the files as you have them now. For {} it knows what `grep` can only guess: \
             `definition` is where a symbol is defined, `uses` is who uses it, `hover` its type and documentation, `symbols` what \
             is in a file, or everything in the project with a name like `symbol`. The first answer can take a while. {map}",
            languages.join(", ")
        );
        properties["symbol"] =
            s("Name of a function, type and so on. Alone it is looked up in the whole project.");
        properties["line"] = n(
            "Line in `path` where the symbol stands, when the name alone could be several things.",
        );
        properties["path"] = s(
            "File or folder, relative to the project. For definition, uses and hover: a file that has the symbol in it.",
        );
    }
    properties["action"] = json!({"type": "string", "enum": actions});
    ToolSpec {
        name: TOOL.into(),
        description: about,
        schema: json!({
            "type": "object",
            "properties": properties,
            "required": ["action"],
            "additionalProperties": false,
        }),
    }
}

impl Run {
    pub async fn offer_code(&mut self, layer: LayerId) {
        let Some(code) = &self.engine.opts.code else {
            return;
        };
        if let Some(languages) = code.languages(layer).await {
            self.tools.push(spec(&languages));
        }
    }

    pub async fn code(&self, layer: LayerId, args: Value) -> anyhow::Result<String> {
        let args: Args = serde_json::from_value(args).map_err(|e| {
            let schema = spec(&["it".into()]).schema;
            anyhow::anyhow!(
                "Wrong arguments for `{TOOL}`: {e}. Expected: {}.",
                schema["properties"]
            )
        })?;
        let project = &self.engine.opts.project;
        let path = args.path.filter(|p| !p.trim().is_empty());
        let path = path.map(|p| tools::relative(&p, project)).transpose()?;
        let ask = CodeAsk {
            want: match args.action {
                Action::Map => CodeWant::Map,
                Action::Definition => CodeWant::Definition,
                Action::Uses => CodeWant::Uses,
                Action::Hover => CodeWant::Hover,
                Action::Symbols => CodeWant::Symbols,
            },
            symbol: args.symbol,
            // The project itself is no folder in it.
            path: path.filter(|p| p != ".").map(PathBuf::from),
            line: args.line,
            tokens: args.tokens,
        };
        let code = self.engine.opts.code.as_ref();
        let code = code.context("Nothing here knows about code.")?;
        let answer = tokio::select! {
            _ = self.cancel.cancelled() => anyhow::bail!(CANCELLED),
            answer = code.ask(layer, ask) => answer?,
        };
        ensure!(!answer.trim().is_empty(), "There is no answer to that.");
        Ok(cut_middle(
            answer.trim_end().into(),
            self.engine.opts.limits.output_bytes,
        ))
    }
}
