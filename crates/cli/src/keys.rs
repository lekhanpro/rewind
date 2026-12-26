//! `rewind keys`: which provider has a key, where it comes from, and keeping one.

use crate::{
    args::KeysCmd,
    completions::NAME,
    config,
    setup::{hidden, tilde},
};
use anyhow::{Result, bail, ensure};
use rw_connect::catalogue;
use rw_llm::keys::{Keys, Place};
use rw_tui::clean;
use std::{
    io::{IsTerminal, Read, Write},
    sync::LazyLock,
};

#[derive(Clone, Copy)]
pub struct Provider<'a> {
    /// As in `anthropic/<model>`.
    pub name: &'a str,
    pub title: &'a str,
    /// The variable that wins over a kept key.
    pub var: &'a str,
    /// Where one is made.
    pub page: &'a str,
}

/// All that take a key, as `rewind connect` has them.
pub static PROVIDERS: LazyLock<Vec<Provider<'static>>> = LazyLock::new(|| {
    let all = catalogue::PROVIDERS.iter();
    let one = |p: &'static rw_connect::Provider| {
        let key = p.key?;
        Some(Provider {
            name: p.id,
            title: p.name,
            var: key.var,
            page: key.page,
        })
    };
    all.filter_map(one).collect()
});

/// Those that `rewind setup` lists by name. The others stand behind one line there.
pub fn usual() -> impl Iterator<Item = &'static Provider<'static>> {
    let names = [
        "anthropic",
        "openai",
        "openrouter",
        "deepseek",
        "gemini",
        "groq",
    ];
    let find = |name| PROVIDERS.iter().find(|p| p.name == name);
    names.into_iter().filter_map(find)
}

/// Services that search the web, which take a key as well.
pub static SEARCH: LazyLock<Vec<Provider<'static>>> = LazyLock::new(|| {
    let one = |s: &'static rw_engine::SearchService| {
        let (var, page) = s.key?;
        Some(Provider {
            name: s.id,
            title: s.name,
            var,
            page,
        })
    };
    rw_engine::SEARCH_SERVICES.iter().filter_map(one).collect()
});

fn searches(p: &Provider) -> bool {
    SEARCH.iter().any(|s| s.name == p.name)
}

/// The server in the user's own config.
pub const OWN: Provider = Provider {
    name: "own",
    title: "Your own server",
    var: "OWN_SERVER_KEY",
    page: "",
};

/// Where the key comes from, for people. None if there is none. Reads no key, so nothing has to be unlocked.
pub fn source(p: &Provider) -> Option<String> {
    if from_variable(p) {
        return Some(p.var.into());
    }
    kept(p, &Keys::open().and_then(|k| k.list()).unwrap_or_default())
}

fn kept(p: &Provider, all: &[(String, Place)]) -> Option<String> {
    let (_, place) = all.iter().find(|(name, _)| name == p.var)?;
    Some(tilde(&place.to_string()))
}

fn from_variable(p: &Provider) -> bool {
    std::env::var(p.var).is_ok_and(|v| !v.trim().is_empty())
}

/// What is wrong with a key, before it is sent anywhere.
pub fn problem(p: &Provider, key: &str) -> Option<String> {
    let known = rw_connect::provider(p.name).or_else(|| rw_connect::provider(catalogue::OWN));
    catalogue::key_problem(known?, key)
}

/// By its name, or by the name of the variable that a `[provider]` in the config asks for.
fn find(name: &str) -> Result<Provider<'_>> {
    let same = |s: &str| s.eq_ignore_ascii_case(name);
    let mut all = PROVIDERS.iter().chain(SEARCH.iter()).chain([&OWN]);
    if let Some(p) = all.find(|p| [p.name, p.title, p.var].into_iter().any(same)) {
        return Ok(*p);
    }
    let own = config::mine()?.provider.and_then(|p| p.api_key_env);
    if own.as_deref() == Some(name) {
        return Ok(Provider { var: name, ..OWN });
    }
    let all = PROVIDERS.iter().chain(SEARCH.iter());
    let names: Vec<_> = all.map(|p| p.name).collect();
    bail!(
        "there is no provider \"{name}\". There are: {}",
        names.join(", ")
    )
}

pub fn keys(what: Option<&KeysCmd>) -> Result<()> {
    match what {
        None => list(),
        Some(KeysCmd::Add { provider }) => add(&find(provider)?),
        Some(KeysCmd::Remove { provider }) => remove(&find(provider)?),
    }
}

fn list() -> Result<()> {
    // Says if the file cannot be read, which `source` does not.
    let all = Keys::open()?.list()?;
    let mut out = std::io::stdout().lock();
    let known = || PROVIDERS.iter().chain(SEARCH.iter());
    for p in known() {
        let from = match from_variable(p) {
            true => Some(p.var.to_string()),
            false => kept(p, &all),
        };
        let title = match searches(p) {
            true => format!("{}, web search", p.title),
            false => p.title.into(),
        };
        writeln!(out, "{title:<24}{}", clean(&from.unwrap_or("-".into())))?;
    }
    // Those for servers from the config, by the name they have there.
    for (name, place) in all
        .iter()
        .filter(|(name, _)| known().all(|p| p.var != name))
    {
        writeln!(
            out,
            "{:<24}{}",
            clean(name),
            clean(&tilde(&place.to_string()))
        )?;
    }
    writeln!(out, "\nKeep one with: {NAME} keys add <provider>")?;
    Ok(())
}

fn remove(p: &Provider) -> Result<()> {
    let keys = Keys::open()?;
    if let Some(need) = rw_connect::provider(p.name).and_then(|p| p.need) {
        keys.remove(need.var)?;
    }
    if keys.remove(p.var)? {
        println!(
            "The key for {} is forgotten here. It still works until you delete it at the provider.",
            p.title
        );
    } else {
        println!("There was no key for {} here.", p.title);
    }
    if from_variable(p) {
        println!(
            "{} is set and goes on being used. Take it out of your shell's start files.",
            p.var
        );
    }
    Ok(())
}

fn add(p: &Provider) -> Result<()> {
    let key = if std::io::stdin().is_terminal() {
        if !p.page.is_empty() {
            println!("You make a key at {}", p.page);
        }
        hidden("Paste it here. It does not show:")?
    } else {
        let mut text = String::new();
        std::io::stdin().take(64 << 10).read_to_string(&mut text)?;
        text.trim().to_string()
    };
    ensure!(!key.is_empty(), "no key was given, and nothing changed");
    if let Some(what) = problem(p, &key) {
        bail!("{what} Nothing changed");
    }
    let place = Keys::open()?.store(p.var, &key)?;
    println!(
        "The key for {} is kept in {}.",
        p.title,
        clean(&tilde(&place.to_string()))
    );
    if from_variable(p) {
        println!("{} is set as well, and wins over it.", p.var);
    }
    if let Some(need) = rw_connect::provider(p.name).and_then(|p| p.need) {
        println!(
            "It also needs your {}. `{NAME} connect {}` asks for both.",
            need.name, p.name
        );
    }
    if searches(p) {
        println!("New sessions can search the web with it.");
        return Ok(());
    }
    println!("`{NAME} setup` checks it and lets you choose a model.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mistakes_are_seen_before_anything_is_sent() {
        let p = |name| find(name).unwrap();
        assert_eq!(problem(&p("anthropic"), "sk-ant-api03-x"), None);
        assert_eq!(problem(&p("openai"), "sk-proj-x"), None);
        assert!(
            problem(&p("openai"), "sk-ant-x")
                .unwrap()
                .contains("Anthropic")
        );
        assert!(problem(&p("anthropic"), "gsk_x").unwrap().contains("Groq"));
        for bad in ["two words", "a\u{1b}[201~", "schlüssel"] {
            assert!(problem(&p("openai"), bad).is_some(), "{bad}");
        }
        let e = find("antropic").err().unwrap().to_string();
        assert!(e.contains("anthropic, openai"), "{e}");
        assert_eq!(p("GEMINI_API_KEY").name, "gemini");
    }

    #[test]
    fn the_names_are_those_of_the_model_clients() {
        for p in usual() {
            let model = format!("{}/m", p.name);
            let c =
                rw_llm::from_lookup(Some(&model), |n| (n == p.var).then(|| "k".into())).unwrap();
            assert_eq!(rw_llm::keys::variable(p.name), Some(p.var));
            assert_eq!(
                (c.model.as_str(), c.api_key.as_deref()),
                ("m", Some("k")),
                "{}",
                p.name
            );
        }
    }
}
