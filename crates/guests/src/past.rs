//! What a guest knows of the conversation, and what it has to be told. A guest keeps its own memory, which only it can
//! read. So each step holds a mark that says where in that memory it is, and when the user goes back to a place the guest
//! cannot go back to, it is told the conversation in words.

use crate::look::cut;
use rw_core::{LayerId, Media, Message, Step, StepId, Tree};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fmt::Write;

/// Text of an earlier conversation that a guest is told at most. The newest counts.
const MAX_RECAP: usize = 80_000;
const MAX_OUTPUT: usize = 1500;
const MAX_ARGS: usize = 600;

/// A place in the memory of a guest. It lies in the `opaque` of the reply it belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mark {
    pub program: String,
    /// The guest's own name for the conversation.
    pub session: String,
    /// Its name for the turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<String>,
    /// Whether the turn was over here. Between two tool calls no guest can go on from the middle.
    #[serde(default)]
    pub whole: bool,
}

impl Mark {
    pub(crate) fn opaque(&self) -> Value {
        json!({"kind": "guest", "guest": self})
    }

    pub fn of(message: &Message) -> Option<Mark> {
        match message {
            Message::Assistant {
                opaque: Some(o), ..
            } if o["kind"] == "guest" => serde_json::from_value(o["guest"].clone()).ok(),
            _ => None,
        }
    }

    fn of_step(step: &Step) -> Option<Mark> {
        step.messages.iter().rev().find_map(Mark::of)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    /// Nobody has gone on from there, so the guest can.
    End,
    /// Several go on from there at the same time, each needs a copy.
    Shared,
    /// Its memory goes further than what the user went back to.
    Earlier,
}

/// One prompt for a guest, and all that came before it.
#[derive(Clone, Debug)]
pub struct Work {
    /// The layers of the files it starts from, root first.
    pub chain: Vec<LayerId>,
    pub prompt: String,
    pub files: Vec<Media>,
    pub(crate) mark: Option<(Mark, Place)>,
    /// Said after the mark by others.
    pub(crate) since: Vec<Message>,
    /// All before the prompt.
    pub(crate) before: Vec<Message>,
}

impl Work {
    /// What the user said last at `step`, for the guest `program`. `shared` when other runs start from here too, as in
    /// a race.
    pub fn at(tree: &Tree, step: StepId, program: &str, shared: bool) -> Work {
        let path = tree.path(step);
        let steps = || path.iter().filter_map(|id| tree.get(*id));
        let marked = steps().rev().find_map(|s| Some((s.id, Mark::of_step(s)?)));
        // One of another guest in between does not matter: what it said is told.
        let marked = match marked {
            Some((_, m)) if m.program != program => steps().rev().find_map(|s| {
                let mark = Mark::of_step(s).filter(|m| m.program == program)?;
                Some((s.id, mark))
            }),
            other => other,
        };
        let (mut before, mut since) = (vec![], vec![]);
        for step in steps() {
            if marked.as_ref().is_some_and(|(id, _)| step.id > *id) {
                since.extend(step.messages.iter().cloned());
            }
            before.extend(step.messages.iter().cloned());
        }
        let (prompt, files) = take_prompt(&mut before);
        take_prompt(&mut since);
        let mark = marked.map(|(id, mark)| {
            let went_on = tree.steps.iter().any(|s| {
                let same = || Mark::of_step(s).is_some_and(|m| m.session == mark.session);
                s.id > id && !path.contains(&s.id) && same()
            });
            let place = match (went_on, shared) {
                (true, _) => Place::Earlier,
                (_, true) => Place::Shared,
                _ => Place::End,
            };
            (mark, place)
        });
        Work {
            chain: tree.layers(step),
            prompt,
            files,
            mark,
            since,
            before,
        }
    }

    /// A task of its own, for a helper that should know nothing else.
    pub fn alone(chain: Vec<LayerId>, prompt: impl Into<String>) -> Work {
        Work {
            chain,
            prompt: prompt.into(),
            files: vec![],
            mark: None,
            since: vec![],
            before: vec![],
        }
    }

    /// The prompt for a guest that remembers all up to its mark, or nothing.
    pub(crate) fn text(&self, remembers: bool) -> String {
        let (told, head) = match remembers {
            true => (
                &self.since,
                "Since your last reply this happened in the same project, without you:",
            ),
            false => (
                &self.before,
                "You are taking over a conversation that is under way. The files are as it left them. So far:",
            ),
        };
        match recap(told) {
            None => self.prompt.clone(),
            Some(recap) => format!(
                "{head}\n\n<conversation>\n{recap}</conversation>\n\nNow the user says:\n\n{}",
                self.prompt
            ),
        }
    }
}

/// Takes off what the user said after the last reply.
fn take_prompt(messages: &mut Vec<Message>) -> (String, Vec<Media>) {
    let last = messages
        .iter()
        .rposition(|m| matches!(m, Message::Assistant { .. } | Message::Tool { .. }));
    let mut from = last.map_or(0, |n| n + 1);
    // Files right after the results of tools belong to them.
    while matches!(messages.get(from), Some(Message::Files { .. })) && from > 0 {
        from += 1;
    }
    let (mut text, mut all) = (vec![], vec![]);
    for message in messages.split_off(from) {
        match message {
            Message::User { text: t } => text.push(t),
            Message::Files { files } => all.extend(files),
            _ => {}
        }
    }
    (text.join("\n\n"), all)
}

fn recap(messages: &[Message]) -> Option<String> {
    let mut parts: Vec<String> = vec![];
    let mut room = MAX_RECAP;
    for message in messages.iter().rev() {
        let part = said(message);
        if part.is_empty() {
            continue;
        }
        if part.len() > room {
            let left = parts.is_empty().then(|| cut(&part, room));
            parts.extend(left);
            parts.push("[Older parts are left out.]\n".into());
            break;
        }
        room -= part.len();
        parts.push(part);
    }
    parts.reverse();
    (!parts.is_empty()).then(|| parts.concat())
}

fn said(message: &Message) -> String {
    let mut out = String::new();
    match message {
        Message::User { text } => {
            let _ = writeln!(out, "User: {text}\n");
        }
        Message::Assistant { text, calls, .. } => {
            if !text.trim().is_empty() {
                let _ = writeln!(out, "Assistant: {}\n", text.trim());
            }
            for call in calls {
                let args = cut(&call.args.to_string(), MAX_ARGS);
                let _ = writeln!(out, "Assistant used {}: {args}\n", call.name);
            }
        }
        Message::Tool { output, ok, .. } => {
            let how = if *ok { "" } else { " (it failed)" };
            let _ = writeln!(out, "Result{how}: {}\n", cut(output.trim(), MAX_OUTPUT));
        }
        Message::Files { files } => {
            let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
            let _ = writeln!(out, "Attached: {}\n", names.join(", "));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rw_core::{StepKind, ToolCall, Usage};

    fn step(tree: &mut Tree, parent: Option<StepId>, messages: Vec<Message>) -> StepId {
        let id = tree.steps.len() as StepId;
        tree.steps.push(Step {
            id,
            parent,
            run: 1,
            kind: StepKind::Model,
            title: String::new(),
            messages,
            layer: (id > 0).then_some(id * 10),
            changes: vec![],
            usage: Usage::default(),
            at: 0,
            took_ms: 0,
            typed: None,
        });
        id
    }

    fn user(text: &str) -> Message {
        Message::User { text: text.into() }
    }

    fn reply(text: &str, mark: Option<(&str, &str)>) -> Message {
        let mark = mark.map(|(program, session)| Mark {
            program: program.into(),
            session: session.into(),
            turn: None,
            whole: true,
        });
        Message::Assistant {
            text: text.into(),
            calls: vec![],
            opaque: mark.map(|m| m.opaque()),
        }
    }

    #[test]
    fn a_guest_goes_on_where_it_was() {
        let mut tree = Tree::default();
        let root = step(&mut tree, None, vec![]);
        let a = step(&mut tree, Some(root), vec![user("one")]);
        let first = Work::at(&tree, a, "claude", false);
        assert_eq!(first.prompt, "one");
        assert!(first.mark.is_none() && first.before.is_empty());
        assert_eq!(first.text(false), "one");

        let b = step(
            &mut tree,
            Some(a),
            vec![reply("done", Some(("claude", "s1")))],
        );
        let c = step(&mut tree, Some(b), vec![user("two")]);
        let next = Work::at(&tree, c, "claude", false);
        assert_eq!(next.chain, [10, 20, 30]);
        assert!(matches!(&next.mark, Some((m, Place::End)) if m.session == "s1"));
        assert_eq!(next.text(true), "two");
        assert!(next.text(false).contains("Assistant: done"));
        assert!(matches!(
            Work::at(&tree, c, "claude", true).mark,
            Some((_, Place::Shared))
        ));

        // Another model says something in between.
        let d = step(&mut tree, Some(c), vec![reply("from another", None)]);
        let e = step(&mut tree, Some(d), vec![user("three")]);
        let told = Work::at(&tree, e, "claude", false).text(true);
        assert!(told.contains("User: two") && told.contains("Assistant: from another"));
        assert!(told.ends_with("three") && !told.contains("done"));
        assert!(Work::at(&tree, e, "codex", false).mark.is_none());
    }

    #[test]
    fn going_back_is_noticed() {
        let mut tree = Tree::default();
        let root = step(&mut tree, None, vec![]);
        let a = step(
            &mut tree,
            Some(root),
            vec![user("one"), reply("1", Some(("claude", "s")))],
        );
        let b = step(
            &mut tree,
            Some(a),
            vec![user("two"), reply("2", Some(("claude", "s")))],
        );
        let fork = step(&mut tree, Some(a), vec![user("other")]);
        assert!(matches!(
            Work::at(&tree, fork, "claude", false).mark,
            Some((_, Place::Earlier))
        ));
        let on = step(&mut tree, Some(b), vec![user("on")]);
        assert!(matches!(
            Work::at(&tree, on, "claude", false).mark,
            Some((_, Place::End))
        ));
    }

    #[test]
    fn a_long_conversation_is_told_from_its_end() {
        let call = ToolCall {
            id: "1".into(),
            name: "bash".into(),
            args: json!({"command": "ls"}),
        };
        let mut all = vec![user("the beginning")];
        all.extend((0..200).map(|_| user(&"x".repeat(1000))));
        all.push(Message::Assistant {
            text: String::new(),
            calls: vec![call],
            opaque: None,
        });
        all.push(Message::Tool {
            call_id: "1".into(),
            output: "o".repeat(5000),
            ok: false,
        });
        let text = recap(&all).unwrap();
        assert!(text.len() < MAX_RECAP + 100 && text.starts_with("[Older parts"));
        assert!(text.contains("used bash: {\"command\":\"ls\"}") && text.contains("(it failed)"));
        let huge = recap(&[user(&"y".repeat(3 * MAX_RECAP))]).unwrap();
        assert!(huge.contains("bytes left out"));
    }

    #[test]
    fn pictures_of_tools_are_not_the_users() {
        let media = |name: &str| Message::Files {
            files: vec![Media {
                name: name.into(),
                mime: "image/png".into(),
                path: "x".into(),
            }],
        };
        let tool = Message::Tool {
            call_id: "1".into(),
            output: String::new(),
            ok: true,
        };
        let mut all = vec![tool, media("shot"), user("look"), media("mine")];
        let (text, files) = take_prompt(&mut all);
        assert_eq!(
            (text.as_str(), files.len(), files[0].name.as_str()),
            ("look", 1, "mine")
        );
        assert_eq!(all.len(), 2);
    }
}
