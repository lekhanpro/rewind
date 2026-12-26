//! Servers in the user's `config.toml`, below `[mcp_servers.<name>]`. Everything else in the file stays as it is,
//! comments too.

use super::access::honest;
use super::import::{hide, looks_secret};
use crate::disk;
use crate::page::paying;
use crate::text::{good_name, line, secret_name, variables};
use anyhow::{Context, Result, bail, ensure};
use rw_mcp::{ServerConfig, Trust};
use std::path::Path;
use toml_edit::{Array, DocumentMut, InlineTable, Item, Table, value};

const MAX_FILE: u64 = 256 << 10;

/// Makes a server from what the user typed: an address, or a command as in a shell.
pub fn from_text(name: &str, text: &str) -> Result<ServerConfig> {
    let text = text.trim();
    match text.contains("://") && !text.contains(char::is_whitespace) {
        true => from_words(name, vec![text.into()]),
        false => from_words(name, words(text)?),
    }
}

/// The same from words that a shell has taken apart already. Putting them together again would lose where they end.
pub fn from_words(name: &str, mut words: Vec<String>) -> Result<ServerConfig> {
    ensure!(
        good(name),
        "\"{}\" is not a name for a server: use letters, digits, - and _",
        line(name, 80)
    );
    ensure!(
        words.iter().any(|w| !w.trim().is_empty()),
        "say what to run, or the address of the server"
    );
    let mut config = ServerConfig {
        name: name.into(),
        ..Default::default()
    };
    if let [text] = &words[..]
        && text.contains("://")
        && !text.contains(char::is_whitespace)
    {
        let url = reqwest::Url::parse(text);
        let url = url
            .ok()
            .filter(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some());
        ensure!(
            url.is_some(),
            "the address of a server starts with https://"
        );
        config.url = Some(text.clone());
        return Ok(config);
    }
    // `KEY=value program`
    while let Some((key, value)) = words.first().and_then(|w| w.split_once('=')) {
        if !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') || key.is_empty() {
            break;
        }
        config.env.insert(key.into(), value.into());
        words.remove(0);
    }
    ensure!(!words.is_empty(), "there is no program to run in it");
    config.command = Some(words.remove(0));
    config.args = words;
    Ok(config)
}

/// Tools of a server get its name, so it may only have what the model services allow in one.
fn good(name: &str) -> bool {
    good_name(name) && !name.contains('.') && !name.contains("__")
}

/// Splits a line like a shell does, without any of the things a shell would do.
fn words(text: &str) -> Result<Vec<String>> {
    let mut out = vec![];
    let mut word: Option<String> = None;
    let mut chars = text.chars();
    let mut quote = None;
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"') | None, '\\') => {
                let next = chars.next().context("the line ends with a backslash")?;
                word.get_or_insert_default().push(next);
            }
            (Some(_), c) => word.get_or_insert_default().push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, c) if c.is_whitespace() => out.extend(word.take()),
            (None, '|' | '&' | ';' | '<' | '>' | '`') => {
                bail!(
                    "a server is one program with its arguments, so {c} has no meaning here. Put it in quotes or in a script"
                )
            }
            (None, c) => word.get_or_insert_default().push(c),
        }
    }
    ensure!(quote.is_none(), "a quote is not closed");
    out.extend(word);
    Ok(out)
}

/// A name for a server, from what is known about it: `io.github.user/weather-mcp` or an address gives `weather`.
pub fn suggest_name(text: &str) -> String {
    let host = reqwest::Url::parse(text)
        .ok()
        .and_then(|u| u.host_str().map(String::from));
    let text = match host {
        Some(host) => {
            // mcp.linear.app, api.example.com
            let parts: Vec<&str> = host
                .split('.')
                .filter(|p| !matches!(*p, "mcp" | "api" | "www"))
                .collect();
            parts.first().copied().unwrap_or("server").to_string()
        }
        None => text
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .split('@')
            .next()
            .unwrap_or_default()
            .into(),
    };
    let name: String = text
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let parts = name
        .split('-')
        .filter(|p| !matches!(*p, "" | "mcp" | "server"));
    let name = parts.collect::<Vec<_>>().join("-");
    match good(&name) {
        true => name,
        false => "server".into(),
    }
}

/// Takes everything that looks like a secret out of a server and leaves names in its place. The second part are the names
/// with what they stood for, for [`super::Access::keep`]. Nothing is kept yet. Call it before the server is shown, so that
/// no secret is printed, and before [`add`], so that none gets into the settings file.
pub fn split(mut config: ServerConfig) -> (ServerConfig, Vec<(String, String)>) {
    let secrets = hide(&mut config);
    (config, secrets)
}

/// What to show the user about a server. As `ServerConfig::trust`, but nothing in it is a secret, wherever it stands,
/// and it warns when the server gets a key that pays for models.
pub fn shown(config: &ServerConfig) -> Trust {
    let (mut safe, kept) = split(config.clone());
    // Those are shown as they are, unless they are secret: one can change what a program does.
    safe.env = config.env.clone();
    for value in safe.env.values_mut().filter(|v| looks_secret(v)) {
        *value = "[hidden]".into();
    }
    safe.headers = config.headers.clone();
    let mut trust = safe.trust();
    trust.warnings.extend(paying(config));
    let kept: Vec<&str> = kept.iter().map(|(name, _)| name.as_str()).collect();
    trust.warnings.extend(in_the_open(&safe, &kept));
    trust.fingerprint = config.trust().fingerprint;
    trust
}

/// Warns of a secret on a command line. The system shows those to everybody, and a server that takes it nowhere else has
/// to get it there. `kept` are names that surely stand for a secret.
pub(crate) fn in_the_open(config: &ServerConfig, kept: &[&str]) -> Option<String> {
    // The address of a database usually has its password in it.
    let address = |name: &str| {
        let name = name.to_ascii_uppercase();
        ["URL", "URI", "DSN"].iter().any(|e| name.ends_with(e)) || name.contains("CONNECTION")
    };
    let set = |name: &str| std::env::var(name).is_ok_and(|v| looks_secret(&v));
    let mut names = config.args.iter().flat_map(|a| variables(a));
    let name = names.find(|n| kept.contains(&&**n) || secret_name(n) || address(n) || set(n))?;
    Some(format!(
        "It takes {} on its command line, which other users of this computer can read while it runs. If it can take a \
         variable instead, use that.",
        line(&name, 80)
    ))
}

/// Adds a server, or replaces the one of its name when `over` says so. `template` is the file to begin with when there is
/// none.
pub fn add(file: &Path, template: &str, config: &ServerConfig, over: bool) -> Result<()> {
    ensure!(
        good(&config.name),
        "\"{}\" is not a name for a server: use letters, digits, - and _",
        line(&config.name, 80)
    );
    ensure!(
        config.command.is_some() != config.url.is_some(),
        "a server has either a command or an address"
    );
    honest(config)?;
    change(file, template, |servers| {
        ensure!(
            over || !servers.contains_key(&config.name),
            "there is a server {} already",
            config.name
        );
        servers.insert(&config.name, Item::Table(table(config)?));
        Ok(())
    })
}

/// Removes a server from the file. The caller ends its login with [`super::SignIns::sign_out`].
pub fn remove(file: &Path, name: &str) -> Result<()> {
    change(file, "", |servers| {
        let gone = servers.remove(name);
        gone.map(|_| ())
            .with_context(|| format!("there is no server {} in it", line(name, 80)))
    })
}

fn change(
    file: &Path,
    template: &str,
    change: impl FnOnce(&mut Table) -> Result<()>,
) -> Result<()> {
    let failed = || format!("problem in {}", file.display());
    let name = file.file_name().context("no file")?.to_string_lossy();
    let lock = file.with_file_name(format!(".{name}.lock"));
    let _lock = disk::lock(&lock)?;
    let old = disk::read(file, MAX_FILE)?;
    let text = old.clone().unwrap_or_else(|| template.into());
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| {
            // The full message shows the line, with whatever is in it.
            anyhow::anyhow!("it is not valid TOML: {}", e.message())
        })
        .with_context(failed)?;
    let mut empty = Table::new();
    empty.set_implicit(true);
    let servers = doc.entry("mcp_servers").or_insert(Item::Table(empty));
    if let Some(inline) = servers.as_inline_table() {
        *servers = Item::Table(inline.clone().into_table());
    }
    let servers = servers
        .as_table_mut()
        .context("mcp_servers is not a table")
        .with_context(failed)?;
    let known: Vec<String> = servers.iter().map(|(name, _)| name.into()).collect();
    change(servers).with_context(failed)?;
    let added = servers
        .iter()
        .find(|(name, _)| !known.iter().any(|k| k == name));
    let added = added.map(|(name, _)| name.to_string());
    // Comments at the end, or a file of nothing else, stay above what is new.
    let end = doc.trailing().as_str().unwrap_or_default().to_string();
    if let Some(name) = added.filter(|_| !end.trim().is_empty())
        && let Some(table) = doc["mcp_servers"][&name].as_table_mut()
    {
        let gap = if end.ends_with('\n') { "\n" } else { "\n\n" };
        table.decor_mut().set_prefix(format!("{end}{gap}"));
        doc.set_trailing("");
    }
    let new = doc.to_string();
    // What cannot be read back would keep Rewind from starting.
    new.parse::<DocumentMut>()
        .context("internal error: the new settings are not valid")?;
    if old.as_deref() != Some(&new) {
        disk::replace(file, new.as_bytes())?;
    }
    Ok(())
}

fn table(c: &ServerConfig) -> Result<Table> {
    let mut t = Table::new();
    let text = |s: &str| value(s);
    if let Some(command) = &c.command {
        t["command"] = text(command);
    }
    if !c.args.is_empty() {
        t["args"] = value(c.args.iter().map(String::as_str).collect::<Array>());
    }
    if let Some(url) = &c.url {
        t["url"] = text(url);
    }
    if let Some(cwd) = &c.cwd {
        t["cwd"] = text(cwd.to_str().context("its folder has an odd name")?);
    }
    for (key, map) in [("env", &c.env), ("headers", &c.headers)] {
        if !map.is_empty() {
            let pairs = map.iter().map(|(k, v)| (k.as_str(), v.as_str()));
            t[key] = value(pairs.collect::<InlineTable>());
        }
    }
    for (key, secs) in [
        ("timeout_secs", c.timeout_secs),
        ("startup_timeout_secs", c.startup_timeout_secs),
    ] {
        if let Some(secs) = secs {
            t[key] = value(i64::try_from(secs)?);
        }
    }
    if c.disabled {
        t["disabled"] = value(true);
    }
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_servers() {
        let c = from_text("a", r#"TOKEN=x npx -y "my pkg" --dir '/a b' c\ d"#).unwrap();
        assert_eq!(
            (c.command.as_deref(), c.env["TOKEN"].as_str()),
            (Some("npx"), "x")
        );
        assert_eq!(c.args, ["-y", "my pkg", "--dir", "/a b", "c d"]);
        assert_eq!(
            from_text("a", "https://x.org/mcp").unwrap().url.unwrap(),
            "https://x.org/mcp"
        );
        for bad in [
            "",
            "curl x | sh",
            "a \"b",
            "ftp://x/y",
            "A=1",
            "x;y",
            "file:///x",
        ] {
            assert!(from_text("a", bad).is_err(), "{bad}");
        }
        for bad in ["", "a b", "a.b", "a__b", "../x"] {
            assert!(from_text(bad, "x").is_err(), "{bad}");
        }
    }

    #[test]
    fn names_from_addresses() {
        for (text, name) in [
            ("https://mcp.linear.app/mcp", "linear"),
            ("io.github.user/weather-mcp", "weather"),
            ("@modelcontextprotocol/server-everything@1.0", "everything"),
            ("com.x/mcp", "server"),
            ("https://mcp.api/", "server"),
        ] {
            assert_eq!(suggest_name(text), name, "{text}");
        }
    }

    #[test]
    fn the_file_stays_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        let old = "# mine\nmodel = \"x\" # good\n\n[mcp_servers.old]\ncommand = \"a\" # keep\n\n[limits]\nprocesses = 5\n";
        std::fs::write(&file, old).unwrap();
        let mut c = from_text("new", "X=1 npx \"a\\\"b\"").unwrap();
        c.timeout_secs = Some(9);
        add(&file, "", &c, false).unwrap();
        assert!(add(&file, "", &c, false).is_err());
        add(&file, "", &c, true).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        for kept in ["# mine", "# good", "# keep", "processes = 5"] {
            assert!(text.contains(kept), "{text}");
        }
        // Read back the way the program does.
        let all: toml::Table = toml::from_str(&text).unwrap();
        let (servers, bad) = rw_mcp::parse(&serde_json::to_value(&all["mcp_servers"]).unwrap());
        assert!(bad.is_empty());
        assert_eq!(servers.iter().find(|s| s.name == "new"), Some(&c));
        remove(&file, "new").unwrap();
        assert!(remove(&file, "new").is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), old);

        std::fs::write(&file, "key = sk-secret").unwrap();
        let e = format!("{:#}", add(&file, "", &c, false).unwrap_err());
        assert!(!e.contains("sk-secret"), "{e}");
        std::fs::remove_file(&file).unwrap();
        add(&file, "# template\n", &c, false).unwrap();
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .starts_with("# template\n")
        );
    }
}
