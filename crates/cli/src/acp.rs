//! `rewind acp`: sessions for an editor. Standard output belongs to the protocol, so nothing here may print to it.

use crate::{
    Job,
    args::Common,
    config::{Settings, data_dir},
    interface, mcp, models,
    place::{self, Store},
    run, runtime, setup, shelf, signals,
};
use anyhow::{Result, ensure};
use async_trait::async_trait;
use rw_acp::{Ask, Host, Known, Model, Opened};
use rw_core::{CancellationToken, Event};
use rw_llm::scripted::Pace;
use std::{
    ffi::OsStr,
    fs,
    io::IsTerminal,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::mpsc;

/// How many earlier sessions an editor can choose from.
const SESSIONS: usize = 200;
/// How long MCP servers get before the first prompt is taken without them.
const SERVERS: Duration = Duration::from_secs(5);

pub fn acp(common: &Common) -> Result<u8> {
    setup(if common.project.is_some() {
        Err(anyhow::anyhow!(
            "the editor says which folder to work on, so --project does not go with this"
        ))
    } else {
        Ok(())
    })?;
    if std::io::stdin().is_terminal() {
        eprintln!(
            "This is for editors, which start it by themselves. docs/editors.md says how to set yours up. Ctrl-C ends it."
        );
    }
    let rt = runtime()?;
    let common = common.clone();
    let done = rt.block_on(async {
        let stop = CancellationToken::new();
        let on_signal = stop.clone();
        let mut signals = signals()?;
        tokio::spawn(async move {
            signals.recv().await;
            on_signal.cancel();
            signals.recv().await;
            std::process::exit(run::INTERRUPTED.into());
        });
        let host = Arc::new(Desk { common });
        rw_acp::serve(host, tokio::io::stdin(), tokio::io::stdout(), stop).await
    });
    // A read of standard input may still wait, and would do so for ever.
    rt.shutdown_timeout(Duration::from_secs(2));
    done.map(|()| run::OK)
}

struct Desk {
    common: Common,
}

/// The number of a session is unique only within its project. A number has no dot in it, but the name of a folder can.
fn full_id(store: &Store, id: &str) -> Option<String> {
    let project = store.sessions.parent()?.file_name()?.to_str()?;
    Some(format!("{project}.{id}"))
}

/// The number of the session if it is one of this project.
fn own_id<'a>(store: &Store, full: &'a str) -> Option<&'a str> {
    let (_, id) = full.rsplit_once('.')?;
    (full_id(store, id)? == full && store.steps(id).is_ok()).then_some(id)
}

impl Desk {
    /// Everything that takes a moment and is not asynchronous.
    fn prepare(common: &Common, ask: &Ask) -> Result<Option<(Job, Vec<String>)>> {
        let project = place::project(Some(&ask.project))?;
        let store = Store::of(&project)?;
        let earlier = match &ask.session {
            Some(full) => match own_id(&store, full) {
                Some(id) => Some(id.to_string()),
                None => return Ok(None),
            },
            None => None,
        };
        if let Some(id) = &earlier {
            ensure!(
                !store.is_open(id),
                "This session is open in another Rewind, in a terminal or an editor. Close it there first."
            );
        }
        let mut news = vec![];
        for id in store.with_applies()? {
            if Some(&id) != earlier.as_ref() && !store.all_applies_ended(&id) && !store.is_open(&id)
            {
                news.push(format!(
                    "An apply in session {id} was cut off halfway, so your folder may hold a mix of old and new files. \
                     To put the old ones back, run this there in a terminal: rewind restore"
                ));
            }
        }
        let places = mcp::places(&project)?;
        let own = Some(places.clone());
        store.sweep();
        let mut job = Job::new(&store, project, common, Pace::Natural, own, earlier)?;
        news.append(&mut job.news);
        let (servers, left_out) = mcp::sort(&job.settings, &places);
        for name in left_out {
            news.push(format!(
                "The MCP server {name} was left out, because you have not agreed to it yet. Do so in a terminal with: \
                 rewind mcp"
            ));
        }
        job.servers = servers;
        let active = shelf::activate(&places);
        news.extend(active.warnings);
        job.plugged = active.servers;
        for server in &ask.servers {
            // Two of the same name would have tools of the same name.
            if job.servers.iter().all(|s| s.name != server.name) {
                job.servers.push(server.clone());
            }
        }
        if let Err(e) = job.open_files() {
            interface::forget_empty(job);
            return Err(e);
        }
        Ok(Some((job, news)))
    }
}

#[async_trait]
impl Host for Desk {
    async fn open(&self, ask: Ask) -> Result<Option<Opened>> {
        let common = self.common.clone();
        let (ask, prepared) = tokio::task::spawn_blocking(move || {
            let prepared = Desk::prepare(&common, &ask);
            (ask, prepared)
        })
        .await?;
        let Some((mut job, news)) = prepared? else {
            return Ok(None);
        };
        let servers = job.start_servers();
        if let Some(s) = &servers {
            let _ = tokio::time::timeout(SERVERS, s.settled()).await;
        }
        let end = |servers: Option<Arc<mcp::Servers>>| async move {
            if let Some(s) = servers {
                s.shutdown().await;
            }
        };
        let (commands, events) = match job.engine(servers.clone(), true, Some(&ask)) {
            Ok(both) => both,
            Err(e) => {
                end(servers).await;
                interface::forget_empty(job);
                return Err(e);
            }
        };
        let store = Store::of(&job.project)?;
        Ok(Some(Opened {
            id: full_id(&store, &job.session.id).unwrap_or_else(|| job.session.id.clone()),
            commands,
            events: with_news(events, news),
            model: models::in_use(&job.settings).unwrap_or_else(|| job.model.name()),
            effort: job.settings.user.effort.clone(),
            after: Box::pin(async move {
                end(servers).await;
                interface::forget_empty(job);
            }),
        }))
    }

    async fn sessions(&self, project: Option<&Path>) -> Result<Vec<Known>> {
        let project = project.map(Path::to_path_buf);
        tokio::task::spawn_blocking(move || sessions(&data_dir()?, project.as_deref())).await?
    }

    async fn models(&self, project: &Path) -> Result<Vec<Model>> {
        let settings = Settings::load(project, &self.common)?;
        if settings.is_demo(None) {
            return Ok(vec![]);
        }
        let list = models::list(&settings).await?;
        let all = list.iter().map(|(provider, m)| {
            let shown = interface::choice(provider, m);
            Model {
                id: shown.id,
                about: shown.about,
                efforts: m.efforts.clone(),
            }
        });
        Ok(all.collect())
    }
}

/// Puts what the user should know at the start behind the first event.
fn with_news(mut events: mpsc::Receiver<Event>, news: Vec<String>) -> mpsc::Receiver<Event> {
    if news.is_empty() {
        return events;
    }
    let (tx, rx) = mpsc::channel(256);
    tokio::spawn(async move {
        let first = events.recv().await;
        let news = news.into_iter().map(|text| Event::Notice {
            title: "Before you start".into(),
            text,
        });
        for event in first.into_iter().chain(news) {
            let _ = tx.send(event).await;
        }
        while let Some(event) = events.recv().await {
            // Goes on without a reader, so that the engine can always finish.
            let _ = tx.send(event).await;
        }
    });
    rx
}

/// The newest sessions of one project, or of all.
fn sessions(data: &Path, project: Option<&Path>) -> Result<Vec<Known>> {
    let mut stores = vec![];
    match project {
        Some(project) => stores.push((project.to_path_buf(), Store::at(data, project))),
        None => {
            let projects = fs::read_dir(data.join("projects"));
            for dir in projects.into_iter().flatten().flatten() {
                if let Ok(path) = fs::read(dir.path().join("path")) {
                    let project = PathBuf::from(OsStr::from_bytes(&path));
                    let sessions = dir.path().join("sessions");
                    stores.push((project, Store { sessions }));
                }
            }
        }
    }
    let mut all: Vec<(SystemTime, String, usize)> = vec![];
    for (n, (_, store)) in stores.iter().enumerate() {
        let list = store.list().unwrap_or_default();
        all.extend(list.into_iter().map(|(id, at)| (at, id, n)));
    }
    all.sort_by(|a, b| b.cmp(a));
    let known = all.into_iter().filter_map(|(at, id, n)| {
        let (project, store) = &stores[n];
        let title = store.look(&id).ok()?.title;
        Some(Known {
            id: full_id(store, &id)?,
            project: project.clone(),
            // Without a name nothing was said in it.
            title: Some(title).filter(|t| !t.is_empty())?,
            at: at
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
        })
    });
    Ok(known.take(SESSIONS).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_of_sessions_say_which_project() {
        let data = tempfile::tempdir().unwrap();
        let (a, b) = (Path::new("/x/my.app"), Path::new("/y/my.app"));
        let store = Store::at(data.path(), a);
        let session = store.create(a).unwrap();
        let full = full_id(&store, &session.id).unwrap();
        assert_eq!(own_id(&store, &full), None, "nothing is in it yet");
        let step = |id: u32, kind: &str, text: &str| {
            let messages = serde_json::json!([{"role": "user", "text": text}]);
            let parent = id.checked_sub(1);
            serde_json::json!({
                "id": id, "parent": parent, "run": 1, "kind": kind, "title": text, "messages": messages, "layer": null,
                "changes": [], "usage": {"input": 0, "output": 0, "cached": 0}, "at": 0, "took_ms": 0,
            })
            .to_string()
                + "\n"
        };
        fs::write(session.steps(), step(0, "root", "")).unwrap();
        assert_eq!(own_id(&store, &full), Some(session.id.as_str()));
        assert_eq!(own_id(&Store::at(data.path(), b), &full), None);
        for bad in ["", ".", "x", "my.app.x", &format!("{full}x"), &session.id] {
            assert_eq!(own_id(&store, bad), None, "{bad}");
        }

        assert_eq!(sessions(data.path(), None).unwrap(), []);
        let text = step(0, "root", "") + &step(1, "user", "please fix the parser");
        fs::write(session.steps(), text).unwrap();
        let all = sessions(data.path(), None).unwrap();
        assert_eq!((all.len(), &all[0].id), (1, &full));
        assert_eq!(
            (all[0].project.as_path(), all[0].title.as_str()),
            (a, "Fix the parser")
        );
        assert_eq!(sessions(data.path(), Some(a)).unwrap(), all);
        assert_eq!(sessions(data.path(), Some(b)).unwrap(), []);
    }
}
