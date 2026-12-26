//! Shows a session from before again.

use crate::calls::{self, Files};
use crate::session::Out;
use crate::text::clean;
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use rw_core::*;
use serde_json::{Value, json};
use std::path::Path;

/// Larger pictures are only named.
const MAX_PICTURE: u64 = 4 << 20;

pub async fn replay(
    out: &Out,
    files: Option<&dyn rw_core::Files>,
    project: &Path,
    tree: &Tree,
    tip: StepId,
) {
    let mut plan = None;
    for step in tree.path(tip).into_iter().filter_map(|id| tree.get(id)) {
        let mut changed = match files {
            Some(files) => Files::of(files, project, step).await,
            None => Files::default(),
        };
        for (n, message) in step.messages.iter().enumerate() {
            let id = format!("s{}-{n}", step.id);
            match message {
                Message::User { text } => {
                    // A skill or a command is kept with everything it stands for, and its title is what was typed.
                    let typed = step.title.starts_with('/') && !text.trim_start().starts_with('/');
                    let text = if typed {
                        step.title.clone()
                    } else {
                        crate::prompt::as_typed(text)
                    };
                    // The pictures follow.
                    if text.is_empty() {
                        continue;
                    }
                    // What the engine and hooks tell the model is kept as a message, too.
                    let own = ["[Not from the user: ", "[Added by a hook]", "[Rewind: "];
                    let by_user = !own.iter().any(|o| text.starts_with(o));
                    chunk(
                        out,
                        if by_user {
                            "user_message_chunk"
                        } else {
                            "agent_message_chunk"
                        },
                        &id,
                        json!({"type": "text", "text": clean(&text)}),
                    )
                    .await;
                }
                Message::Files { files } => {
                    for file in files {
                        chunk(out, "user_message_chunk", &id, picture(file).await).await;
                    }
                }
                Message::Assistant { text, calls, .. } => {
                    if !text.trim().is_empty() {
                        chunk(
                            out,
                            "agent_message_chunk",
                            &id,
                            json!({"type": "text", "text": text}),
                        )
                        .await;
                    }
                    plan = calls.iter().rev().find_map(calls::todos).or(plan);
                    let results = &step.messages[n + 1..];
                    replay_calls(out, project, step.run, calls, results, &mut changed).await;
                }
                Message::Tool { .. } => {}
            }
        }
        // Such as those of the user's own command.
        if !changed.list.is_empty() {
            let content: Vec<_> = changed.list.into_iter().map(|f| f.1).collect();
            out.update(
                "tool_call",
                json!({
                    "toolCallId": format!("files-{}", step.id),
                    "title": "Files changed by this step",
                    "kind": "edit",
                    "status": "completed",
                    "content": content,
                }),
            )
            .await;
        }
    }
    if let Some(items) = plan {
        out.plan(&items).await;
    }
}

async fn chunk(out: &Out, kind: &str, id: &str, content: Value) {
    out.update(kind, json!({"messageId": id, "content": content}))
        .await
}

async fn replay_calls(
    out: &Out,
    project: &Path,
    run: RunId,
    calls: &[ToolCall],
    results: &[Message],
    changed: &mut Files,
) {
    let result = |id: &str| {
        results.iter().find_map(|m| match m {
            Message::Tool {
                call_id,
                output,
                ok,
            } if call_id == id => Some((*ok, output.as_str())),
            _ => None,
        })
    };
    let ends = |c: &ToolCall| matches!(c.name.as_str(), "bash" | "task" | "write" | "edit");
    let last = calls.iter().rposition(ends);
    for (i, call) in calls.iter().enumerate().filter(|c| !calls::is_plan(c.1)) {
        let (ok, output) = result(&call.id).unwrap_or((false, "cancelled"));
        let mut content = vec![];
        let path = calls::Args::of(call).path(project);
        let later = || {
            let mut after = calls[i + 1..]
                .iter()
                .filter(|c| matches!(c.name.as_str(), "write" | "edit"));
            after.any(|c| calls::Args::of(c).path(project) == path)
        };
        if ok && matches!(call.name.as_str(), "write" | "edit") {
            // Several edits of one file are shown together, at the last of them.
            if !later() {
                content.extend(path.as_deref().and_then(|p| changed.take(p)));
            }
        } else {
            content = calls::result(call, output);
        }
        if Some(i) == last {
            content.extend(changed.list.drain(..).map(|f| f.1));
        }
        let mut shown = calls::begin(run, call, project);
        shown["status"] = if ok { "completed" } else { "failed" }.into();
        if !content.is_empty() {
            shown["content"] = content.into();
        }
        out.update("tool_call", shown).await;
    }
}

async fn picture(file: &Media) -> Value {
    let small = tokio::fs::metadata(&file.path)
        .await
        .is_ok_and(|m| m.len() <= MAX_PICTURE);
    if small
        && file.mime.starts_with("image/")
        && let Ok(data) = tokio::fs::read(&file.path).await
    {
        return json!({"type": "image", "mimeType": file.mime, "data": BASE64_STANDARD.encode(data)});
    }
    json!({"type": "text", "text": format!("[attached: {}]", clean(&file.name))})
}
