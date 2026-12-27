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
/// How often one may refuse the same request.
const TRIES: u8 = 2;
/// Nobody is asked more often than this after a refusal.
const SHORTEST: Duration = Duration::from_secs(5);
/// How long one is left alone that failed without saying for how long.
const REST: Duration = Duration::from_secs(15 * 60);
/// The same after something that may be over soon, such as an overloaded server.
const NAP: Duration = Duration::from_secs(60);

/// Whom to ask, in this order, by names as `--model` takes them. One list for everything that runs in this program.
static LIST: Mutex<Vec<String>> = Mutex::new(vec![]);
/// For those who wait right now.
static CHANGED: tokio::sync::Notify = tokio::sync::Notify::const_new();
/// Who needs a rest, and until when.
static RESTING: Mutex<Option<HashMap<String, Rest>>> = Mutex::new(None);

#[derive(Clone)]
struct Rest {
    until: Instant,
    /// The server said when it goes on. Else this is only a guess, and nobody waits for it.
    known: bool,
    why: String,
}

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
fn rests(name: &str) -> Option<Rest> {
    let rest = lock(&RESTING).as_ref()?.get(name)?.clone();
    Some(rest).filter(|r| r.until > Instant::now())
}

fn rest(name: &str, time: Duration, known: bool, why: String) {
    // Limits for a day are looked at again after a while, in case somebody paid.
    let until = Instant::now() + time.clamp(SHORTEST, Duration::from_secs(3600));
    let rest = Rest { until, known, why };
    lock(&RESTING)
        .get_or_insert_default()
        .insert(name.into(), rest);
    CHANGED.notify_waiters();
}

/// It is asked again at once: the user has chosen it, or given a key to its provider.
pub fn wake(name: &str) {
    if let Some(all) = &mut *lock(&RESTING) {
        all.retain(|n, _| n != name && n.split('/').next() != Some(name));
    }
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
}

enum End {
    Reply(Result<Reply>),
    /// Nothing was said yet, and it is busy for this long.
    Busy(String, Duration),
    /// Nothing was said, and it will not be soon.
    Refused(anyhow::Error, Duration),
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
                name,
                model,
            })
        }
        name => purse::meter(settings, name.as_deref(), model),
    }
}

impl Relay {
    fn other(&self, name: &str) -> Result<Arc<dyn Provider>> {
        own_company(&self.settings, name)?;
        // The effort is in the words of another provider.
        self.settings.server_for(Some(name))?.provider(None, None)
    }

    /// Whom to ask now, `but` this one. When all of them rest, the one that is ready first, if that is known.
    fn next(
        &self,
        tokens: usize,
        failed: &HashMap<String, u8>,
        but: Option<&str>,
    ) -> Option<String> {
        let list = list();
        if list.is_empty() {
            let free = !failed.contains_key(&self.name) && but != Some(self.name.as_str());
            return free.then(|| self.name.clone());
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
        all.retain(|n| failed.get(n).is_none_or(|n| *n < TRIES) && but != Some(n.as_str()));
        if let Some(awake) = all.iter().find(|n| rests(n).is_none()) {
            return Some(awake.clone());
        }
        let ready = |n: &String| rests(n).filter(|r| r.known).map(|r| r.until);
        let soon = all.into_iter().filter_map(|n| Some((ready(&n)?, n)));
        soon.min_by_key(|(until, _)| *until).map(|(_, n)| n)
    }

    async fn ask(
        &self,
        name: &str,
        model: &Arc<dyn Provider>,
        req: Request,
        out: &mpsc::Sender<Delta>,
        cancel: &CancellationToken,
        failed: &HashMap<String, u8>,
    ) -> End {
        let tokens = size(&req);
        // Looked at anew each time: the user may name somebody while this one waits, and the rest of another ends.
        let better = || {
            self.next(tokens, failed, Some(name))
                .is_some_and(|n| rests(&n).is_none())
        };
        let own = cancel.child_token();
        let (tx, mut rx) = mpsc::channel(64);
        let reply = model.reply(req, tx, own.clone());
        tokio::pin!(reply);
        // Why it waits, and until when.
        let mut waits: Option<(String, Instant)> = None;
        let mut look = tokio::time::interval(Duration::from_secs(1));
        let (mut said, mut waited) = (false, 0);
        let left = |until: Instant| until.saturating_duration_since(Instant::now());
        let result = loop {
            tokio::select! {
                biased;
                Some(delta) = rx.recv() => {
                    if let Delta::Wait { seconds, reason } = &delta {
                        waited += seconds;
                        if !said && waited >= PATIENCE && better() {
                            own.cancel();
                            return End::Busy(reason.clone(), Duration::from_secs(*seconds));
                        }
                        waits = Some((reason.clone(), Instant::now() + Duration::from_secs(*seconds)));
                    } else {
                        (said, waits) = (true, None);
                    }
                    let _ = out.send(delta).await;
                }
                _ = look.tick(), if waits.is_some() && !said => {
                    // Not for the last seconds of a wait.
                    if let Some((why, until)) = waits.take_if(|w| left(w.1).as_secs() >= PATIENCE / 2 && better()) {
                        own.cancel();
                        return End::Busy(why, left(until));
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
            Err(e) if !said && !cancel.is_cancelled() => {
                // What the chosen model says about the request itself is for the user. Of another one it only says that it does not
                // suit.
                let time = leaves(&format!("{e:#}")).or((name != self.name).then_some(REST));
                match time {
                    Some(time) => End::Refused(e, time),
                    None => End::Reply(Err(e)),
                }
            }
            other => End::Reply(other),
        }
    }
}

/// An error where a name such as `anthropic/x` would lead to another company, as there is no key for the one that it names. Such names are
/// for whoever chooses a model and sees where it leads; here the conversation would go there without anybody looking.
pub fn own_company(settings: &Settings, name: &str) -> Result<()> {
    if crate::accounts::on_plan(settings, Some(name)).is_some() {
        return Ok(());
    }
    let Some((provider, bare)) = name.split_once('/') else {
        return Ok(());
    };
    let known = rw_connect::catalogue::provider(provider);
    if let Some(known) = known
        && settings.llm_named(Some(name))?.model != bare
    {
        anyhow::bail!(
            "there is no key for {0} yet. /connect adds one. If {name} should come from OpenRouter, write openrouter/{name}",
            known.name
        );
    }
    Ok(())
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
        let tokens = size(&req);
        let mut failed: HashMap<String, u8> = HashMap::new();
        // What the chosen model said is what the user has to know in the end.
        let mut error: Option<anyhow::Error> = None;
        // A new reply may begin with another one, as the chosen model still rests.
        let mut why = rests(&self.name).map_or(String::new(), |r| r.why);
        loop {
            let Some(name) = self.next(tokens, &failed, None) else {
                return Err(error.unwrap_or_else(|| {
                    let why = rests(&self.name).map(|r| r.why).unwrap_or_default();
                    anyhow::anyhow!("no model can answer now: {why}")
                }));
            };
            let model = if name == self.name {
                self.model.clone()
            } else {
                match self.other(&name) {
                    Ok(model) => model,
                    Err(e) => {
                        rest(&name, REST, false, format!("{name}: {e:#}"));
                        failed.insert(name, TRIES);
                        continue;
                    }
                }
            };
            *lock(&self.active) = model.clone();
            // Said each time, as many runs share this. Each of them knows what it has told already.
            let handed = Delta::Handed {
                reason: match name == self.name {
                    true => String::new(),
                    false => std::mem::take(&mut why),
                },
                to: name.clone(),
            };
            let _ = out.send(handed).await;
            let end = self
                .ask(&name, &model, req.clone(), &out, &cancel, &failed)
                .await;
            match end {
                End::Reply(reply) => {
                    if let Ok(reply) = &reply {
                        purse::pay(&self.settings, Some(&name), &reply.usage);
                    }
                    return reply;
                }
                End::Busy(reason, time) => {
                    why = format!("{name}: {reason}");
                    rest(&name, time, true, why.clone());
                }
                End::Refused(e, time) => {
                    why = format!("{name}: {e:#}");
                    rest(&name, time, false, why.clone());
                    *failed.entry(name.clone()).or_default() += 1;
                    if error.is_none() || name == self.name {
                        error = Some(e);
                    }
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
