//! `rewind connect`: accounts, keys and models from the command line, and the part of `rewind setup` that gets somebody
//! with nothing to a model in under a minute.

use crate::{
    args::ConnectArgs,
    completions::NAME,
    config::{self, Settings},
    hub::{self, Hub},
    runtime,
    setup::{Talk, hidden},
};
use anyhow::{Context, Result, bail, ensure};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rw_connect::{
    Provider, Way,
    catalogue::{CHATGPT, OPENROUTER, PRICES_CHANGE, PROVIDERS},
};
use rw_core::CancellationToken;
use rw_tui::{ModelChoice, clean, connect::Model};
use std::io::{IsTerminal, Read, Write};
use tokio::runtime::Runtime;

pub fn connect(args: &ConnectArgs) -> Result<bool> {
    let hub = Hub::new(settings()?)?;
    let rt = runtime()?;
    let talk = Talk;
    let there = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let Some(name) = &args.provider else {
        ensure!(
            !(args.key || args.link || args.forget || args.test),
            "say which provider, such as: {NAME} connect openrouter"
        );
        list(&hub, &rt)?;
        return Ok(true);
    };
    let p = known(name)?;
    if args.forget {
        println!("{}", clean(&rt.block_on(hub.forget(p.id))?));
        return Ok(true);
    }
    if args.test {
        let list = rt.block_on(hub.models(p.id))?;
        let model = hub::best(&list).context("it has no model that fits")?;
        println!("Sending one tiny request to {}.", clean(&model.id));
        let said = rt.block_on(hub.test(&model.id, CancellationToken::new()))?;
        println!("{}", clean(&said));
        return Ok(true);
    }
    ensure!(
        p.has(Way::Key) || p.has(Way::Login),
        "{} needs no account. Its models are in `{NAME} connect` when it runs",
        p.name
    );
    if !p.has(Way::Login) || args.key {
        let var = p.key.with_context(|| {
            format!(
                "{} takes no key. For one of its company, see `{NAME} connect`",
                p.name
            )
        })?;
        let key = if there {
            facts(&talk, p);
            talk.say(&format!("\nYou make a key at {}", var.page));
            hidden("Paste it here. It does not show:")?
        } else {
            let mut text = String::new();
            std::io::stdin().take(64 << 10).read_to_string(&mut text)?;
            text.trim().to_string()
        };
        ensure!(!key.is_empty(), "no key was given, and nothing changed");
        let need = match p.need {
            Some(n) if there => {
                let asked = format!("Its {} (see {}):", n.name, n.page);
                Some(talk.ask(&asked)?)
            }
            Some(n) => Some(std::env::var(n.var).with_context(|| format!("{} is not set", n.var))?),
            None => None,
        };
        let done = rt.block_on(hub.key(p.id, &key, need.as_deref()))?;
        talk.say(&done.said);
    } else {
        sign_in(&talk, &hub, p, args.link, &rt)?;
    }
    if there {
        pick(&talk, &hub, p, &rt)?;
    } else {
        println!("Choose a model with: {NAME} --model {}/<model>", p.id);
    }
    Ok(true)
}

fn settings() -> Result<Settings> {
    let user = config::mine()?;
    Settings::merge(
        user,
        config::Project::default(),
        &crate::args::Common::default(),
    )
}

fn known(name: &str) -> Result<&'static Provider> {
    let same = |s: &str| s.eq_ignore_ascii_case(name);
    let found = PROVIDERS.iter().find(|p| same(p.id) || same(p.name));
    found.with_context(|| {
        let all: Vec<_> = PROVIDERS
            .iter()
            .filter(|p| p.has(Way::Key) || p.has(Way::Login))
            .map(|p| p.id)
            .collect();
        format!(
            "there is no provider \"{name}\". There are: {}",
            all.join(", ")
        )
    })
}

fn list(hub: &Hub, rt: &Runtime) -> Result<()> {
    let near = rt.block_on(hub.look_near());
    let mut out = std::io::stdout().lock();
    let all = hub.accounts()?;
    for (on, head) in [(true, "Connected"), (false, "Not connected")] {
        let mut some = all.iter().filter(|a| a.on == on).peekable();
        if some.peek().is_some() {
            writeln!(out, "{head}")?;
        }
        for a in some {
            let line = format!("  {:<14}{:<24}{}", a.id, a.name, a.note);
            writeln!(out, "{}", clean(line.trim_end()))?;
        }
        writeln!(out)?;
    }
    for m in near.iter().flat_map(|n| &n.1) {
        let warning = m.warning.as_ref().map(|w| format!("  ({w})"));
        let line = format!("  {}  {}{}", m.id, m.about, warning.unwrap_or_default());
        writeln!(out, "{}", clean(&line))?;
    }
    if near.iter().any(|n| !n.1.is_empty()) {
        writeln!(out)?;
    }
    writeln!(
        out,
        "Connect one with: {NAME} connect <name>\nTake one out with: {NAME} connect <name> --forget"
    )?;
    Ok(())
}

/// What it costs, and what happens to the content. Before anybody signs in or pastes a key.
fn facts(talk: &Talk, p: &Provider) {
    let mut all = vec![p.cost.text];
    all.extend(p.free.map(|f| f.limits.text));
    all.push(
        p.data
            .map_or(rw_connect::catalogue::DATA_UNKNOWN, |d| d.text),
    );
    all.extend(p.note.map(|n| n.text));
    all.push(PRICES_CHANGE);
    talk.say(&format!("\n{}: {}", p.name, all.join(" ")));
}

/// Waits for the browser, and for what somebody pastes in the meantime.
fn sign_in(talk: &Talk, hub: &Hub, p: &Provider, by_link: bool, rt: &Runtime) -> Result<()> {
    facts(talk, p);
    let cancel = CancellationToken::new();
    let hub = hub.clone();
    let done = rt.block_on(async {
        let over = CancellationToken::new();
        let end = over.clone();
        let mut listener = None;
        let show = |login: &rw_connect::Login, opened: bool| {
            let first = if opened {
                "Your browser opens the page. If it does not, open this link:"
            } else {
                "Open this link in a browser:"
            };
            // The link stays in one piece.
            println!("\n{first}\n\n{}\n", login.link);
            Talk.say(&login.help_from_afar());
            println!("\nWaiting for you to come back. Ctrl-C stops.");
            let paste = login.paste();
            listener = Some(tokio::task::spawn_blocking(move || listen(&paste, &end)));
        };
        let done = hub.sign_in(p.id, by_link, cancel, show).await;
        over.cancel();
        if let Some(l) = listener {
            let _ = l.await;
        }
        done
    });
    talk.say(&format!("\n{}", done?.said));
    Ok(())
}

/// Reads lines only when there is one, so that nothing meant for a later question is taken away.
fn listen(paste: &rw_connect::Paste, over: &CancellationToken) {
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        return;
    }
    let wait = Timespec {
        tv_sec: 0,
        tv_nsec: 100_000_000,
    };
    while !over.is_cancelled() {
        let mut fds = [PollFd::new(&stdin, PollFlags::IN)];
        match poll(&mut fds, Some(&wait)) {
            Ok(0) => continue,
            Ok(_) if fds[0].revents().contains(PollFlags::IN) => {}
            _ => return,
        }
        let mut line = String::new();
        if stdin.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        if !line.trim().is_empty()
            && let Err(e) = paste.enter(&line)
        {
            println!("{}. Still waiting.", clean(&format!("{e:#}")));
        }
    }
}

/// Suggests the best model of a provider that was just connected, and writes the choice down.
fn pick(talk: &Talk, hub: &Hub, p: &Provider, rt: &Runtime) -> Result<Option<String>> {
    let list = match rt.block_on(hub.models(p.id)) {
        Ok(list) => list,
        Err(e) => {
            talk.say(&format!("It does not tell which models it has: {e:#}"));
            vec![]
        }
    };
    let free: Vec<_> = list.iter().filter(|m| m.free).cloned().collect();
    // Where there are free ones, a new user should not begin by paying.
    let list = if free.iter().any(|m| m.warning.is_none()) {
        let paid = list.into_iter().filter(|m| !m.free);
        free.into_iter().chain(paid).collect()
    } else {
        list
    };
    from_list(talk, hub, &list, p.id)
}

fn from_list(talk: &Talk, hub: &Hub, list: &[Model], id: &str) -> Result<Option<String>> {
    if let Some(m) = hub::best(list) {
        talk.say("");
        for (what, text) in &m.facts {
            talk.say(&format!("{what}: {text}"));
        }
        if talk.yes(&format!("Begin with {}?", clean(&m.name)), true)? {
            return keep(talk, hub, &m.id).map(Some);
        }
    }
    let choices = list.iter().map(|m| ModelChoice {
        id: m.id.clone(),
        about: match m.free {
            true => format!("free  {}", m.about),
            false => m.about.clone(),
        },
    });
    let Some(model) = crate::setup::choose(talk, choices.collect(), None)? else {
        return Ok(None);
    };
    let prefix = format!("{id}/");
    let model = match model.starts_with(&prefix) {
        true => model,
        false => prefix + &model,
    };
    keep(talk, hub, &model).map(Some)
}

fn keep(talk: &Talk, hub: &Hub, model: &str) -> Result<String> {
    hub.choose(model)?;
    talk.say(&format!("New sessions use {model}. /model changes it."));
    Ok(model.into())
}

// ---------------------------------------------------------------- for `rewind setup`

/// A model on this machine is the shortest way of all: nothing to sign in to, and nothing to pay. None if there is no
/// good one, or they want something else.
pub fn near(talk: &Talk, rt: &Runtime) -> Result<Option<String>> {
    let hub = Hub::new(settings()?)?;
    let found = rt.block_on(hub.look_near());
    for (id, mut list) in found {
        // Ollama also lists models that run at the company, and `OLLAMA_HOST` can lead to another machine.
        list.retain(|m| m.local);
        let Some(m) = hub::best(&list) else { continue };
        talk.say(&format!(
            "There is a model on this machine: {} ({}). It costs nothing, and nothing leaves this machine.",
            m.name, m.about
        ));
        let more = list.len() - 1;
        let question = match more {
            0 => "Use it?".into(),
            1 => "Use it? There is one more here.".to_string(),
            n => format!("Use it? There are {n} more here."),
        };
        if talk.yes(&question, true)? {
            return keep(talk, &hub, &m.id).map(Some);
        }
        if more > 0 && talk.yes("Another one from here?", false)? {
            return from_list(talk, &hub, &list, &id);
        }
    }
    Ok(None)
}

/// Signs in, and gets to a model.
pub fn with_account(talk: &Talk, id: &str, rt: &Runtime) -> Result<Option<String>> {
    let p = known(id)?;
    let hub = Hub::new(settings()?)?;
    let status = hub.connect().status()?;
    if status
        .iter()
        .any(|s| s.provider.id == id && s.state.ready())
    {
        return pick(talk, &hub, p, rt);
    }
    if let Err(e) = sign_in(talk, &hub, p, false, rt) {
        talk.say(&format!("\n{e:#}"));
        return Ok(None);
    }
    pick(talk, &hub, p, rt)
}

/// Any other provider with a key.
pub fn with_key(talk: &Talk, rt: &Runtime, shown: &[&str]) -> Result<Option<String>> {
    let rest: Vec<_> = PROVIDERS
        .iter()
        .filter(|p| p.has(Way::Key) && !shown.contains(&p.id))
        .collect();
    for (i, p) in rest.iter().enumerate() {
        talk.say(&format!("  {:>2}  {:<24}{}", i + 1, p.name, p.cost.text));
    }
    let answer = talk.ask("Number, or enter to go back:")?;
    let Some(p) = answer
        .parse::<usize>()
        .ok()
        .and_then(|n| rest.get(n.wrapping_sub(1)))
    else {
        return Ok(None);
    };
    let hub = Hub::new(settings()?)?;
    let Some(var) = p.key else {
        bail!("{} has no key", p.name)
    };
    facts(talk, p);
    talk.say(&format!("\nYou make a key at {}", var.page));
    loop {
        let key = hidden("Paste it here. It does not show. Enter alone goes back:")?;
        if key.is_empty() {
            return Ok(None);
        }
        let need = match p.need {
            Some(n) => Some(talk.ask(&format!("Its {} (see {}):", n.name, n.page))?),
            None => None,
        };
        match rt.block_on(hub.key(p.id, &key, need.as_deref())) {
            Ok(g) => talk.say(&g.said),
            Err(e) => {
                talk.say(&format!("{e:#}"));
                continue;
            }
        }
        return pick(talk, &hub, p, rt);
    }
}

/// What the first question of the setup says about the two accounts.
pub fn accounts() -> Vec<(&'static str, &'static str, String)> {
    let status = crate::accounts::connect().and_then(|c| c.status());
    let status = status.unwrap_or_default();
    let ready = |id: &str| {
        status
            .iter()
            .any(|s| s.provider.id == id && s.state.ready())
    };
    let say = |id: &str, usual: &str| match ready(id) {
        true => "connected".into(),
        false => usual.to_string(),
    };
    vec![
        (
            OPENROUTER,
            "OpenRouter",
            say(
                OPENROUTER,
                "sign in with the browser; has free models, the shortest way",
            ),
        ),
        (
            CHATGPT,
            "ChatGPT",
            say(CHATGPT, "sign in with the browser, and use your plan"),
        ),
    ]
}
