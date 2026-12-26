//! Goes on with another model when the one in use has reached a limit or cannot be reached. Only with those that the user named for this:
//! the conversation then goes to that company as well.

use crate::{config::Settings, purse};
use anyhow::Result;
use rw_core::{CancellationToken, Delta, Provider, Reply, Request};
use rw_engine::Models;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

/// A shorter wait than this is not worth a change of the model.
const PATIENCE: u64 = 10;
/// How long one is left alone that failed without saying for how long.
const REST: Duration = Duration::from_secs(15 * 60);
/// The same after something that may be over soon, such as an overloaded server.
const NAP: Duration = Duration::from_secs(60);

/// Whom to ask, in this order, by names as `--model` takes them. One list for everything that runs in this program.
static LIST: Mutex<Vec<String>> = Mutex::new(vec![]);
/// For those who wait right now.
static CHANGED: tokio::sync::Notify = tokio::sync::Notify::const_new();
/// Who needs a rest, and until when.
static RESTING: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Names with commas between them.
pub fn parse(text: &str) -> Vec<String> {
    let names = text.split(',').map(str::trim);
    names.filter(|n| !n.is_empty()).map(Into::into).collect()
}

pub fn list() -> Vec<String> {
    lock(&LIST).clone()
}

pub fn set(names: Vec<String>) {
    *lock(&LIST) = names;
    CHANGED.notify_waiters();
}

/// None when it may be asked now.
fn rests(name: &str) -> Option<Instant> {
    let until = *lock(&RESTING).as_ref()?.get(name)?;
    Some(until).filter(|t| *t > Instant::now())
}

fn rest(name: &str, time: Duration) {
    // Limits for a day are looked at again after a while, in case somebody paid.
    let until = Instant::now() + time.min(Duration::from_secs(3600));
    lock(&RESTING)
        .get_or_insert_default()
        .insert(name.into(), until);
}

/// Whether another model may do better, and how long to leave this one alone.
fn leaves(error: &str) -> Option<Duration> {
    let status = error.get(..3).and_then(|s| s.parse::<u16>().ok());
    match status {
        Some(401..=404 | 429) => Some(REST),
        Some(408 | 409 | 500..=599) => Some(NAP),
        Some(_) => None,
        None => ["connection failed", "no answer from the server"]
            .iter()
            .any(|s| error.contains(s))
            .then_some(NAP),
    }
}

pub struct Relay {
    settings: Settings,
    /// The one that was chosen, by its full name.
    name: String,
    model: Arc<dyn Provider>,
    /// Who is being asked now.
    active: Mutex<Arc<dyn Provider>>,
    /// Who answered last.
    last: Mutex<String>,
}

enum End {
    Reply(Result<Reply>),
    /// Nothing was said yet. Why, and for how long.
    Leave(String, Duration),
}

/// `model` as it is where nothing could take its place: for the demo and for a server that gets everything.
pub fn wrap(
    settings: &Settings,
    name: Option<&str>,
    model: Arc<dyn Provider>,
) -> Arc<dyn Provider> {
    let name = name.map(str::to_string).or(settings.user.model.clone());
    match name {
        Some(name)
            if settings.user.provider.is_none()
                && !settings.is_demo(Some(&name))
                && !name.starts_with(crate::teams::PREFIX) =>
        {
            Arc::new(Relay {
                settings: settings.clone(),
                active: Mutex::new(model.clone()),
                last: Mutex::new(name.clone()),
                name,
                model,
            })
        }
        name => purse::meter(settings, name.as_deref(), model),
    }
}

impl Relay {
    fn other(&self, name: &str) -> Result<Arc<dyn Provider>> {
        // The effort is in the words of another provider.
        self.settings.server_for(Some(name))?.provider(None, None)
    }

    /// Everybody who may be asked now, best first. Never empty.
    fn who(&self, tokens: usize) -> Vec<String> {
        let list = list();
        if list.is_empty() {
            return vec![self.name.clone()];
        }
        let known = crate::models::Catalog(self.settings.clone());
        let fits = |n: &String| {
            known
                .context_tokens(Some(n))
                .is_none_or(|most| tokens <= most)
        };
        let mut all = vec![self.name.clone()];
        for name in list {
            if !all.contains(&name) && fits(&name) {
                all.push(name);
            }
        }
        let awake: Vec<_> = all.iter().filter(|n| rests(n).is_none()).cloned().collect();
        if !awake.is_empty() {
            return awake;
        }
        // All of them rest. The one that is ready first says how long it still takes.
        let first = all.iter().min_by_key(|n| rests(n));
        vec![first.unwrap_or(&self.name).clone()]
    }

    async fn ask(
        &self,
        name: &str,
        model: &Arc<dyn Provider>,
        req: Request,
        out: &mpsc::Sender<Delta>,
        cancel: &CancellationToken,
        tried: &[String],
    ) -> End {
        let tokens = size(&req);
        // Looked at anew each time, as the user may name somebody while this one waits.
        let may_leave = || {
            let who = self.who(tokens);
            who.iter()
                .any(|n| n != name && !tried.contains(n) && rests(n).is_none())
        };
        let own = cancel.child_token();
        let (tx, mut rx) = mpsc::channel(64);
        let reply = model.reply(req, tx, own.clone());
        tokio::pin!(reply);
        let (mut said, mut waited, mut why) = (false, 0, None);
        let result = loop {
            tokio::select! {
                biased;
                Some(delta) = rx.recv() => {
                    if let Delta::Wait { seconds, reason } = &delta {
                        waited += seconds;
                        if !said && waited >= PATIENCE && may_leave() {
                            own.cancel();
                            return End::Leave(reason.clone(), Duration::from_secs(waited));
                        }
                        why = Some(reason.clone());
                    } else {
                        (said, why) = (true, None);
                    }
                    let _ = out.send(delta).await;
                }
                () = CHANGED.notified(), if why.is_some() && !said => {
                    if may_leave() && let Some(why) = why.take() {
                        own.cancel();
                        return End::Leave(why, Duration::from_secs(waited));
                    }
                }
                result = &mut reply => break result,
            }
        };
        while let Ok(delta) = rx.try_recv() {
            said |= !matches!(delta, Delta::Wait { .. });
            let _ = out.send(delta).await;
        }
        match result {
            Err(e) if !said && !cancel.is_cancelled() && may_leave() => {
                let why = format!("{e:#}");
                match leaves(&why) {
                    Some(time) => End::Leave(why, time),
                    None => End::Reply(Err(e)),
                }
            }
            other => End::Reply(other),
        }
    }
}

/// About four bytes for each token.
fn size(req: &Request) -> usize {
    let messages: usize = req
        .messages
        .iter()
        .map(|m| serde_json::to_string(m).map_or(0, |s| s.len()))
        .sum();
    (req.system.len() + messages) / 4
}

#[async_trait::async_trait]
impl Provider for Relay {
    fn name(&self) -> String {
        self.model.name()
    }

    fn hurry(&self) {
        lock(&self.active).hurry();
    }

    async fn reply(
        &self,
        req: Request,
        out: mpsc::Sender<Delta>,
        cancel: CancellationToken,
    ) -> Result<Reply> {
        purse::check(&self.settings, Some(&self.name))?;
        let mut tried: Vec<String> = vec![];
        let mut why = String::new();
        loop {
            let who = self.who(size(&req));
            let next = who.iter().find(|n| !tried.contains(n));
            let name = next.unwrap_or(&self.name).clone();
            let model = if name == self.name {
                self.model.clone()
            } else {
                match self.other(&name) {
                    Ok(model) => model,
                    // Its key is gone.
                    Err(_) => {
                        rest(&name, REST);
                        tried.push(name);
                        continue;
                    }
                }
            };
            *lock(&self.active) = model.clone();
            let before = std::mem::replace(&mut *lock(&self.last), name.clone());
            if before != name {
                let handed = Delta::Handed {
                    to: name.clone(),
                    reason: std::mem::take(&mut why),
                };
                let _ = out.send(handed).await;
            }
            tried.push(name.clone());
            let end = self
                .ask(&name, &model, req.clone(), &out, &cancel, &tried)
                .await;
            match end {
                End::Reply(reply) => {
                    if let Ok(reply) = &reply {
                        purse::pay(&self.settings, Some(&name), &reply.usage);
                    }
                    return reply;
                }
                End::Leave(reason, time) => {
                    rest(&name, time);
                    why = format!("{name}: {reason}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn some_errors_are_worth_another_model() {
        for yes in [
            "429: the limit is reached",
            "404: no endpoints",
            "402: no credit",
            "503: overloaded",
            "connection failed: refused",
        ] {
            assert!(leaves(yes).is_some(), "{yes}");
        }
        for no in ["400: bad request", "413: too large", "cancelled", ""] {
            assert!(leaves(no).is_none(), "{no}");
        }
    }
}
