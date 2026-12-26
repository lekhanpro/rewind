//! Which service searches the web for the agent: one that the user has a key for, or their own SearXNG.

use crate::{config::Search, setup::tilde};
use anyhow::{Result, anyhow, ensure};
use rw_engine::{SEARCH_SERVICES, SearchService, WebSearch};
use rw_llm::keys::Keys;

const OFF: &str = "off";

/// Whether the settings make sense, without looking for keys.
pub fn check(search: &Search) -> Result<()> {
    if let Some(name) = search.service.as_deref().filter(|n| *n != OFF) {
        let ids: Vec<_> = SEARCH_SERVICES.iter().map(|s| s.id).collect();
        let service = SEARCH_SERVICES.iter().find(|s| s.id == name);
        let service =
            service.ok_or_else(|| anyhow!("service must be one of {} or off", ids.join(", ")))?;
        ensure!(
            !service.address.is_empty() || search.address.is_some(),
            "{name} needs the address of yours"
        );
    }
    if search.address.is_some()
        && let Some(service) = chosen(search, |_| false)
    {
        connect(service, search)?;
    }
    Ok(())
}

/// The service to use, if it needs no key or `has_key`.
fn chosen(search: &Search, has_key: impl Fn(&str) -> bool) -> Option<&'static SearchService> {
    let mut all = SEARCH_SERVICES.iter();
    match &search.service {
        Some(name) => all.find(|s| s.id == name),
        None if search.address.is_some() => all.find(|s| s.address.is_empty()),
        None => all.find(|s| s.key.is_some_and(|(var, _)| has_key(var))),
    }
}

fn connect(service: &'static SearchService, search: &Search) -> Result<WebSearch> {
    WebSearch::new(service, search.address.as_deref(), move || {
        let (var, _) = service.key.ok_or_else(|| anyhow!("no key is needed"))?;
        let found = Keys::open()?.find(var)?;
        Ok(found.ok_or_else(|| anyhow!("There is no {var}."))?.key)
    })
}

/// Reads no key, so nothing has to be unlocked.
fn has_key(var: &str) -> bool {
    let set = std::env::var(var).is_ok_and(|v| !v.trim().is_empty());
    let kept = || Keys::open().and_then(|k| k.list());
    set || kept().is_ok_and(|all| all.iter().any(|(name, _)| name == var))
}

fn usable(search: &Search) -> Option<&'static SearchService> {
    let service = chosen(search, has_key)?;
    let ready = service.key.is_none_or(|(var, _)| has_key(var));
    ready.then_some(service)
}

/// None when nothing is set up, so that the agent has no tool that could only fail.
pub fn ready(search: &Search) -> Option<WebSearch> {
    connect(usable(search)?, search).ok()
}

/// For `rewind doctor`: whether it is as the user wants it, and what there is.
pub fn describe(search: &Search) -> (bool, String) {
    if search.service.as_deref() == Some(OFF) {
        return (true, "off".into());
    }
    if let Some(web) = ready(search) {
        let text = match web.service.key {
            Some((var, _)) => format!("{}, with {var} (not contacted)", web.service.name),
            None => format!("{} at {} (not contacted)", web.service.name, web.host()),
        };
        return (true, tilde(&text));
    }
    if let Some((service, (var, _))) = chosen(search, |_| false).and_then(|s| Some((s, s.key?))) {
        let text = format!(
            "{} is chosen, but there is no {var}. To keep it: rewind keys add {}",
            service.name, service.id
        );
        return (false, text);
    }
    let text = "not set up, so the agent can only read pages whose address it knows.\nTavily needs a key and has a free \
                allowance: rewind keys add tavily\nFor a SearXNG of yours, see [search] in the config.";
    (false, text.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn search(service: Option<&str>, address: Option<&str>) -> Search {
        Search {
            service: service.map(String::from),
            address: address.map(String::from),
        }
    }

    #[test]
    fn what_is_set_up_is_taken() {
        const HERE: Option<&str> = Some("http://localhost:8888");
        for (service, address, key, want) in [
            (None, None, false, None),
            (None, None, true, Some("tavily")),
            (None, HERE, true, Some("searxng")),
            (Some("tavily"), None, false, Some("tavily")),
            (Some("searxng"), HERE, true, Some("searxng")),
            (Some("off"), HERE, true, None),
        ] {
            let search = search(service, address);
            check(&search).unwrap();
            let found = chosen(&search, |_| key).map(|s| s.id);
            assert_eq!(found, want, "{service:?} {address:?} {key}");
        }
    }

    #[test]
    fn mistakes_are_named() {
        for (service, address, why) in [
            (Some("gugel"), None, "tavily, searxng or off"),
            (Some("searxng"), None, "needs the address"),
            (None, Some("localhost:8888"), "address"),
            (None, Some("https://me:pw@x.y"), "login"),
        ] {
            let e = format!("{:#}", check(&search(service, address)).unwrap_err());
            assert!(e.contains(why) && !e.contains("pw"), "{e}");
        }
    }
}
