//! Opens a finished Rewind session through the same `Files` the program uses, so the benchmark can look at any step.
//! Usage: undo-probe PROJECT DATA, then one JSON request per line on standard input and one answer per line back.

use anyhow::{Context, Result};
use rw_core::{CancellationToken, Exec, Files, LayerId, Stream};
use rw_layers::{Layers, Options};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{io::BufRead, path::Path};
use tokio::sync::mpsc;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Op {
    /// Run a command in a new layer above `parents`, as the agent would after going back there. With `keep` the layer is
    /// committed, which makes it a fork.
    Exec { parents: Vec<LayerId>, command: String, #[serde(default)] keep: bool },
    PlanApply { layer: LayerId },
    Apply { layer: LayerId },
    Unapply { id: String },
}

async fn answer(files: &Layers, op: Op) -> Result<Value> {
    Ok(match op {
        Op::Exec { parents, command, keep } => {
            let layer = files.next_layer()?;
            files.begin(layer, &parents).await?;
            let (tx, mut rx) = mpsc::channel::<(Stream, String)>(64);
            let read = tokio::spawn(async move {
                let mut out = String::new();
                while let Some((_, text)) = rx.recv().await {
                    out += &text;
                }
                out
            });
            let cmd = Exec { command, timeout_secs: 120, network: false };
            let result = files.exec(layer, cmd, tx, CancellationToken::new()).await?;
            let output = read.await?;
            if keep {
                let changes = files.commit(layer).await?;
                json!({"layer": layer, "code": result.code, "output": output, "changes": changes})
            } else {
                files.abandon(layer).await?;
                json!({"code": result.code, "output": output})
            }
        }
        Op::PlanApply { layer } => serde_json::to_value(files.plan_apply(layer).await?)?,
        Op::Apply { layer } => json!({"id": files.apply(layer).await?}),
        Op::Unapply { id } => {
            files.unapply(&id).await?;
            json!({})
        }
    })
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let [_, project, data] = &args[..] else {
        anyhow::bail!("usage: undo-probe PROJECT DATA");
    };
    let files = Layers::open(Path::new(project), Path::new(data), Options::default()).context("cannot open the session")?;
    for line in std::io::stdin().lock().lines() {
        let result = match serde_json::from_str::<Op>(&line?) {
            Ok(op) => answer(&files, op).await,
            Err(e) => Err(e.into()),
        };
        println!("{}", result.unwrap_or_else(|e| json!({"error": format!("{e:#}")})));
    }
    Ok(())
}
