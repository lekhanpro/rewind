use rw_core::{Event, ROOT, RunState, Step, StepKind, Tree, Usage};
use std::time::Duration;
use tokio::sync::mpsc;

/// With `same` the panic is on the thread that draws, otherwise on another one.
fn main() {
    let mut rt = match std::env::args().nth(1).as_deref() {
        Some("same") => tokio::runtime::Builder::new_current_thread(),
        _ => tokio::runtime::Builder::new_multi_thread(),
    };
    rt.enable_all().build().unwrap().block_on(ui());
}

async fn ui() {
    let (cmds, mut asked) = mpsc::channel(16);
    let (out, events) = mpsc::channel(16);
    let root = Step {
        id: ROOT, parent: None, run: 0, kind: StepKind::Root, title: "start".into(), messages: vec![], layer: None,
        changes: vec![], usage: Usage::default(), at: 0, took_ms: 0,
    };
    let ready = Event::Ready { project: "/tmp/crash".into(), model: "crash".into(), tree: Tree { steps: vec![root] } };
    out.send(ready).await.unwrap();
    tokio::spawn(async move {
        asked.recv().await;
        let _ = out.send(Event::RunStarted { run: 1, from: ROOT, race: None, lane: 0 }).await;
        let _ = out.send(Event::RunChanged { run: 1, state: RunState::Thinking, note: String::new() }).await;
        for _ in 0..40 {
            let _ = out.send(Event::Text { run: 1, text: "word ".into() }).await;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the engine broke on purpose");
    });
    if let Err(e) = rw_tui::run(cmds, events, Default::default()).await {
        eprintln!("rewind: {e}");
        std::process::exit(1);
    }
}
