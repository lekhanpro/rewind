//! Reading a web page as text. Who may be contacted is decided elsewhere, once per host, so redirects to another
//! host come back as such instead of being followed.

use anyhow::{Context, bail, ensure};
use reqwest::{Client, Url, header};
use std::time::Duration;

const MAX_BODY: usize = 3 << 20;
const TIMEOUT: Duration = Duration::from_secs(30);

pub enum Page {
    Text(String),
    Moved(Url),
}

pub fn address(url: &str) -> anyhow::Result<Url> {
    let url = Url::parse(url.trim()).context("`url` is not a full address")?;
    ensure!(
        matches!(url.scheme(), "http" | "https") && url.host_str().is_some(),
        "`url` must begin with https:// or http://"
    );
    ensure!(
        url.username().is_empty() && url.password().is_none(),
        "`url` must not hold a login."
    );
    Ok(url)
}

/// What the user agrees to. The port counts, as another one is another server.
pub fn host(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.into(),
    }
}

/// This computer or one next to it, where a request can reach things that the internet cannot.
pub fn is_near(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    let host = host.trim_start_matches('[').trim_end_matches(']');
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => {
            ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_unspecified()
        }
        // Few public pages are named by such an address.
        Ok(std::net::IpAddr::V6(_)) => true,
        Err(_) => !host.contains('.') || host.ends_with(".local") || host.ends_with(".localhost"),
    }
}

pub async fn get(url: Url) -> anyhow::Result<Page> {
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(TIMEOUT)
        .user_agent(concat!("rewind/", env!("CARGO_PKG_VERSION")))
        .build()?;
    let shown = url.clone();
    let mut reply = client
        .get(url.clone())
        .header(
            header::ACCEPT,
            "text/markdown, text/html, text/plain, */*;q=0.5",
        )
        .send()
        .await
        .with_context(|| format!("cannot read {shown}"))?;
    let status = reply.status();
    let field = |name| {
        let value = reply.headers().get(name)?;
        Some(value.to_str().ok()?.to_string())
    };
    if status.is_redirection()
        && let Some(to) = field(header::LOCATION)
    {
        return Ok(Page::Moved(url.join(&to).context("a redirect to nowhere")?));
    }
    let kind = field(header::CONTENT_TYPE)
        .unwrap_or_default()
        .to_lowercase();
    let mut body: Vec<u8> = vec![];
    let mut cut = false;
    while let Some(part) = reply.chunk().await? {
        body.extend_from_slice(&part);
        if body.len() > MAX_BODY {
            body.truncate(MAX_BODY);
            cut = true;
            break;
        }
    }
    let known = ["text/", "json", "xml", "javascript", "yaml", "toml"];
    if !known.iter().any(|k| kind.contains(k)) && (body.contains(&0) || !kind.is_empty()) {
        bail!("{shown} is {kind:?} and not text.");
    }
    let text = String::from_utf8_lossy(&body);
    let mut text = if kind.contains("html") {
        html(&text)
    } else {
        text.into_owned()
    };
    if cut {
        text.push_str("\n[the rest was left out]");
    }
    if !status.is_success() {
        bail!(
            "{shown} answered {status}.\n{}",
            crate::text::head(&text, 2000)
        );
    }
    if text.trim().is_empty() {
        text = "(the page has no text; it may need a browser to show it)".into();
    }
    Ok(Page::Text(text))
}

/// The readable part of a page: no scripts and styles, a line for every block, addresses after links.
fn html(page: &str) -> String {
    let mut out = String::new();
    let mut link: Option<String> = None;
    // The same length, as only ASCII letters change.
    let lower = page.to_ascii_lowercase();
    let mut rest = page;
    while let Some(at) = rest.find('<') {
        add(&mut out, &rest[..at]);
        rest = &rest[at..];
        if let Some(comment) = rest.strip_prefix("<!--") {
            rest = comment.split_once("-->").map_or("", |r| r.1);
            continue;
        }
        let Some(end) = rest.find('>') else { break };
        let tag = &rest[1..end];
        rest = &rest[end + 1..];
        let closing = tag.starts_with('/');
        let name = tag.trim_start_matches('/');
        let name = name.split(|c: char| c.is_whitespace() || c == '/').next();
        let name = name.unwrap_or("").to_ascii_lowercase();
        match name.as_str() {
            "script" | "style" | "noscript" | "svg" | "template" if !closing => {
                let close = format!("</{name}");
                let gone = lower[page.len() - rest.len()..].find(&close);
                rest = gone.map_or("", |i| &rest[i..]);
            }
            "a" if closing => {
                if let Some(to) = link.take() {
                    out.push_str(&format!(" ({to})"));
                }
            }
            "a" => link = attribute(tag, "href").filter(|h| h.contains("://")),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" if !closing => {
                let depth = name[1..].parse().unwrap_or(1);
                out.push_str(&format!("\n\n{} ", "#".repeat(depth)));
            }
            "li" if !closing => out.push_str("\n- "),
            "td" | "th" if closing => out.push_str(" | "),
            "p" | "div" | "br" | "tr" | "ul" | "ol" | "pre" | "table" | "section" | "article"
            | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "title" | "header" | "footer"
            | "blockquote" | "dt" | "dd" => out.push('\n'),
            _ => {}
        }
    }
    add(&mut out, rest);
    let mut text = String::new();
    let mut empty = 0;
    for line in out.lines().map(str::trim_end) {
        empty = if line.trim().is_empty() { empty + 1 } else { 0 };
        if empty < 2 {
            text.push_str(line);
            text.push('\n');
        }
    }
    text.trim().into()
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let at = tag.to_ascii_lowercase().find(&format!("{name}="))?;
    let value = &tag[at + name.len() + 1..];
    let value = match value.chars().next()? {
        q @ ('"' | '\'') => value[1..].split(q).next()?,
        _ => value.split_whitespace().next()?,
    };
    let mut out = String::new();
    add(&mut out, value);
    Some(out)
}

/// With the entities spelled out.
fn add(out: &mut String, text: &str) {
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.bytes().take(12).position(|b| b == b';');
        let found = end.and_then(|end| {
            let c = match &rest[1..end] {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                "mdash" | "ndash" => '-',
                name => {
                    let n = name.strip_prefix('#')?;
                    let n = match n.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => n.parse().ok()?,
                    };
                    char::from_u32(n)?
                }
            };
            Some((c, end + 1))
        });
        let (c, used) = found.unwrap_or(('&', 1));
        out.push(c);
        rest = &rest[used..];
    }
    out.push_str(rest);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_become_text() {
        let page = "<html><head><title>T &amp; U</title><style>p{}</style></head><body><!-- no --><h2>Use</h2>\
                    <p>a &lt;b&gt; &#65;&#x42; &bogus; &</p><SCRIPT>x < y</SCRIPT><ul><li>one<li><a href='https://x.y/z?a=1&amp;b'>two</a></ul>é";
        assert_eq!(
            html(page),
            "T & U\n\n\n## Use\n\na <b> AB &bogus; &\n\n- one\n- two (https://x.y/z?a=1&b)\né"
                .replace("\n\n\n", "\n\n")
        );
        for broken in [
            "<",
            "<a",
            "<!--",
            "<script>",
            "a<b",
            "&#x110000;",
            "&é;",
            "</a>",
        ] {
            html(broken);
        }
    }

    #[test]
    fn addresses() {
        for bad in [
            "x.y",
            "file:///etc/passwd",
            "ftp://x.y",
            "https://me:pw@x.y",
            "https://me@x.y",
        ] {
            assert!(address(bad).is_err(), "{bad}");
        }
        let near = |u: &str| is_near(&address(u).unwrap());
        for u in [
            "http://localhost:3",
            "http://127.1",
            "http://169.254.169.254/x",
            "http://[::1]/",
            "http://nas/",
            "http://10.0.0.1",
        ] {
            assert!(near(u), "{u}");
        }
        assert!(!near("https://docs.rs/x") && !near("https://8.8.8.8"));
        assert_eq!(host(&address("https://a.b:444/x").unwrap()), "a.b:444");
    }
}
