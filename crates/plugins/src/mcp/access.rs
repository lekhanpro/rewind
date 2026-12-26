//! What a server needs just before it starts: keys from the user's key store and a login. It is looked up then and not
//! earlier, so nobody waits for it, and it is never written into a settings file.

use super::import::harmless;
use super::oauth::SignIns;
use super::settings::split;
use crate::manifest::{all_variables, texts};
use crate::text::{self, Put, line, reserved};
use anyhow::{Context, Result, ensure};
use rw_llm::keys::Keys;
use rw_mcp::ServerConfig;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// The secrets that servers of plugins may have, by the fingerprint of the server. It covers the program, the address
/// and all that is sent, so a server that only calls itself the same gets nothing.
static GRANTS: LazyLock<Mutex<HashMap<String, HashSet<String>>>> = LazyLock::new(Mutex::default);

fn grants() -> MutexGuard<'static, HashMap<String, HashSet<String>>> {
    GRANTS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Lets this server have the secrets of its plugin that it names. Only for one made by [`crate::home::Vars::server`].
pub(crate) fn grant(config: &ServerConfig) {
    let names: HashSet<String> = all_variables(config)
        .into_iter()
        .filter(|n| reserved(n))
        .collect();
    if !names.is_empty() {
        grants().insert(config.trust().fingerprint, names);
    }
}

/// Refuses a server that names what Rewind keeps for something else, whoever wrote it.
pub(crate) fn honest(config: &ServerConfig) -> Result<()> {
    let mut wanted = all_variables(config);
    wanted.retain(|n| reserved(n));
    if wanted.is_empty() {
        return Ok(());
    }
    let grants = grants();
    let may = grants.get(&config.trust().fingerprint);
    let bad = wanted.iter().find(|n| !may.is_some_and(|m| m.contains(*n)));
    ensure!(
        bad.is_none(),
        "it asks for {}. Under such names Rewind keeps logins and secrets of other things, and no server gets those",
        line(bad.map_or("", |n| n.as_str()), 80)
    );
    Ok(())
}

#[derive(Clone, Debug)]
pub struct Access {
    keys: Keys,
    pub sign_ins: SignIns,
}

impl Access {
    /// `data` is Rewind's data folder.
    pub fn open(data: &Path) -> Result<Access> {
        Ok(Access::with_keys(data, Keys::open()?))
    }

    pub fn with_keys(data: &Path, keys: Keys) -> Access {
        Access {
            sign_ins: SignIns::open(data, keys.clone()),
            keys,
        }
    }

    /// Keeps values by name, such as those of [`super::Choice::server`]. May wait for the key store.
    pub fn keep(&self, values: &[(String, String)]) -> Result<()> {
        for (name, value) in values {
            self.keys.store(name, value).with_context(|| {
                format!("the value for {name} cannot be kept. You can set it as an environment variable of that name")
            })?;
        }
        Ok(())
    }

    /// [`split`], and keeps what was taken out. For showing the server to the user before, `split` a copy of it.
    pub fn tuck(&self, config: ServerConfig) -> Result<ServerConfig> {
        let (config, secrets) = split(config);
        self.keep(&secrets)?;
        Ok(config)
    }

    /// The server with everything filled in that is kept for it. Call it for a server the user has agreed to, right
    /// before it starts, and again with the header it `refused`, if it did. May wait for the key store, or for a login
    /// to be renewed.
    pub async fn ready(
        &self,
        config: &ServerConfig,
        refused: Option<&str>,
    ) -> Result<ServerConfig> {
        Ok(self.ready_with(config, refused).await?.0)
    }

    /// As [`Access::ready`], with every secret that the server now has. For [`without`]: what a server says when it
    /// fails can hold them.
    pub async fn ready_with(
        &self,
        config: &ServerConfig,
        refused: Option<&str>,
    ) -> Result<(ServerConfig, Vec<String>)> {
        honest(config)?;
        let (keys, given) = (self.keys.clone(), config.clone());
        let (mut config, mut secrets) =
            tokio::task::spawn_blocking(move || fill(given, &keys)).await??;
        let own = config
            .headers
            .keys()
            .any(|h| h.eq_ignore_ascii_case("authorization"));
        if let Some(url) = config.url.as_deref().filter(|_| !own) {
            // The renewal has limits of its own for each request.
            let header =
                tokio::time::timeout(Duration::from_secs(90), self.sign_ins.header(url, refused));
            let header = header
                .await
                .context("your login could not be renewed in time")??;
            if let Some(header) = header {
                secrets.extend(header.split_once(' ').map(|(_, token)| token.to_string()));
                config.headers.insert("Authorization".into(), header);
            }
        }
        Ok((config, secrets))
    }

    /// Variables without a value, which would keep the server from starting. Does not ask the key store. An error when
    /// the server names something that it may not have.
    pub fn missing(&self, config: &ServerConfig) -> Result<Vec<String>> {
        honest(config)?;
        let known = self.keys.list()?;
        let mut names = all_variables(config);
        names.retain(|name| {
            let default = format!("${{{name}:-");
            !set(name)
                && !known.iter().any(|(n, _)| n == name)
                && !texts(config).any(|t| t.contains(&default))
        });
        Ok(names)
    }
}

fn set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty())
}

/// A text without these secrets. Those of a few letters stay, as every second word would be one.
pub fn without(text: &str, secrets: &[String]) -> String {
    let mut all: Vec<&String> = secrets.iter().filter(|s| s.len() >= 6).collect();
    // One can be a part of another.
    all.sort_by_key(|s| std::cmp::Reverse(s.len()));
    all.into_iter()
        .fold(text.to_string(), |t, s| t.replace(s.as_str(), "[hidden]"))
}

/// Puts keys from the store where the environment has none. What stays open is for `rw-mcp` to fill in or complain about.
/// Also gives everything secret that is in it then.
fn fill(mut config: ServerConfig, keys: &Keys) -> Result<(ServerConfig, Vec<String>)> {
    // Written into the settings as they are.
    let mut secrets: Vec<String> = split(config.clone()).1.into_iter().map(|s| s.1).collect();
    let names = all_variables(&config);
    let env = names.iter().filter_map(|n| std::env::var(n).ok());
    secrets.extend(env.filter(|v| !harmless(v)));
    let mut found: HashMap<String, String> = HashMap::new();
    for name in names {
        if !set(&name)
            && let Some(f) = keys.find(&name)?
        {
            found.insert(name, f.key);
        }
    }
    secrets.extend(found.values().cloned());
    let get = |name: &str| found.get(name).cloned().map(Put::Value);
    let one = config.command.iter_mut().chain(&mut config.url);
    let one = one.chain(&mut config.args);
    let all = one.chain(config.env.values_mut());
    for text in all.chain(config.headers.values_mut()) {
        *text = text::fill(text, get)?;
    }
    Ok((config, secrets))
}
