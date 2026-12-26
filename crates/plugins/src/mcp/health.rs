//! Whether a server works, tried for real. Starts it, so only for servers the user has agreed to.

use super::access::Access;
use crate::text::line;
use rw_mcp::{Hub, ServerConfig, State};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Health {
    Works {
        /// Names of the tools, as the model sees them.
        tools: Vec<String>,
        /// What the server calls itself. Not verified by anyone.
        server: Option<String>,
        /// Tools that had to be left out, for example.
        notes: Vec<String>,
        took: Duration,
    },
    /// It wants a login. `again` when there was one that has ended.
    SignIn { again: bool },
    /// These variables have no value.
    Missing(Vec<String>),
    /// In one sentence or a few lines, safe to print.
    Broken(String),
}

/// Takes as long as the server needs to start, which `startup_timeout_secs` limits.
pub async fn check(config: &ServerConfig, access: &Access) -> Health {
    match access.missing(config) {
        Ok(names) if !names.is_empty() => return Health::Missing(names),
        Ok(_) => {}
        Err(e) => return Health::Broken(line(&format!("{e:#}"), 500)),
    }
    let signed = |url: &String| access.sign_ins.signed(url).is_some();
    let was = config.url.as_ref().is_some_and(signed);
    let (ready, secrets) = match access.ready_with(config, None).await {
        Ok(r) => r,
        // Forgotten because the login service did not want it any more.
        Err(_) if was && !config.url.as_ref().is_some_and(signed) => {
            return Health::SignIn { again: true };
        }
        Err(e) => return Health::Broken(line(&format!("{e:#}"), 500)),
    };
    let start = Instant::now();
    let hub = Hub::start(vec![ready]);
    hub.settled().await;
    let status = hub.status().into_iter().next();
    let tools = hub.tools().into_iter().map(|t| t.name).collect();
    let took = start.elapsed();
    // Its processes end in the background, when it takes them a moment.
    tokio::spawn(async move { hub.shutdown().await });
    match status {
        Some(s) if s.state == State::Ready => Health::Works {
            tools,
            server: s.server.map(|n| line(&n, 100)),
            notes: s.notes,
            took,
        },
        Some(s) => {
            let own = config
                .headers
                .keys()
                .any(|h| h.eq_ignore_ascii_case("authorization"));
            if config.url.is_some() && !own && access.sign_ins.wanted(config).await.unwrap_or(false)
            {
                return Health::SignIn { again: was };
            }
            Health::Broken(match s.state {
                State::Failed(why) => {
                    let why = super::without(&why, &secrets);
                    crate::text::visible(&crate::text::cut(&why, 3000))
                }
                _ => "it stopped without a reason".into(),
            })
        }
        None => Health::Broken("it is switched off".into()),
    }
}
