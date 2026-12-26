//! Who worked in a session last, so that it goes on with them: `<session>/model.json`.

use crate::{
    accounts,
    config::{Settings, without_login},
    teams,
};
use rw_core::{Command, Event};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};
use tokio::sync::mpsc;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Last {
    /// As `--model` takes it.
    pub model: String,
    #[serde(default)]
    pub effort: Option<String>,
    /// Where requests went. None for guests and for the scripted model.
    #[serde(default)]
    pub server: Option<String>,
}

fn file(session: &Path) -> PathBuf {
    session.join("model.json")
}

fn server_of(settings: &Settings, model: &str) -> anyhow::Result<String> {
    let url = settings.llm_named(Some(model))?.base_url;
    Ok(without_login(&url).trim_end_matches('/').into())
}

impl Last {
    /// The model of these settings, if one was named.
    pub fn of(settings: &Settings) -> Option<Self> {
        let model = settings.user.model.clone()?;
        Some(Self::new(settings, model, settings.user.effort.clone()))
    }

    fn new(settings: &Settings, model: String, effort: Option<String>) -> Self {
        let bare = model.starts_with(teams::PREFIX) || settings.is_demo(Some(&model));
        let server = (!bare).then(|| server_of(settings, &model).ok()).flatten();
        Self {
            model,
            effort,
            server,
        }
    }

    pub fn read(session: &Path) -> Option<Self> {
        serde_json::from_slice(&fs::read(file(session)).ok()?).ok()
    }

    /// Only a convenience, so a failure is not worth a word.
    pub fn write(&self, session: &Path) {
        let (file, new) = (file(session), session.join("model.json.new"));
        let text = serde_json::to_vec(self).unwrap_or_default();
        let _ = fs::write(&new, text).and_then(|()| fs::rename(&new, file));
    }

    /// Puts this model into the settings, or says why the session has to go on with another one.
    pub fn go_on(self, settings: &mut Settings) -> Result<(), String> {
        let why = |what: &str| Err(format!("This session worked with {}, {what}.", self.model));
        if let Some(guest) = self.model.strip_prefix(teams::PREFIX) {
            if !teams::is_installed(&settings.user, guest) {
                return why("which is not installed any more");
            }
        } else if !settings.is_demo(Some(&self.model)) {
            let now = server_of(settings, &self.model);
            let same = matches!((&now, &self.server), (Ok(a), Some(b)) if a == b);
            let own = self.model.starts_with("local/")
                && settings.user.provider.is_none()
                && std::env::var_os("OPENAI_BASE_URL").is_none();
            match (&self.server, now) {
                _ if same => {}
                // The address was in a variable that is not set now.
                (Some(url), _) if own => {
                    let server = accounts::plain(url);
                    accounts::remember(&self.model, Some(("local".into(), server)));
                }
                (Some(url), Ok(now)) => {
                    return why(&format!("at {url}. That name leads to {now} now"));
                }
                (_, Err(_)) => return why("which is not set up any more"),
                (None, Ok(_)) => return why("and nothing says where that is"),
            }
        }
        settings.user.model = Some(self.model);
        settings.user.effort = self.effort;
        Ok(())
    }
}

/// What went wrong, so that it can still be looked up when the window is closed.
fn write_down(session: &Path, text: &str) {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    const MOST: u64 = 1 << 20;
    let file = session.join("errors.log");
    if fs::metadata(&file).is_ok_and(|m| m.len() > MOST) {
        return;
    }
    let log = fs::File::options()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(file);
    if let Ok(mut log) = log {
        let now = httpdate::fmt_http_date(std::time::SystemTime::now());
        let _ = writeln!(log, "{now}  {}", text.replace('\n', "\n    "));
    }
}

type Pipes = (mpsc::Sender<Command>, mpsc::Receiver<Event>);

/// Sits between the engine and whoever uses it, and writes down each change of the model.
pub fn note(settings: Settings, last: Option<Last>, session: PathBuf, engine: Pipes) -> Pipes {
    let (to_engine, mut from_engine) = engine;
    let (commands, mut asked) = mpsc::channel(64);
    let (events, out) = mpsc::channel(64);
    let mut now = last;
    let wanted: Arc<Mutex<Vec<Option<String>>>> = Arc::default();
    let list = wanted.clone();
    tokio::spawn(async move {
        while let Some(command) = asked.recv().await {
            if let Command::SetModel { model, .. } = &command {
                if let Some(name) = model {
                    // Whoever chooses it wants it asked, whatever it said before.
                    crate::relay::wake(name);
                }
                let mut list = list.lock().unwrap_or_else(PoisonError::into_inner);
                list.push(model.clone());
            }
            if to_engine.send(command).await.is_err() {
                break;
            }
        }
    });
    tokio::spawn(async move {
        while let Some(event) = from_engine.recv().await {
            if let Event::ModelChanged { model, effort } = &event {
                let list =
                    std::mem::take(&mut *wanted.lock().unwrap_or_else(PoisonError::into_inner));
                // One that could not be had is in the list too, and no event came for it.
                let named = list.into_iter().rev().flatten().find(|m| is(m, model));
                let name = named.or_else(|| now.as_ref().map(|l| l.model.clone()));
                if let Some(name) = name {
                    let last = Last::new(&settings, name, effort.clone());
                    last.write(&session);
                    now = Some(last);
                }
            }
            if let Event::Error { text, .. } = &event {
                write_down(&session, text);
            }
            if events.send(event).await.is_err() {
                break;
            }
        }
    });
    (commands, out)
}

/// Whether the engine shows the model asked for by `name` as `shown`, which has no provider in it.
fn is(name: &str, shown: &str) -> bool {
    name.starts_with(teams::PREFIX) || name == shown || name.ends_with(&format!("/{shown}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{args::Common, config::Project};

    fn settings(text: &str) -> Settings {
        let user = toml::from_str(text).unwrap();
        Settings::merge(user, Project::default(), &Common::default()).unwrap()
    }
    const ONE: &str = "model = \"a\"\n[provider]\nbase_url = \"http://127.0.0.1:1/v1\"\n";

    #[test]
    fn a_session_goes_on_with_its_model_where_that_still_is() {
        let mut one = settings(ONE);
        let last = Last {
            model: "b".into(),
            effort: Some("high".into()),
            server: Some("http://127.0.0.1:1/v1".into()),
        };
        last.clone().go_on(&mut one).unwrap();
        assert_eq!(one.user.model.as_deref(), Some("b"));
        assert_eq!(Last::of(&one), Some(last.clone()));

        // The user has another server now, which may not even have it.
        let mut two = settings(&ONE.replace(":1/", ":2/"));
        let e = last.clone().go_on(&mut two).unwrap_err();
        assert!(
            e.contains("127.0.0.1:1") && e.contains("127.0.0.1:2"),
            "{e}"
        );
        assert_eq!(two.user.model.as_deref(), Some("a"));

        let guest = Last {
            model: "guest:nobody".into(),
            ..Last::default()
        };
        assert!(guest.go_on(&mut two).is_err());
    }

    #[test]
    fn it_is_kept_beside_the_session() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Last::read(dir.path()), None);
        let last = Last::of(&settings(ONE)).unwrap();
        last.write(dir.path());
        assert_eq!(Last::read(dir.path()), Some(last));
        fs::write(file(dir.path()), "{").unwrap();
        assert_eq!(Last::read(dir.path()), None);
    }

    #[tokio::test]
    async fn a_change_is_noted_once_the_engine_agrees() {
        let dir = tempfile::tempdir().unwrap();
        let (to_engine, mut engine) = mpsc::channel(8);
        let (engine_says, from_engine) = mpsc::channel(8);
        let pipes = (to_engine, from_engine);
        let (commands, mut events) = note(settings(ONE), None, dir.path().into(), pipes);
        let set = |model: Option<&str>| Command::SetModel {
            model: model.map(Into::into),
            effort: None,
        };
        let changed = |model: &str, effort: Option<&str>| Event::ModelChanged {
            model: model.into(),
            effort: effort.map(Into::into),
        };
        for model in ["org/good", "nowhere"] {
            commands.send(set(Some(model))).await.unwrap();
            engine.recv().await.unwrap();
        }
        engine_says.send(changed("good", None)).await.unwrap();
        events.recv().await.unwrap();
        assert_eq!(Last::read(dir.path()).unwrap().model, "org/good");
        commands.send(set(None)).await.unwrap();
        engine.recv().await.unwrap();
        engine_says
            .send(changed("good", Some("low")))
            .await
            .unwrap();
        events.recv().await.unwrap();
        let last = Last::read(dir.path()).unwrap();
        assert_eq!(
            (last.model.as_str(), last.effort.as_deref()),
            ("org/good", Some("low"))
        );
        // The end goes through in both directions.
        drop(commands);
        assert!(engine.recv().await.is_none());
        drop(engine_says);
        assert!(events.recv().await.is_none());
    }
}
