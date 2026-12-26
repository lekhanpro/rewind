//! From the name of a model to the server that has it: "mistral/devstral" to Mistral with the user's key, "chatgpt/..." to
//! the user's plan, "lmstudio/..." to a program on this machine, and a name from `[servers]` to that server.

use crate::{
    config::{self, Provider, Settings},
    setup,
};
use anyhow::{Context, Result, bail};
use rw_connect::{Connect, Program, State, catalogue::CHATGPT};
use rw_llm::{Config, Kind, keys};
use std::{
    collections::{BTreeMap, HashSet},
    sync::{Mutex, MutexGuard, PoisonError},
};
use toml_edit::{DocumentMut, Item};

/// What the user chose while this runs, which the settings from the start do not know.
#[derive(Default)]
struct Lately {
    servers: BTreeMap<String, Provider>,
    /// Names of models that do not go to the one server of `[provider]`.
    elsewhere: HashSet<String>,
}

static LATELY: Mutex<Option<Lately>> = Mutex::new(None);

fn lately() -> MutexGuard<'static, Option<Lately>> {
    LATELY.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether this model was chosen from another place than the server in `[provider]`.
pub fn elsewhere(model: &str) -> bool {
    let lately = lately();
    lately.as_ref().is_some_and(|l| l.elsewhere.contains(model))
}

/// From now on this name leads to `server`, or where names like it usually lead.
pub fn remember(model: &str, server: Option<(String, Provider)>) {
    let mut lately = lately();
    let lately = lately.get_or_insert_default();
    lately.elsewhere.insert(model.into());
    lately.servers.extend(server);
}

/// All servers that were added while this runs.
pub fn added() -> BTreeMap<String, Provider> {
    lately()
        .as_ref()
        .map_or(BTreeMap::new(), |l| l.servers.clone())
}

/// The server that was added under the name before this model while this runs.
pub fn lately_added(model: &str) -> Option<(String, Provider)> {
    let prefix = model.split_once('/')?.0;
    let lately = lately();
    let server = lately.as_ref()?.servers.get(prefix)?.clone();
    Some((prefix.into(), server))
}

/// Everything about accounts and keys. Reads nothing yet.
pub fn connect() -> Result<Connect> {
    #[cfg(debug_assertions)]
    if let Ok(port) = std::env::var("REWIND_TEST_OPENAI") {
        return fake(&port);
    }
    Connect::open()
}

/// For our own tests, and not in a release.
#[cfg(debug_assertions)]
fn fake(port: &str) -> Result<Connect> {
    let at = |path: &str| format!("http://127.0.0.1:{port}{path}");
    let dir = config::user_file()?;
    let dir = dir.parent().context("no folder")?.to_path_buf();
    let keys = keys::Keys::at(dir.join("keys.json"), None);
    Connect::at(
        dir,
        keys,
        rw_connect::Endpoints {
            issuer: at(""),
            authorize: at("/authorize"),
            token: at("/token"),
            jwks: at("/jwks"),
            discovery: at("/discovery"),
            api: at("/v1"),
            openrouter_page: at("/router/auth"),
            openrouter_exchange: at("/router/keys"),
        },
    )
}

/// Model servers that answer on this machine.
pub async fn local(connect: &Connect) -> Vec<rw_connect::LocalServer> {
    #[cfg(debug_assertions)]
    if let Ok(port) = std::env::var("REWIND_TEST_LOCAL") {
        let spots: Vec<_> = port
            .parse()
            .into_iter()
            .map(|p| (p, Program::Ollama))
            .collect();
        return connect.local_at(&spots).await;
    }
    connect.local().await
}

/// Programs on this machine: what goes before the names of their models, and where they usually are. Ollama is known to
/// `rw_llm` itself. The addresses are those that `rw_connect` looks at.
const LOCAL: [(Program, &str, &str); 7] = [
    (Program::Ollama, "ollama", "http://127.0.0.1:11434/v1"),
    (Program::LmStudio, "lmstudio", "http://127.0.0.1:1234/v1"),
    (Program::LlamaCpp, "llamacpp", "http://127.0.0.1:9931/v1"),
    (Program::Vllm, "vllm", "http://127.0.0.1:8000/v1"),
    (Program::Sglang, "sglang", "http://127.0.0.1:30000/v1"),
    (Program::Jan, "jan", "http://127.0.0.1:1337/v1"),
    (
        Program::DockerModelRunner,
        "docker",
        "http://127.0.0.1:12434/engines/v1",
    ),
];

/// What goes before the names of the models of a server that was found.
pub fn local_id(server: &rw_connect::LocalServer) -> String {
    match LOCAL.iter().find(|l| l.0 == server.program) {
        Some((_, id, _)) => (*id).into(),
        None => name_for(&server.base_url),
    }
}

/// A server without a key.
pub fn plain(base_url: &str) -> Provider {
    Provider {
        kind: config::Wire::OpenAi,
        base_url: base_url.into(),
        api_key_env: None,
        headers: BTreeMap::new(),
        max_output: 0,
    }
}

/// A short name for an address: "models" for https://models.example.com/v1, "port5000" for http://127.0.0.1:5000.
pub fn name_for(url: &str) -> String {
    let host = setup::host_of(url);
    let (host, port) = match host.rsplit_once(':') {
        Some((h, p)) if p.bytes().all(|b| b.is_ascii_digit()) => (h, p),
        _ => (host.as_str(), ""),
    };
    let first: String = host
        .split('.')
        .next()
        .unwrap_or_default()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    let first = first.to_lowercase();
    match first.as_str() {
        "" | "localhost" => format!("port{port}"),
        n if n.bytes().all(|b| b.is_ascii_digit()) => format!("port{port}"),
        // It must not hide a provider.
        n if rw_connect::provider(n).is_some() || LOCAL.iter().any(|l| l.1 == n) => {
            format!("my{n}")
        }
        n => n.into(),
    }
}

/// The server for `model`, where `rw_llm` alone would not find it. None leaves it to that.
pub fn find(settings: &Settings, model: &str) -> Result<Option<Config>> {
    let Some((prefix, rest)) = model.split_once('/').filter(|(_, rest)| !rest.is_empty()) else {
        return Ok(None);
    };
    let own = lately()
        .as_ref()
        .and_then(|l| l.servers.get(prefix).cloned());
    if let Some(server) = own.or_else(|| settings.user.servers.get(prefix).cloned()) {
        let mut only = settings.clone();
        only.user.provider = Some(server);
        return only.llm_from(Some(rest), keys::lookup).map(Some);
    }
    if prefix == CHATGPT {
        // Without the token, which `server` gets anew for each request.
        return Ok(Some(Config {
            kind: Kind::Responses,
            base_url: rw_connect::provider(CHATGPT)
                .context("no ChatGPT")?
                .base_url
                .into(),
            model: rest.into(),
            api_key: None,
            max_output: 0,
            headers: vec![],
        }));
    }
    let local = LOCAL
        .iter()
        .find(|l| l.1 == prefix && l.0 != Program::Ollama);
    if let Some((_, _, url)) = local {
        return Ok(Some(Config {
            kind: Kind::OpenAi,
            base_url: (*url).into(),
            model: rest.into(),
            api_key: None,
            max_output: 0,
            headers: vec![],
        }));
    }
    let Some(p) = rw_connect::provider(prefix).filter(|p| p.key.is_some()) else {
        return Ok(None);
    };
    if keys::variable(p.id).is_some() {
        return Ok(None);
    }
    let connect = connect()?;
    let status = connect.status()?;
    let state = status.iter().find(|s| s.provider.id == p.id);
    if state.is_none_or(|s| s.state == State::Off) {
        // Aggregators have names like "minimax/m2" themselves.
        return match rw_llm::from_env(Some(model)) {
            Ok(config) => Ok(Some(config)),
            Err(_) => bail!(
                "there is no key for {} yet. To add one: rewind connect {}",
                p.name,
                p.id
            ),
        };
    }
    connect.config(p.id, rest).map(Some)
}

/// The model of an account that somebody signed in to, by its name there.
pub fn on_plan(settings: &Settings, model: Option<&str>) -> Option<String> {
    let model = model.or(settings.user.model.as_deref())?;
    if settings.user.provider.is_some() && !elsewhere(model) {
        return None;
    }
    let (prefix, rest) = model.split_once('/')?;
    (prefix == CHATGPT && !rest.is_empty()).then(|| rest.into())
}

/// Writes down which model to use from now on, with its server if the name alone does not lead there.
pub fn keep(model: &str, server: Option<&(String, Provider)>, fits: bool) -> Result<()> {
    let file = config::user_file()?;
    let old = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => config::TEMPLATE.into(),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", file.display())),
    };
    let new = edited(&old, model, server, fits)
        .with_context(|| format!("problem in {}", file.display()))?;
    if new != old || !file.exists() {
        setup::replace(&file, &new)?;
    }
    Ok(())
}

/// The name for what was in `[provider]`, once it is one server among others.
const MINE: &str = "own";

fn edited(
    text: &str,
    model: &str,
    server: Option<&(String, Provider)>,
    fits: bool,
) -> Result<String> {
    // One server for everything would take all models to itself.
    let mut text = beside(text)?;
    text = setup::with(&text, "model", model)?;
    let mut doc = config::document(&text)?;
    // A level that the model does not have would stop the next start.
    if !fits && doc.contains_key("effort") {
        text = setup::with(&text, "effort", "")?;
        doc = config::document(&text)?;
    }
    let Some((name, server)) = server else {
        return Ok(text);
    };
    let mut table = toml_edit::Table::new();
    table["base_url"] = toml_edit::value(&server.base_url);
    if let Some(key) = &server.api_key_env {
        table["api_key_env"] = toml_edit::value(key);
    }
    if doc.get("servers").and_then(|s| s.get(name)).is_some() {
        doc["servers"][name] = Item::Table(table);
        return Ok(doc.to_string());
    }
    // At the end, so that the comments stay with what they are about.
    let mut servers = toml_edit::Table::new();
    servers.set_implicit(true);
    servers[name] = Item::Table(table);
    let mut new = DocumentMut::new();
    new["servers"] = Item::Table(servers);
    let all = format!("{}\n\n{}", text.trim_end(), new.to_string().trim_start());
    config::document(&all)?;
    Ok(all)
}

/// Makes the server in `[provider]` one among others, and leaves it where it is.
fn beside(text: &str) -> Result<String> {
    let mut doc = config::document(text)?;
    let Some(old) = doc.remove("provider") else {
        return Ok(text.into());
    };
    let moved = text
        .split_inclusive('\n')
        .map(|l| match l.strip_prefix("[provider") {
            Some(rest) if rest.starts_with([']', '.']) => format!("[servers.{MINE}{rest}"),
            _ => l.into(),
        });
    let moved: String = moved.collect();
    let good = |t: &str| {
        let doc = t.parse::<DocumentMut>().ok()?;
        doc.get("servers")?.get(MINE)?;
        (!doc.contains_key("provider")).then_some(())
    };
    if good(&moved).is_some() {
        return Ok(moved);
    }
    // Written in another way, such as provider = { ... }.
    doc["servers"][MINE] = old;
    Ok(doc.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{args::Common, config::Project};

    fn settings(text: &str) -> Settings {
        let user = toml::from_str(text).unwrap();
        Settings::merge(user, Project::default(), &Common::default()).unwrap()
    }

    #[test]
    fn names_lead_to_servers() {
        let s = settings(
            "[servers.work]\nbase_url = \"https://models.example.com/v1\"\nkind = \"anthropic\"",
        );
        let at = |name: &str| {
            let c = find(&s, name).unwrap()?;
            Some((c.base_url, c.model))
        };
        let some = |url: &str, model: &str| Some((url.to_string(), model.to_string()));
        assert_eq!(at("work/a/b"), some("https://models.example.com/v1", "a/b"));
        assert_eq!(at("lmstudio/q"), some("http://127.0.0.1:1234/v1", "q"));
        assert_eq!(at("chatgpt/g"), some("https://api.openai.com/v1", "g"));
        // Known to the model clients.
        for name in ["anthropic/x", "ollama/x", "x", "x/"] {
            assert_eq!(at(name), None, "{name}");
        }
        assert_eq!(on_plan(&s, Some("chatgpt/g")).as_deref(), Some("g"));
        assert_eq!(on_plan(&s, Some("openai/g")), None);
        // A gateway may call its models whatever it likes.
        let gate = settings("model = \"m\"\n[provider]\nbase_url = \"http://localhost:1/v1\"");
        assert_eq!(on_plan(&gate, Some("chatgpt/g")), None);
    }

    #[test]
    fn a_choice_made_now_wins_over_one_server_for_everything() {
        let s = settings("model = \"m\"\n[provider]\nbase_url = \"http://localhost:1/v1\"");
        let at = |name: &str| s.llm_named(Some(name)).unwrap().base_url;
        assert_eq!(at("nearby/tiny"), "http://localhost:1/v1");
        let server = plain("http://127.0.0.1:77/v1");
        remember("nearby/tiny", Some(("nearby".into(), server)));
        assert_eq!(at("nearby/tiny"), "http://127.0.0.1:77/v1");
        assert_eq!(at("m"), "http://localhost:1/v1");
    }

    #[test]
    fn short_names_for_addresses() {
        for (url, name) in [
            ("https://models.example.com/v1", "models"),
            ("http://localhost:5000/v1", "port5000"),
            ("http://192.168.1.4:8080/v1", "port8080"),
            ("https://mistral.example.com", "mymistral"),
        ] {
            assert_eq!(name_for(url), name);
        }
    }

    #[test]
    fn the_config_keeps_what_was_there() {
        let old = "# mine\nmodel = \"m\" # best\neffort = \"high\"\n[provider]\nbase_url = \"http://a/v1\"\n";
        let new = edited(old, "openrouter/x", None, false).unwrap();
        assert!(new.contains("# mine") && new.contains("# best"), "{new}");
        let s = settings(&new);
        assert_eq!(s.user.servers["own"].base_url, "http://a/v1");
        assert_eq!(s.user.model.as_deref(), Some("openrouter/x"));
        assert!(s.user.provider.is_none() && s.user.effort.is_none());

        let server = ("near".to_string(), plain("http://127.0.0.1:77/v1"));
        let new = edited(config::TEMPLATE, "near/x", Some(&server), true).unwrap();
        let s = settings(&new);
        assert_eq!(s.user.servers["near"], server.1);
        assert_eq!(s.user.model.as_deref(), Some("near/x"));
        assert!(new.starts_with("# Settings for Rewind"), "{new}");
        let again = ("near".to_string(), plain("http://127.0.0.1:78/v1"));
        let s = settings(&edited(&new, "near/y", Some(&again), true).unwrap());
        assert_eq!(
            (s.user.servers.len(), &s.user.servers["near"]),
            (1, &again.1)
        );

        let inline = "provider = { base_url = \"http://a/v1\" }\n";
        let s = settings(&edited(inline, "x/y", None, true).unwrap());
        assert_eq!(s.user.servers["own"].base_url, "http://a/v1");
    }
}
