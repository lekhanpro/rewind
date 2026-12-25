//! Turning a server's tools and results into what a model API accepts.

use crate::wire::{clean, head, tail};
use rw_core::ToolSpec;
use serde_json::{Map, Value, json};
use std::collections::HashSet;

/// The strictest limit among the big model APIs. The characters are limited too: letters, digits, _ and -.
const MAX_NAME: usize = 64;
const MAX_DESCRIPTION: usize = 4000;
const MAX_SCHEMA: usize = 32_000;
const MAX_RESULT: usize = 40_000;

#[derive(Clone, Debug)]
pub struct Tool {
    /// What the server calls it.
    pub name: String,
    pub title: Option<String>,
    pub read_only: bool,
    pub spec: ToolSpec,
    /// Arguments to repeat as HTTP headers: where they are, and the end of the header's name.
    pub headers: Vec<(Vec<String>, String)>,
}

/// `Err` says why the tool has to be left out.
pub fn tool(server: &str, v: &Value, http: bool) -> Result<Tool, String> {
    let name = v["name"].as_str().filter(|n| !n.is_empty());
    let name = name.ok_or("a tool without a name was left out")?;
    let schema = &v["inputSchema"];
    let headers = if http {
        param_headers(schema)
            .map_err(|e| format!("the tool {} was left out: {e}", clean(head(name, 100))))?
    } else {
        vec![]
    };
    let text = |v: &Value| {
        v.as_str()
            .map(|s| clean(s.trim()))
            .filter(|s| !s.is_empty())
    };
    let title = text(&v["title"]).or_else(|| text(&v["annotations"]["title"]));
    let mut description = text(&v["description"])
        .or_else(|| title.clone())
        .unwrap_or_else(|| format!("{} from the MCP server {server}", clean(head(name, 100))));
    if description.len() > MAX_DESCRIPTION {
        description = format!("{} [cut]", head(&description, MAX_DESCRIPTION));
    }
    let schema = schema_for_api(schema, &mut description);
    Ok(Tool {
        name: name.into(),
        title,
        read_only: v["annotations"]["readOnlyHint"] == true,
        spec: ToolSpec {
            name: public_name(server, name),
            description,
            schema,
        },
        headers,
    })
}

/// `mcp__server__tool`. A name that has to be changed to fit gets a hash of the original, so that two tools never
/// share one and a tool keeps its name whatever other tools come and go.
pub fn public_name(server: &str, tool: &str) -> String {
    let fits = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    };
    let plain = format!("mcp__{server}__{tool}");
    // Without the rules on underscores, `a` + `b__c` and `a__b` + `c` would be the same.
    let clear = !server.contains("__") && !server.ends_with('_');
    if fits(server) && fits(tool) && clear && plain.len() <= MAX_NAME {
        return plain;
    }
    let safe = |s: &str, max: usize| -> String {
        let s: String = s
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .take(max)
            .collect();
        if s.is_empty() { "_".into() } else { s }
    };
    let hash = blake3::hash(json!([server, tool]).to_string().as_bytes()).to_hex();
    let server = safe(server, 20);
    let room = MAX_NAME - "mcp__".len() - server.len() - "__".len() - 9;
    format!("mcp__{server}__{}_{}", safe(tool, room), &hash[..8])
}

/// Model APIs want an object at the top, and some refuse alternatives there. What has to go is described instead.
fn schema_for_api(schema: &Value, description: &mut String) -> Value {
    if schema.to_string().len() > MAX_SCHEMA {
        description.push_str("\n[The description of the arguments is too long to show. Ask the user how to call it.]");
        return json!({"type": "object"});
    }
    let mut map = schema.as_object().cloned().unwrap_or_default();
    let mut moved = Map::new();
    for key in [
        "oneOf", "anyOf", "allOf", "not", "if", "then", "else", "enum", "const",
    ] {
        if let Some(v) = map.remove(key) {
            moved.insert(key.into(), v);
        }
    }
    if !moved.is_empty() {
        description.push_str(&format!(
            "\nThe arguments must also match this JSON Schema: {}",
            Value::Object(moved)
        ));
    }
    map.insert("type".into(), "object".into());
    if !map.get("properties").is_some_and(Value::is_object) {
        map.insert("properties".into(), json!({}));
    }
    Value::Object(map)
}

/// The `x-mcp-header` marks in a schema. The protocol wants tools with bad ones left out.
fn param_headers(schema: &Value) -> Result<Vec<(Vec<String>, String)>, String> {
    const MARK: &str = "x-mcp-header";
    fn marks(v: &Value) -> usize {
        match v {
            Value::Object(m) => {
                m.get(MARK).is_some_and(|v| !v.is_object()) as usize
                    + m.values().map(marks).sum::<usize>()
            }
            Value::Array(a) => a.iter().map(marks).sum(),
            _ => 0,
        }
    }
    fn walk(
        v: &Value,
        path: &mut Vec<String>,
        out: &mut Vec<(Vec<String>, String)>,
    ) -> Result<(), String> {
        for (key, prop) in v["properties"].as_object().into_iter().flatten() {
            path.push(key.clone());
            if let Some(mark) = prop.get(MARK) {
                let name = mark.as_str().unwrap_or_default();
                let token = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
                if name.is_empty() || !name.bytes().all(token) {
                    return Err(format!("{MARK} on {key:?} is not a valid header name"));
                }
                if !matches!(
                    prop["type"].as_str(),
                    Some("string" | "integer" | "boolean")
                ) {
                    return Err(format!("{MARK} is not allowed on the type of {key:?}"));
                }
                if out.iter().any(|(_, n)| n.eq_ignore_ascii_case(name)) {
                    return Err(format!("{MARK} {name:?} is used twice"));
                }
                out.push((path.clone(), name.into()));
            }
            walk(prop, path, out)?;
            path.pop();
        }
        Ok(())
    }
    let mut out = vec![];
    walk(schema, &mut vec![], &mut out)?;
    if marks(schema) != out.len() {
        return Err(format!("{MARK} is used where it is not allowed"));
    }
    Ok(out)
}

impl Tool {
    pub fn header_values(&self, args: &Value) -> Vec<(String, String)> {
        let value = |path: &[String]| match path.iter().try_fold(args, |v, key| v.get(key))? {
            Value::String(s) => Some(s.clone()),
            v @ (Value::Number(_) | Value::Bool(_)) => Some(v.to_string()),
            _ => None,
        };
        self.headers
            .iter()
            .filter_map(|(path, name)| Some((name.clone(), value(path)?)))
            .collect()
    }
}

/// Every page together, without duplicates, sorted so that the model's prompt cache survives a server that lists
/// its tools in a new order each time.
pub fn collect(server: &str, listed: &[Value], http: bool, notes: &mut Vec<String>) -> Vec<Tool> {
    let mut seen = HashSet::new();
    let mut out = vec![];
    for v in listed {
        match tool(server, v, http) {
            Ok(t) if seen.insert(t.spec.name.clone()) => out.push(t),
            Ok(_) => {}
            Err(why) => notes.push(why),
        }
    }
    out.sort_by(|a, b| a.spec.name.cmp(&b.spec.name));
    out
}

/// A tool result as text, and whether the tool says it worked.
pub fn result_text(result: &Value) -> (String, bool) {
    let mut parts: Vec<String> = vec![];
    let mut has_text = false;
    let str = |v: &Value| clean(v.as_str().unwrap_or_default());
    let kind = |v: &Value| match v["mimeType"].as_str() {
        Some(m) => clean(head(m, 100)),
        None => "unknown type".into(),
    };
    let size = |v: &Value| {
        let bytes = v.as_str().map_or(0, str::len) / 4 * 3;
        match bytes {
            0..1024 => format!("{bytes} bytes"),
            _ => format!("{} KB", bytes / 1024),
        }
    };
    for item in result["content"].as_array().into_iter().flatten() {
        let part = match item["type"].as_str().unwrap_or_default() {
            "text" => {
                let text = str(&item["text"]);
                has_text |= !text.trim().is_empty();
                text
            }
            what @ ("image" | "audio") => {
                format!(
                    "[{what}, {}, {}, not shown]",
                    kind(item),
                    size(&item["data"])
                )
            }
            "resource_link" => {
                let mut s = format!("[link to {} at {}", str(&item["name"]), str(&item["uri"]));
                if item["description"].is_string() {
                    s.push_str(&format!(": {}", str(&item["description"])));
                }
                s + "]"
            }
            "resource" => {
                let r = &item["resource"];
                let uri = str(&r["uri"]);
                match r["text"].as_str() {
                    Some(t) => {
                        has_text = true;
                        format!("[resource {uri}]\n{}", clean(t))
                    }
                    None => format!(
                        "[resource {uri}, {}, {}, not shown]",
                        kind(r),
                        size(&r["blob"])
                    ),
                }
            }
            other => format!(
                "[content of the unknown type {:?}, not shown]",
                head(other, 50)
            ),
        };
        if !part.is_empty() {
            parts.push(part);
        }
    }
    // Servers should repeat it as text, and then it would only be there twice.
    if let Some(v) = result.get("structuredContent").filter(|_| !has_text) {
        parts.push(clean(&serde_json::to_string_pretty(v).unwrap_or_default()));
    }
    let ok = result["isError"] != true;
    let text = parts.join("\n");
    let text = match text.trim().is_empty() {
        true if ok => "(no output)".into(),
        true => "The tool failed without saying why.".into(),
        false => cut_middle(text),
    };
    (text, ok)
}

pub fn cut_middle(s: String) -> String {
    if s.len() <= MAX_RESULT {
        return s;
    }
    let (a, b) = (head(&s, MAX_RESULT / 2), tail(&s, MAX_RESULT / 2));
    format!(
        "{a}\n[... {} bytes cut ...]\n{b}",
        s.len() - a.len() - b.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_fit_and_never_clash() {
        assert_eq!(public_name("git", "log-all"), "mcp__git__log-all");
        let long = "x".repeat(90);
        let odd = [
            ("git", "a.b"),
            ("git", "a_b"),
            ("git", "a/b"),
            ("a", "b__c"),
            ("a__b", "c"),
            ("a_", "b"),
            ("a", "_b"),
            ("né ws", "日本"),
            ("né ws", "日木"),
            ("", ""),
            (&long, &long),
            (&long, "y"),
        ];
        let names: HashSet<String> = odd.iter().map(|(s, t)| public_name(s, t)).collect();
        assert_eq!(names.len(), odd.len());
        for n in names {
            assert!(n.len() <= 64 && n.starts_with("mcp__"), "{n}");
            assert!(
                n.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)),
                "{n}"
            );
        }
    }

    #[test]
    fn schemas_fit_model_apis() {
        let t = tool("s", &json!({"name": "a"}), false).unwrap();
        assert_eq!(t.spec.schema, json!({"type": "object", "properties": {}}));
        let v = json!({"name": "a", "description": "D\u{1b}[1m", "inputSchema": {
            "properties": {"x": {"oneOf": [{"type": "string"}]}}, "anyOf": [{"required": ["x"]}]}});
        let t = tool("s", &v, false).unwrap();
        assert!(t.spec.schema.get("anyOf").is_none());
        assert!(t.spec.schema["properties"]["x"]["oneOf"].is_array());
        assert!(t.spec.description.starts_with("D[1m\n") && t.spec.description.contains("anyOf"));
        let huge = json!({"name": "a", "inputSchema": {"description": "x".repeat(MAX_SCHEMA)}});
        assert_eq!(
            tool("s", &huge, false).unwrap().spec.schema,
            json!({"type": "object"})
        );
    }

    #[test]
    fn header_marks() {
        let of = |props: Value| {
            tool(
                "s",
                &json!({"name": "t", "inputSchema": {"properties": props}}),
                true,
            )
        };
        let t = of(json!({"r": {"type": "string", "x-mcp-header": "Region"},
            "o": {"type": "object", "properties": {"n": {"type": "integer", "x-mcp-header": "N"}}}}))
        .unwrap();
        let mut got = t.header_values(&json!({"r": "eu", "o": {"n": 4}}));
        got.sort();
        assert_eq!(
            got,
            [("N".into(), "4".into()), ("Region".into(), "eu".into())]
        );
        assert!(t.header_values(&json!({"r": null})).is_empty());
        for bad in [
            json!({"r": {"type": "string", "x-mcp-header": "a\r\nb"}}),
            json!({"r": {"type": "number", "x-mcp-header": "A"}}),
            json!({"r": {"type": "string", "x-mcp-header": "A"}, "q": {"type": "string", "x-mcp-header": "a"}}),
            json!({"r": {"type": "array", "items": {"type": "string", "x-mcp-header": "A"}}}),
        ] {
            assert!(of(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn results_become_text() {
        let (text, ok) = result_text(&json!({"content": [
            {"type": "text", "text": "hi\u{1b}[31m"},
            {"type": "image", "mimeType": "image/png", "data": "A".repeat(4096)},
            {"type": "resource_link", "name": "n", "uri": "file:///x"},
            {"type": "resource", "resource": {"uri": "u:1", "text": "body"}},
            {"type": "resource", "resource": {"uri": "u:2", "blob": "AAAA"}},
            {"type": "hologram"},
        ], "structuredContent": {"a": 1}}));
        assert!(ok);
        assert_eq!(
            text,
            "hi[31m\n[image, image/png, 3 KB, not shown]\n[link to n at file:///x]\n[resource u:1]\nbody\n\
             [resource u:2, unknown type, 3 bytes, not shown]\n[content of the unknown type \"hologram\", not shown]"
        );
        assert_eq!(
            result_text(&json!({"structuredContent": [1]})).0,
            "[\n  1\n]"
        );
        assert_eq!(
            result_text(&json!({"content": []})),
            ("(no output)".into(), true)
        );
        assert!(!result_text(&json!({"isError": true})).1);
        let big = json!({"content": [{"type": "text", "text": "é".repeat(100_000)}]});
        let text = result_text(&big).0;
        assert!(text.len() < MAX_RESULT + 100 && text.contains("bytes cut"));
    }
}
