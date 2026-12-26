//! Small requests to addresses that others chose. No redirects are followed, replies are short, and a server on the
//! internet cannot send us to this computer or its network.

use crate::text::line;
use anyhow::{Context, Result, anyhow, bail, ensure};
use reqwest::{Client, RequestBuilder, Response, Url};
use serde_json::Value;
use std::net::IpAddr;
use std::time::Duration;

pub(crate) const MAX_BODY: usize = 256 << 10;

/// `local` for a server on this computer, which a proxy could not reach.
pub(crate) fn client(local: bool) -> Result<Client> {
    let mut client = Client::builder()
        .user_agent(concat!("rewind/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none());
    if local {
        client = client.no_proxy();
    }
    Ok(client.build()?)
}

fn ip(url: &Url) -> Option<IpAddr> {
    let host = url.host_str()?;
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .parse()
        .ok()
}

pub(crate) fn is_local(url: &Url) -> bool {
    url.host_str() == Some("localhost") || ip(url).is_some_and(|ip| ip.is_loopback())
}

/// An address inside the user's network, as far as its name says.
fn is_inside(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    let named = host == "localhost" || host.ends_with(".localhost") || host.ends_with(".internal");
    named
        || match ip(url) {
            Some(IpAddr::V4(ip)) => {
                ip.is_loopback()
                    || ip.is_private()
                    || ip.is_link_local()
                    || ip.is_unspecified()
                    || ip.is_broadcast()
            }
            Some(IpAddr::V6(ip)) => {
                ip.is_loopback()
                    || ip.is_unspecified()
                    || ip.is_unique_local()
                    || ip.is_unicast_link_local()
                    || ip.to_ipv4_mapped().is_some()
            }
            None => false,
        }
}

/// Checks an address that `server` or its login service named.
pub(crate) fn allowed(address: &str, server: &Url) -> Result<Url> {
    let shown = line(address, 200);
    let url = Url::parse(address).map_err(|_| anyhow!("\"{shown}\" is not an address"))?;
    ensure!(
        url.username().is_empty() && url.password().is_none() && url.fragment().is_none(),
        "{shown} is not a plain address"
    );
    if url.host_str() == server.host_str() && url.scheme() == server.scheme() {
        return Ok(url);
    }
    let both_here = is_local(server) && is_local(&url);
    ensure!(
        url.scheme() == "https" || both_here && url.scheme() == "http",
        "{shown} is not encrypted, so nothing is sent there"
    );
    ensure!(
        both_here || !is_inside(&url),
        "the server points at {shown}, which is inside your own network"
    );
    Ok(url)
}

/// The cause without the address, which may hold a secret.
pub(crate) fn why(e: reqwest::Error) -> anyhow::Error {
    let kind = if e.is_connect() {
        "cannot connect"
    } else if e.is_timeout() {
        "it took too long"
    } else {
        "the request failed"
    };
    let mut cause: &dyn std::error::Error = &e;
    while let Some(next) = cause.source() {
        cause = next;
    }
    anyhow!("{kind}: {}", line(&cause.to_string(), 200))
}

pub(crate) async fn send(request: RequestBuilder) -> Result<(u16, Vec<u8>)> {
    let response = request.send().await.map_err(why)?;
    let status = response.status().as_u16();
    Ok((status, body(response).await?))
}

pub(crate) async fn body(mut response: Response) -> Result<Vec<u8>> {
    limited(&mut response, MAX_BODY).await
}

pub(crate) async fn limited(response: &mut Response, max: usize) -> Result<Vec<u8>> {
    let mut out = vec![];
    while let Some(chunk) = response.chunk().await.map_err(why)? {
        ensure!(out.len() + chunk.len() <= max, "the reply is too long");
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// A JSON object, or None when the server has nothing there.
pub(crate) async fn object(client: &Client, url: Url) -> Result<Option<Value>> {
    let host = line(url.host_str().unwrap_or_default(), 100);
    let request = client.get(url).header("accept", "application/json");
    let (status, body) = send(request).await.with_context(|| host.clone())?;
    match status {
        200 => Ok(serde_json::from_slice(&body).ok().filter(Value::is_object)),
        500.. => bail!("{host} has a problem (HTTP {status}); try again later"),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_cannot_send_us_home() {
        let far = Url::parse("https://mcp.example.com/mcp").unwrap();
        let here = Url::parse("http://127.0.0.1:3000/mcp").unwrap();
        for good in ["https://auth.example.com/x", "https://mcp.example.com/y"] {
            assert!(allowed(good, &far).is_ok(), "{good}");
        }
        for bad in [
            "http://auth.example.com/x",
            "https://127.0.0.1/x",
            "https://localhost:8080/x",
            "https://192.168.1.1/x",
            "https://169.254.169.254/latest",
            "https://[::1]/x",
            "https://[::ffff:10.0.0.1]/x",
            "https://metadata.google.internal/x",
            "https://user:pw@auth.example.com/x",
            "https://auth.example.com/x#y",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "x",
        ] {
            assert!(allowed(bad, &far).is_err(), "{bad}");
        }
        assert!(allowed("http://127.0.0.1:4000/x", &here).is_ok());
        assert!(allowed("http://localhost:4000/x", &here).is_ok());
        assert!(allowed("http://192.168.0.1/x", &here).is_err());
    }
}
