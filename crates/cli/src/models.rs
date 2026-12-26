//! The models of the user's providers: making one, what is known about it, and the list to choose from.

use crate::{config::Settings, interface::chats, relay};
use anyhow::{Result, anyhow, bail, ensure};
use rw_core::{CancellationToken, Delta, Provider, Reply, Request};
use rw_engine::{Models, Sees};
use rw_llm::ModelInfo;
use rw_llm::scripted::{self, Pace};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex, PoisonError},
};
use tokio::sync::mpsc;

pub const NO_MODEL: &str = "no model";

/// Stands where no model can be had, so that a session can still be looked at.
pub struct NoModel(pub String);

#[async_trait::async_trait]
impl Provider for NoModel {
    fn name(&self) -> String {
        NO_MODEL.into()
    }

    async fn reply(
        &self,
        _: Request,
        _: mpsc::Sender<Delta>,
        _: CancellationToken,
    ) -> Result<Reply> {
        bail!("{}", self.0)
    }
}

/// Who works for helpers. One answer for everything that runs in this program, as the user can change it any time.
static HELPER: Mutex<Option<String>> = Mutex::new(None);

pub fn helper() -> Option<String> {
    HELPER
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// Nobody in particular when it is empty.
pub fn set_helper(name: Option<&str>) {
    let name = name.map(str::trim).filter(|n| !n.is_empty());
    *HELPER.lock().unwrap_or_else(PoisonError::into_inner) = name.map(Into::into);
}

/// Other models for the same settings.
pub struct Catalog(pub Settings);

impl Catalog {
    /// What is known without asking anyone. None for the demo, or when the name leads nowhere.
    pub fn info(&self, model: Option<&str>) -> Option<rw_llm::ModelInfo> {
        let real = !self.0.is_demo(model);
        let config = real.then(|| self.0.llm_named(model).ok())??;
        let mut info = rw_llm::model_info(&config);
        if crate::accounts::on_plan(&self.0, model).is_some() {
            // The plan pays.
            info.price = None;
        }
        Some(info)
    }
}

#[async_trait::async_trait]
impl Models for Catalog {
    fn connect(&self, model: Option<&str>, effort: Option<&str>) -> Result<Arc<dyn Provider>> {
        if self.0.is_demo(model) {
            ensure!(effort.is_none(), "the demo model has no effort levels");
            return Ok(scripted::demo_at(Pace::Natural));
        }
        if let Some(name) = model.filter(|m| helper().as_deref() == Some(*m)) {
            relay::own_company(&self.0, name)?;
        }
        let server = self.0.server_for(model)?;
        Ok(relay::wrap(&self.0, model, server.provider(None, effort)?))
    }

    /// In the demo nobody else is asked.
    fn helper(&self) -> Option<String> {
        helper().filter(|_| !self.0.is_demo(None))
    }

    /// The configured limit, or one that leaves room for the reply in a model known to be small.
    fn context_tokens(&self, model: Option<&str>) -> Option<usize> {
        const USUAL: usize = 150_000;
        let user = &self.0.user;
        if user.context_tokens.is_some() {
            return user.context_tokens;
        }
        let info = self.info(model)?;
        let size = info.max_input.or(info.context)?;
        Some(USUAL.min(size as usize / 4 * 3))
    }

    fn sees(&self, model: Option<&str>) -> Sees {
        self.info(model).map_or(Sees::default(), |i| Sees {
            pictures: i.pictures,
            pdfs: i.pdfs,
        })
    }

    async fn inspect(&self, model: Option<&str>) -> Vec<String> {
        if self.0.is_demo(model) {
            return vec![];
        }
        let server = self.0.server_for(model);
        let Ok(server) = server else { return vec![] };
        let (_, mut warnings) = server.inspect(None).await;
        // A server without a list may still work, and one that is not there says so soon enough.
        warnings.retain(|w| !w.starts_with(rw_llm::NO_LIST));
        let name = model.or(self.0.user.model.as_deref()).unwrap_or_default();
        // Some lists leave out what the provider's own documentation names.
        if let Some((provider, bare)) = name.split_once('/')
            && documented(provider, bare)
        {
            warnings.retain(|w| !w.starts_with("The server does not list"));
        }
        if let Some(bare) = name.strip_prefix("local/")
            && self.0.user.provider.is_some()
            && !warnings.is_empty()
        {
            warnings.push(format!(
                "Your config sends everything to one server, with the name of the model as it is. So leave out local/ and write: {bare}"
            ));
        }
        warnings
    }
}

fn documented(provider: &str, model: &str) -> bool {
    use rw_connect::catalogue::FreeModels;
    let free = rw_connect::catalogue::provider(provider).and_then(|p| p.free.as_ref());
    let named =
        free.is_some_and(|f| matches!(f.models, FreeModels::Named(all) if all.contains(&model)));
    named || (provider, model) == ("openrouter", "openrouter/free")
}

/// The providers that a model name can begin with. Those of `rewind setup`, and a server of one's own.
const PROVIDERS: [&str; 7] = [
    "anthropic",
    "openai",
    "openrouter",
    "deepseek",
    "gemini",
    "groq",
    "local",
];

/// Every server that is set up, with what goes before the names of its models.
fn servers(settings: &Settings) -> Vec<(String, rw_llm::Config)> {
    if settings.user.provider.is_some() {
        return settings
            .llm()
            .ok()
            .map(|c| (String::new(), c))
            .into_iter()
            .collect();
    }
    // The one in use may be on this machine, where no key tells of it.
    let current = settings
        .user
        .model
        .as_deref()
        .and_then(|m| m.split_once('/'));
    let names = PROVIDERS
        .into_iter()
        .filter(|p| *p != "local" || std::env::var_os("OPENAI_BASE_URL").is_some());
    let mut seen = HashSet::new();
    names
        .chain(current.map(|c| c.0))
        .filter_map(|p| {
            Some((
                p.to_string(),
                settings.llm_named(Some(&format!("{p}/x"))).ok()?,
            ))
        })
        // A provider without a key falls back to another one, and is then that one.
        .filter(|(_, c)| c.model == "x" && seen.insert(c.base_url.clone()))
        .collect()
}

/// All models that can chat, with the provider that goes before their names. An error when no server answered.
pub async fn list(settings: &Settings) -> Result<Vec<(String, ModelInfo)>> {
    let asked: Vec<_> = servers(settings)
        .into_iter()
        .map(|(name, c)| {
            (
                name,
                tokio::spawn(async move { rw_llm::list_models(&c).await }),
            )
        })
        .collect();
    let (mut out, mut wrong) = (vec![], None);
    for (name, list) in asked {
        match list.await {
            Ok(Ok(list)) => out.extend(
                list.into_iter()
                    .filter(|m| chats(&m.id))
                    .map(|m| (name.clone(), m)),
            ),
            Ok(Err(e)) => drop(wrong.get_or_insert(e)),
            Err(e) => drop(wrong.get_or_insert(anyhow!(e))),
        }
    }
    if settings.user.provider.is_none() {
        // Those that only `rw_connect` knows. Whoever cannot be asked now is left out.
        let hub = crate::hub::Hub::new(settings.clone())?;
        let status = hub.connect().status()?;
        let ready = status.iter().filter(|s| s.state.ready());
        let more = ready.filter(|s| rw_llm::keys::variable(s.provider.id).is_none());
        let connect = hub.connect();
        let lists = more.map(|s| async { connect.models(s.provider.id).await.unwrap_or_default() });
        for m in futures::future::join_all(lists).await.into_iter().flatten() {
            if chats(&m.info.id) {
                out.push((m.provider.into(), m.info));
            }
        }
    }
    match wrong {
        Some(e) if out.is_empty() => Err(e),
        _ => Ok(out),
    }
}

/// The name of the model in use as the list has it, so that it is not there twice.
pub fn in_use(settings: &Settings) -> Option<String> {
    let named = settings.user.model.clone();
    let known = |m: &String| crate::accounts::find(settings, m).is_ok_and(|c| c.is_some());
    if settings.is_demo(None)
        || settings.user.provider.is_some()
        || named.as_ref().is_some_and(known)
    {
        return named;
    }
    let config = settings.llm().ok()?;
    let server = servers(settings)
        .into_iter()
        .find(|(_, c)| c.base_url == config.base_url);
    Some(match server {
        Some((provider, _)) => format!("{provider}/{}", config.model),
        None => named.unwrap_or(config.model),
    })
}
