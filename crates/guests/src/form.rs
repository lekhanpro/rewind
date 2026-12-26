//! Questions with more than one field, asked one after the other.

use crate::news::{Answer, Choice, Kind};
use crate::talk::{Heard, Wanted};
use serde_json::{Map, Value, json};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Field {
    /// The key of its answer.
    pub key: String,
    pub question: String,
    pub choices: Vec<Choice>,
    /// What each choice stands for. The same length as `choices`.
    pub values: Vec<Value>,
    pub several: bool,
    pub typed: bool,
    /// Where a typed answer goes, when that is another key.
    pub typed_key: Option<String>,
    pub number: bool,
    pub required: bool,
}

#[derive(Debug)]
pub struct Form {
    pub fields: Vec<Field>,
    /// Said above the first question.
    pub head: String,
    call: Option<String>,
    key: String,
    at: usize,
    pub got: Map<String, Value>,
}

impl Form {
    pub fn new(key: &str, call: Option<String>, head: &str, fields: Vec<Field>) -> Form {
        Form {
            fields,
            head: head.into(),
            call,
            key: key.into(),
            at: 0,
            got: Map::new(),
        }
    }

    /// The question to ask now. None when all are answered.
    pub fn next(&self) -> Option<Heard> {
        let field = self.fields.get(self.at)?;
        let same = self.head.trim() == field.question.trim();
        let detail = if same { "" } else { self.head.as_str() };
        Some(Heard::Ask(Wanted {
            key: self.key.clone(),
            call: self.call.clone(),
            kind: Some(Kind::Question),
            question: field.question.clone(),
            detail: detail.into(),
            choices: field.choices.clone(),
            several: field.several,
            typed: field.typed,
            ..Wanted::default()
        }))
    }

    /// False when it was turned down, and with it the whole form.
    pub fn take(&mut self, answer: Answer) -> bool {
        let Some(field) = self.fields.get(self.at) else {
            return false;
        };
        let said = match answer {
            Answer::Said(said) if !said.is_empty() => said,
            _ if field.required => return false,
            _ => vec![],
        };
        let (mut chosen, mut typed) = (vec![], vec![]);
        for word in said {
            match field.choices.iter().position(|c| c.label == word) {
                Some(n) => chosen.push(field.values[n].clone()),
                None if field.typed => typed.push(word),
                None => return false,
            }
        }
        let typed = typed.join(", ");
        if !typed.is_empty() {
            match &field.typed_key {
                Some(key) => {
                    self.got.insert(key.clone(), typed.into());
                }
                None if field.number => match typed.trim().parse::<f64>() {
                    Ok(n) if n.fract() == 0.0 && n.abs() < 1e15 => chosen.push(json!(n as i64)),
                    Ok(n) if n.is_finite() => chosen.push(json!(n)),
                    _ => return false,
                },
                None => chosen.push(typed.into()),
            }
        }
        if field.several {
            self.got.insert(field.key.clone(), chosen.into());
        } else if let Some(one) = chosen.into_iter().next() {
            self.got.insert(field.key.clone(), one);
        }
        self.at += 1;
        true
    }
}

/// The fields of an elicitation, in ACP and MCP. None when there is one we cannot ask for.
pub fn elicitation(schema: &Value) -> Option<Vec<Field>> {
    let properties = schema["properties"].as_object()?;
    let required = |key: &str| {
        let list = schema["required"].as_array();
        list.is_some_and(|l| l.iter().any(|k| k == key))
    };
    let mut out = vec![];
    for (key, about) in properties {
        // The typed answer that goes with the choice before it.
        if let Some(base) = key.strip_suffix("_custom")
            && properties.contains_key(base)
        {
            continue;
        }
        let text = |k: &str| about[k].as_str().filter(|s| !s.trim().is_empty());
        let mut field = Field {
            key: key.clone(),
            question: text("title").or(text("description")).unwrap_or(key).into(),
            required: required(key),
            ..Field::default()
        };
        let choices = |from: &Value| -> Vec<(Choice, Value)> {
            let list = from["oneOf"].as_array().or(from["anyOf"].as_array());
            let list = list.or(from["enum"].as_array());
            let names = from["enumNames"].as_array();
            let list = list.into_iter().flatten().enumerate();
            let choices = list.filter_map(|(n, v)| {
                let value = v.get("const").unwrap_or(v);
                let name = names.and_then(|names| names.get(n)).unwrap_or(&v["title"]);
                let label = name.as_str().or(value.as_str())?;
                let about = v["description"].as_str().unwrap_or("");
                let choice = Choice {
                    label: label.into(),
                    about: about.into(),
                };
                Some((choice, value.clone()))
            });
            choices.collect()
        };
        let found = match about["type"].as_str()? {
            "string" => choices(about),
            "array" => {
                field.several = true;
                let found = choices(&about["items"]);
                if found.is_empty() {
                    return None;
                }
                found
            }
            "boolean" => [("Yes", true), ("No", false)]
                .map(|(label, value)| {
                    let choice = Choice {
                        label: label.into(),
                        about: String::new(),
                    };
                    (choice, json!(value))
                })
                .into(),
            "number" | "integer" => {
                field.number = true;
                vec![]
            }
            _ => return None,
        };
        let custom = format!("{key}_custom");
        if properties.contains_key(&custom) {
            field.typed_key = Some(custom);
        }
        field.typed = found.is_empty() || field.typed_key.is_some();
        (field.choices, field.values) = found.into_iter().unzip();
        out.push(field);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(words: &[&str]) -> Answer {
        Answer::Said(words.iter().map(|w| w.to_string()).collect())
    }

    #[test]
    fn all_kinds_of_fields() {
        let schema = json!({"type": "object", "required": ["pm", "n"], "properties": {
            "pm": {"type": "string", "title": "Which one?", "oneOf": [{"const": "bun", "title": "Bun"}, {"const": "npm"}]},
            "pm_custom": {"type": "string"},
            "many": {"type": "array", "items": {"type": "string", "enum": ["a", "b"]}},
            "n": {"type": "integer"},
            "ok": {"type": "boolean"},
            "free": {"type": "string", "description": "Anything else?"},
        }});
        let fields = elicitation(&schema).unwrap();
        // The order is that of the keys.
        let keys: Vec<&str> = fields.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(keys, ["free", "many", "n", "ok", "pm"]);
        let mut form = Form::new("k", None, "Before I start", fields);
        let asked = |form: &Form| match form.next() {
            Some(Heard::Ask(w)) => (w.question, w.detail, w.typed),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            asked(&form),
            ("Anything else?".into(), "Before I start".into(), true)
        );
        assert!(form.take(Answer::No), "it is not required");
        assert!(form.take(said(&["a", "b"])));
        assert!(!form.take(said(&["many"])), "not a number");
        assert!(form.take(said(&["3"])));
        assert!(form.take(said(&["No"])));
        assert!(!form.take(Answer::No), "it is required");
        assert!(form.take(said(&["deno"])));
        assert!(form.next().is_none());
        assert_eq!(
            Value::from(form.got),
            json!({"many": ["a", "b"], "n": 3, "ok": false, "pm_custom": "deno"})
        );
        assert!(elicitation(&json!({"properties": {"x": {"type": "object"}}})).is_none());
        assert!(elicitation(&json!({})).is_none());
    }
}
