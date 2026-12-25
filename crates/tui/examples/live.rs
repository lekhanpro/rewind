//! The interface in a real terminal with an engine that only repeats what it is told. For trying keys and motion.
//!
//!     cargo run -p rw-tui --example live
//!
//! `--panic` breaks on purpose after a second, to see that the terminal comes back.

use rw_core::*;
use rw_tui::{UiOptions, run};
use std::time::Duration;
use tokio::sync::mpsc;

fn step(
    id: StepId,
    parent: Option<StepId>,
    run: RunId,
    kind: StepKind,
    messages: Vec<Message>,
) -> Step {
    let title = if kind == StepKind::User {
        "a prompt"
    } else {
        "an answer"
    };
    let (layer, at) = (None, now_ms());
    Step {
        id,
        parent,
        run,
        kind,
        title: title.into(),
        messages,
        layer,
        changes: vec![],
        usage: Usage::default(),
        at,
        took_ms: 0,
    }
}

async fn engine(mut cmds: mpsc::Receiver<Command>, out: mpsc::Sender<Event>) -> Option<()> {
    let tree = Tree {
        steps: vec![step(0, None, 0, StepKind::Root, vec![])],
    };
    out.send(Event::Ready {
        project: std::env::current_dir().ok()?,
        model: "echo".into(),
        tree,
    })
    .await
    .ok()?;
    let mut next = 1;
    let mut run = 0;
    while let Some(c) = cmds.recv().await {
        let Command::Prompt { at, text } = c else {
            if matches!(c, Command::Quit) {
                return None;
            } else {
                continue;
            }
        };
        run += 1;
        let user = step(
            next,
            Some(at),
            run,
            StepKind::User,
            vec![Message::User { text: text.clone() }],
        );
        out.send(Event::StepAdded { step: user }).await.ok()?;
        out.send(Event::RunStarted {
            run,
            from: next,
            race: None,
            lane: 0,
        })
        .await
        .ok()?;
        for w in text.split_inclusive(' ') {
            tokio::time::sleep(Duration::from_millis(60)).await;
            out.send(Event::Text {
                run,
                text: w.into(),
            })
            .await
            .ok()?;
        }
        let said = vec![Message::Assistant {
            text,
            calls: vec![],
            opaque: None,
        }];
        out.send(Event::StepAdded {
            step: step(next + 1, Some(next), run, StepKind::Model, said),
        })
        .await
        .ok()?;
        let state = RunState::Done { passed: None };
        out.send(Event::RunChanged {
            run,
            state,
            note: String::new(),
        })
        .await
        .ok()?;
        next += 2;
    }
    None
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let (cmds, cmds_in) = mpsc::channel(16);
    let (out, events) = mpsc::channel(256);
    tokio::spawn(engine(cmds_in, out));
    if std::env::args().any(|a| a == "--panic") {
        tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            panic!("on purpose");
        });
    }
    run(cmds, events, UiOptions::default()).await
}
