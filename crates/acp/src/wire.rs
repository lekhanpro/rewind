//! What clients send. Unknown fields are ignored, as the protocol grows by them.

use serde::Deserialize;
use serde::de::{Deserializer, Error};
use serde_json::Value;
use std::path::PathBuf;

/// Clients may send null for a field they leave out.
fn or_default<'de, D: Deserializer<'de>, T: Deserialize<'de> + Default>(
    d: D,
) -> Result<T, D::Error> {
    Ok(Option::deserialize(d)?.unwrap_or_default())
}

/// A capability is there when it is an object, whatever it holds.
fn present<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    Ok(Value::deserialize(d)?.is_object())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Initialize {
    pub protocol_version: u32,
    #[serde(default, deserialize_with = "or_default")]
    pub client_capabilities: Client,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Client {
    #[serde(deserialize_with = "or_default")]
    pub fs: Fs,
    #[serde(deserialize_with = "present")]
    pub plan: bool,
    #[serde(deserialize_with = "or_default")]
    pub session: OfSession,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Fs {
    #[serde(deserialize_with = "or_default")]
    pub read_text_file: bool,
    #[serde(deserialize_with = "or_default")]
    pub write_text_file: bool,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(default)]
pub struct OfSession {
    #[serde(deserialize_with = "present")]
    pub notices: bool,
    #[serde(deserialize_with = "present")]
    pub compaction: bool,
}

/// `session/new`, `session/load` and `session/resume`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Open {
    pub session_id: Option<String>,
    pub cwd: PathBuf,
    pub mcp_servers: Vec<McpServer>,
    #[serde(default)]
    pub system_prompt: Option<SystemPrompt>,
}

#[derive(Debug, Deserialize)]
pub struct SystemPrompt {
    pub mode: String,
    pub content: Vec<Block>,
}

#[derive(Debug)]
pub enum McpServer {
    Local(LocalServer),
    Remote(RemoteServer),
}

#[derive(Debug, Deserialize)]
pub struct LocalServer {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<Pair>,
}

#[derive(Debug, Deserialize)]
pub struct RemoteServer {
    pub name: String,
    pub url: String,
    pub headers: Vec<Pair>,
}

#[derive(Debug, Deserialize)]
pub struct Pair {
    pub name: String,
    pub value: String,
}

impl<'de> Deserialize<'de> for McpServer {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(d)?;
        match value.get("type").and_then(Value::as_str) {
            None | Some("stdio") => LocalServer::deserialize(value).map(Self::Local),
            Some("http") => RemoteServer::deserialize(value).map(Self::Remote),
            Some(other) => {
                let text =
                    format!("MCP servers of type {other:?} are not supported, only stdio and http");
                return Err(D::Error::custom(text));
            }
        }
        .map_err(D::Error::custom)
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfOne {
    pub session_id: String,
}

#[derive(Debug, Deserialize)]
pub struct List {
    pub cwd: Option<PathBuf>,
    pub cursor: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Prompt {
    pub session_id: String,
    pub prompt: Vec<Block>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetMode {
    pub session_id: String,
    pub mode_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetOption {
    pub session_id: String,
    pub config_id: String,
    pub value: Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelRequest {
    pub request_id: Value,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Text {
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    Image {
        data: String,
        mime_type: String,
    },
    Audio {},
    #[serde(rename_all = "camelCase")]
    ResourceLink {
        uri: String,
        name: String,
    },
    Resource {
        resource: Resource,
    },
}

/// One of `text` and `blob` is there.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Resource {
    pub uri: String,
    pub text: Option<String>,
    pub blob: Option<String>,
    pub mime_type: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn capabilities_in_every_spelling() {
        let of = |v: Value| serde_json::from_value::<Client>(v).unwrap();
        let full = of(json!({
            "fs": {"readTextFile": true, "writeTextFile": null}, "plan": {}, "terminal": true, "new": 1,
            "session": {"notices": {}, "compaction": null, "configOptions": {"boolean": {}}},
        }));
        assert!(full.fs.read_text_file && !full.fs.write_text_file && full.plan);
        assert!(full.session.notices && !full.session.compaction);
        let none = of(json!({"fs": null, "plan": null, "session": null}));
        assert!(!none.fs.read_text_file && !none.plan && !none.session.notices);
        let bare: Initialize =
            serde_json::from_value(json!({"protocolVersion": 1, "clientCapabilities": null}))
                .unwrap();
        assert!(!bare.client_capabilities.plan);
    }

    #[test]
    fn mcp_servers() {
        let of = |v: Value| serde_json::from_value::<McpServer>(v).map_err(|e| e.to_string());
        let local = json!({"name": "a", "command": "/x", "args": ["1"], "env": [{"name": "K", "value": "v"}]});
        assert!(matches!(of(local), Ok(McpServer::Local(s)) if s.env[0].value == "v"));
        let remote = json!({"type": "http", "name": "a", "url": "http://x", "headers": []});
        assert!(matches!(of(remote), Ok(McpServer::Remote(_))));
        assert!(
            of(json!({"type": "sse", "name": "a", "url": "x", "headers": []}))
                .unwrap_err()
                .contains("sse")
        );
        assert!(of(json!({"name": "a"})).unwrap_err().contains("command"));
    }
}
