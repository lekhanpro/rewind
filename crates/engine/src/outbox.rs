//! Events on their way to the interface. Pushing never waits, so neither the command loop nor a run can deadlock
//! with an interface that is itself waiting to send a command. While the interface is behind, streamed text piles
//! up in one event instead of thousands.

use crate::lock;
use rw_core::*;
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::{Notify, mpsc};

/// How far back to look for text of the same run when several runs stream at once.
const LOOK_BACK: usize = 32;
/// After closing, give up on an interface that takes nothing for this long.
const STALLED: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct Outbox {
    queue: Mutex<VecDeque<Event>>,
    ready: Notify,
    closed: CancellationToken,
}

impl Outbox {
    pub fn push(&self, event: Event) {
        let mut queue = lock(&self.queue);
        if let Some(event) = merge(&mut queue, event) {
            queue.push_back(event);
        }
        drop(queue);
        self.ready.notify_one();
    }

    pub fn close(&self) {
        self.closed.cancel();
    }

    /// Passes events on until closed. An interface that went away stops the engine.
    pub async fn forward(&self, tx: mpsc::Sender<Event>, stop: &CancellationToken) {
        loop {
            let last_round = self.closed.is_cancelled();
            loop {
                let Some(event) = lock(&self.queue).pop_front() else {
                    break;
                };
                let stalled = async {
                    self.closed.cancelled().await;
                    tokio::time::sleep(STALLED).await;
                };
                tokio::select! {
                    sent = tx.send(event) => if sent.is_err() {
                        return stop.cancel();
                    },
                    _ = stalled => return,
                }
            }
            if last_round {
                return;
            }
            tokio::select! {
                _ = self.ready.notified() => {}
                _ = self.closed.cancelled() => {}
                _ = tx.closed() => return stop.cancel(),
            }
        }
    }
}

/// Joins streamed text onto the same run's queued text. Gives the event back if it needs its own place.
fn merge(queue: &mut VecDeque<Event>, event: Event) -> Option<Event> {
    let Some(run) = streaming(&event) else {
        return Some(event);
    };
    for old in queue.iter_mut().rev().take(LOOK_BACK) {
        // Text may move ahead of other runs' text, but never across anything else.
        let Some(other) = streaming(old) else {
            break;
        };
        if other != run {
            continue;
        }
        match (old, &event) {
            (Event::Text { text, .. }, Event::Text { text: more, .. })
            | (Event::Thinking { text, .. }, Event::Thinking { text: more, .. }) => {
                text.push_str(more)
            }
            (
                Event::ToolOutput { call_id, text, .. },
                Event::ToolOutput {
                    call_id: same,
                    text: more,
                    ..
                },
            ) if call_id == same => text.push_str(more),
            _ => break,
        }
        return None;
    }
    Some(event)
}

fn streaming(event: &Event) -> Option<RunId> {
    match event {
        Event::Text { run, .. } | Event::Thinking { run, .. } | Event::ToolOutput { run, .. } => {
            Some(*run)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(run: RunId, text: &str) -> Event {
        Event::Text {
            run,
            text: text.into(),
        }
    }

    #[test]
    fn text_is_joined_per_run_but_not_across_other_events() {
        let out = Outbox::default();
        out.push(text(1, "a"));
        out.push(text(2, "x"));
        out.push(text(1, "b"));
        out.push(Event::Error {
            run: None,
            text: "!".into(),
        });
        out.push(text(1, "c"));
        let seen: Vec<_> = lock(&out.queue)
            .iter()
            .map(|e| match e {
                Event::Text { text, .. } | Event::Error { text, .. } => text.clone(),
                _ => String::new(),
            })
            .collect();
        assert_eq!(seen, ["ab", "x", "!", "c"]);
    }
}
