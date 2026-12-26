//! OpenRouter's login, which gives the user a key of their own: openrouter.ai/docs/guides/overview/auth/oauth, read on
//! 2026-12-25. The key goes where every other key goes, and does not end by itself unless the user chose so there.

use crate::{
    chatgpt::body,
    oauth::{Answer, Pkce, Problem, clean, sha256},
};
use anyhow::{Context, Result, bail};
use reqwest::{Client, Url};
use serde_json::json;

pub(crate) const CALLBACK: &str = "/callback";
/// The name of the key in the user's list.
const NAME: &str = "Rewind";

/// The verifier and the page to open. Without a port the page shows the code instead of coming back.
pub(crate) fn begin(page: &str, port: Option<u16>, state: &str) -> Result<(String, String)> {
    let pkce = Pkce::new()?;
    let mut url = Url::parse(page)?;
    {
        let mut q = url.query_pairs_mut();
        if let Some(port) = port {
            // "Localhost callbacks are supported on any port", and written with the name.
            q.append_pair(
                "callback_url",
                &format!("http://localhost:{port}{CALLBACK}"),
            )
            .append_pair("state", state);
        }
        q.append_pair("code_challenge", &pkce.challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("key_label", NAME);
    }
    Ok((pkce.verifier, url.into()))
}

pub(crate) async fn finish(
    http: &Client,
    exchange: &str,
    verifier: &str,
    answer: &Answer,
) -> Result<String> {
    if answer.contains_key("error") {
        return Err(Problem::Declined.into());
    }
    let code = answer
        .get("code")
        .context("the browser came back without a code")?;
    let sent = http
        .post(exchange)
        .json(&json!({"code": code, "code_verifier": verifier, "code_challenge_method": "S256"}))
        .send();
    let gone = |_| Problem::Later("cannot reach OpenRouter; start the sign-in again".into());
    let response = sent.await.map_err(gone)?;
    let status = response.status();
    let reply = body(response).await?;
    if status.as_u16() == 403 {
        bail!("the code is wrong or older than 10 minutes; start the sign-in again");
    }
    if !status.is_success() {
        let error = &reply["error"];
        let why = error["message"].as_str().or(error.as_str());
        bail!(
            "OpenRouter refused the sign-in: {status} {}",
            clean(why.unwrap_or_default())
        );
    }
    let key = reply["key"].as_str();
    Ok(key.context("OpenRouter sent no key")?.into())
}

/// Where the owner can look at the key and delete it. The address has a hash of it, not the key.
pub(crate) fn key_page(key: &str) -> String {
    let hash: String = sha256(key).iter().map(|b| format!("{b:02x}")).collect();
    format!("https://openrouter.ai/keys/{hash}")
}
