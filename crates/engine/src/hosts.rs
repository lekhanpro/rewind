//! Which hosts commands may reach without having the whole network.

use crate::answers::Said;
use crate::run::Run;
use crate::tools::CANCELLED;
use crate::{Engine, lock};
use anyhow::{bail, ensure};
use rw_core::Site;
use std::sync::atomic::Ordering;

/// More than this for one command, and the user would only click them away.
const MAX_ASKED: usize = 8;

impl Engine {
    /// Those that need no question: from the user's settings, and allowed until the engine stops.
    pub fn reachable(&self) -> Vec<Site> {
        let mut out = self.opts.hosts.clone();
        out.extend(lock(&self.sites).iter().cloned());
        out
    }

    pub fn has_network(&self) -> bool {
        self.opts.auto_network || self.any_network.load(Ordering::Relaxed)
    }
}

impl Run {
    /// What a command that wants to reach `named` may reach. Asks about those that are not agreed to, one by one.
    /// `detail` is what the user sees of the command.
    pub async fn agree_on_hosts(
        &mut self,
        named: &[String],
        detail: &str,
    ) -> anyhow::Result<Vec<Site>> {
        let engine = self.engine.clone();
        ensure!(
            named.len() <= MAX_ASKED,
            "`hosts` can name {MAX_ASKED} hosts at most, so the command did not run."
        );
        let mut asked = vec![];
        for name in named {
            let site = match Site::one(name) {
                Ok(site) => site,
                Err(e) => {
                    bail!("The command did not run, as one of its `hosts` cannot be used: {e}.")
                }
            };
            if !asked.contains(&site) {
                asked.push(site);
            }
        }
        let mut once = vec![];
        for site in asked {
            let key = format!("commands to {site}");
            ensure!(!self.refused.contains(&key), no(&site));
            // One question at a time, so that the lanes of a race ask once.
            let _one = tokio::select! {
                _ = self.cancel.cancelled() => bail!(CANCELLED),
                one = engine.approved.lock() => one,
            };
            if engine.has_network() || engine.reachable().iter().any(|s| s.includes(&site)) {
                continue;
            }
            let name = site.to_string();
            let doubt = match self
                .passes(
                    "Run a command that may reach one host",
                    &format!("{name}\n{detail}"),
                    &[&name],
                )
                .await
            {
                Ok(()) => {
                    once.push(site);
                    continue;
                }
                Err(why) => why,
            };
            let question = doubted(format!("Let this command reach {site}?"), &doubt);
            let always = format!("commands may reach {site} until I quit");
            match self.ask_always(&question, detail.into(), &always).await {
                Some(Said::Yes) => once.push(site),
                Some(Said::Always) => drop(lock(&engine.sites).insert(site)),
                Some(_) => {
                    self.refused.insert(key);
                    bail!(no(&site));
                }
                None => bail!(CANCELLED),
            }
        }
        once.extend(engine.reachable());
        Ok(once)
    }
}

/// The question, with what made the check of the auto mode unsure.
pub fn doubted(question: String, why: &str) -> String {
    match why.is_empty() {
        true => question,
        false => format!("{question} ({why})"),
    }
}

fn no(site: &Site) -> String {
    format!(
        "The user refused network access to {site}, so the command did not run. Work without it, or explain why it is \
         needed."
    )
}
