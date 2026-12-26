//! `rewind run --max-cost`: adds up what every reply cost, whoever gave it, and lets nobody be asked any more once the limit
//! is reached.

use crate::{accounts, config::Settings, models::Catalog, teams};
use anyhow::{Context, Result, bail, ensure};
use rw_core::{CancellationToken, Delta, Provider, Reply, Request, Usage};
use rw_engine::Models;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::mpsc;

/// In dollars.
struct Purse {
    limit: f64,
    spent: f64,
    /// A server gave a reply without saying how many tokens it took.
    silent: bool,
}

/// One for everything that runs in this program. None without a limit.
static PURSE: Mutex<Option<Purse>> = Mutex::new(None);

fn lock() -> MutexGuard<'static, Option<Purse>> {
    PURSE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Small amounts need more places than money usually has.
fn dollars(d: f64) -> String {
    if d < 1.0 {
        format!("${d:.4}")
    } else {
        format!("${d:.2}")
    }
}

/// None without a limit.
pub fn spent() -> Option<f64> {
    lock().as_ref().map(|p| p.spent)
}

/// What all replies together cost, for the end of the run.
pub fn said() -> Option<String> {
    spent().map(|d| format!("it cost about {}", dollars(d)))
}

/// Fails before a request that may not be sent: there is no money left, or nobody knows what the answer will cost.
pub fn check(settings: &Settings, name: Option<&str>) -> Result<()> {
    if let Some(p) = lock().as_ref() {
        ensure!(
            !p.silent,
            "Stopped, as the server does not say how many tokens a reply took, so --max-cost cannot be kept."
        );
        ensure!(
            p.spent < p.limit,
            "Stopped at about {}, as --max-cost allows {}.",
            dollars(p.spent),
            dollars(p.limit)
        );
    } else {
        return Ok(());
    }
    price(settings, name).map(drop)
}

/// Counts a reply. The one that reaches the limit is still used.
pub fn pay(settings: &Settings, name: Option<&str>, usage: &Usage) {
    if let Some(p) = lock().as_mut() {
        // Without a price nobody was asked.
        let Ok(price) = price(settings, name) else {
            return;
        };
        p.spent += price.cost(usage);
        p.silent |= *usage == Usage::default() && price.rates.output > 0.0;
    }
}

fn price(settings: &Settings, name: Option<&str>) -> Result<rw_llm::Price> {
    let shown = name.or(settings.user.model.as_deref());
    let shown = shown.unwrap_or("the model");
    let info = Catalog(settings.clone()).info(name);
    if let Some(price) = info.and_then(|i| i.price) {
        return Ok(price);
    }
    if accounts::on_plan(settings, name).is_some() {
        bail!("{shown} is paid by your plan, so there is no price that --max-cost could count");
    }
    bail!("--max-cost cannot be kept, as the price of {shown} is not known")
}

/// Sets the limit once it is sure that everybody who may be asked has a price. Servers are asked for theirs where the
/// program does not know it.
pub async fn limit(settings: &Settings, dollars: f64) -> Result<()> {
    let user = &settings.user;
    let main = user.model.as_deref();
    if let Some(guest) = main.and_then(|m| m.strip_prefix(teams::PREFIX)) {
        bail!("--max-cost cannot be kept, as only {guest} itself knows what it costs");
    }
    let mut who = vec![None];
    let fallback = crate::relay::parse(user.fallback.as_deref().unwrap_or_default());
    who.extend(fallback.iter().map(|n| Some(n.as_str())));
    who.push(
        user.helper_model
            .as_deref()
            .filter(|n| !n.trim().is_empty()),
    );
    who.push(user.compaction.model.as_deref());
    who.dedup();
    for name in who {
        if price(settings, name).is_err() {
            Catalog(settings.clone()).inspect(name).await;
        }
        price(settings, name).context("nothing was sent")?;
    }
    *lock() = Some(Purse {
        limit: dollars,
        spent: 0.0,
        silent: false,
    });
    Ok(())
}

/// Counts for a model that nothing else stands before.
struct Meter {
    settings: Settings,
    name: Option<String>,
    model: Arc<dyn Provider>,
}

/// `model` as it is where there is no limit.
pub fn meter(
    settings: &Settings,
    name: Option<&str>,
    model: Arc<dyn Provider>,
) -> Arc<dyn Provider> {
    if spent().is_none() {
        return model;
    }
    Arc::new(Meter {
        settings: settings.clone(),
        name: name.map(Into::into),
        model,
    })
}

#[async_trait::async_trait]
impl Provider for Meter {
    fn name(&self) -> String {
        self.model.name()
    }

    fn hurry(&self) {
        self.model.hurry();
    }

    async fn reply(
        &self,
        req: Request,
        out: mpsc::Sender<Delta>,
        cancel: CancellationToken,
    ) -> Result<Reply> {
        check(&self.settings, self.name.as_deref())?;
        let reply = self.model.reply(req, out, cancel).await?;
        pay(&self.settings, self.name.as_deref(), &reply.usage);
        Ok(reply)
    }
}
