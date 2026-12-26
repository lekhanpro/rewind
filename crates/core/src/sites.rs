//! Hosts that commands may reach by name, without the rest of the network.

use anyhow::{bail, ensure};
use std::fmt;

/// `registry.npmjs.org`, with a port when that is another than those of the web, and with `*.` in front for all that lie
/// below a name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Site {
    name: String,
    /// None for 80 and 443.
    port: Option<u16>,
    below: bool,
}

/// How a name is written here: small letters, and no dot at the end. None when it cannot be the name of a host.
fn plain(name: &str) -> Option<String> {
    let name = name.strip_suffix('.').unwrap_or(name).to_ascii_lowercase();
    let good = |part: &str| {
        let known = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
        !part.is_empty() && part.len() <= 63 && part.bytes().all(known)
    };
    (name.len() <= 253 && name.split('.').all(good)).then_some(name)
}

/// Whether a program could take it for an address. Those have a number at the end, also in the old ways to write them,
/// such as `127.1` and `0x7f000001`.
fn is_address(name: &str) -> bool {
    let last = name.rsplit('.').next().unwrap_or(name);
    let hex = |s: &str| s.bytes().all(|b| b.is_ascii_hexdigit());
    last.bytes().all(|b| b.is_ascii_digit()) || last.strip_prefix("0x").is_some_and(hex)
}

impl Site {
    /// From the user's own settings, where it may begin with `*.`.
    pub fn parse(text: &str) -> anyhow::Result<Site> {
        let text = text.trim();
        let (below, rest) = match text.strip_prefix("*.") {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        ensure!(
            !rest.contains("//") && !rest.contains(['/', '@', ' ']),
            "{text:?} is not a host. Give only its name, such as registry.npmjs.org"
        );
        let (name, port) = match rest.split_once(':') {
            Some((name, port)) => match port.parse() {
                Ok(port @ 1..) => (name, Some(port)),
                _ => bail!("{text:?} is not a name with a port. Addresses of IPv6 cannot be used"),
            },
            None => (rest, None),
        };
        let Some(name) = plain(name) else {
            bail!("{text:?} is not the name of a host. Give it as in registry.npmjs.org");
        };
        ensure!(
            !is_address(&name),
            "{text:?} is an address. Only names can be allowed"
        );
        ensure!(
            name.contains('.') && !name.ends_with(".localhost") && !name.ends_with(".local"),
            "{text:?} is not on the internet. This computer and its network cannot be allowed by name"
        );
        Ok(Site { name, port, below })
    }

    /// One host and nothing below it, as a question about it names it.
    pub fn one(text: &str) -> anyhow::Result<Site> {
        let host = Site::parse(text)?;
        ensure!(!host.below, "{text:?} has to be one host, without `*`");
        Ok(host)
    }

    /// Whether a rule for `other` would allow nothing that this one does not.
    pub fn includes(&self, other: &Site) -> bool {
        let ports =
            self.port == other.port || self.port.is_none() && matches!(other.port, Some(80 | 443));
        let port = self.port.unwrap_or(443);
        ports && (self == other || !other.below && self.covers(&other.name, port))
    }

    /// Whether a connection to `port` of `name` is meant. `name` is as a program wrote it.
    pub fn covers(&self, name: &str, port: u16) -> bool {
        let Some(name) = plain(name) else {
            return false;
        };
        let same = match self.below {
            true => name
                .strip_suffix(&*self.name)
                .is_some_and(|n| n.ends_with('.')),
            false => name == self.name,
        };
        same && self.port.map_or(matches!(port, 80 | 443), |p| p == port)
    }
}

impl fmt::Display for Site {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.below { "*." } else { "" })?;
        f.write_str(&self.name)?;
        match self.port {
            Some(port) => write!(f, ":{port}"),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_names_can_be_allowed() {
        for bad in [
            "",
            "*",
            "*.",
            "*.com:x",
            "https://a.b",
            "a.b/c",
            "me@a.b",
            "a..b",
            "a b.c",
            "127.0.0.1",
            "127.1",
            "2130706433",
            "0x7f000001",
            "a.0x7f",
            "[::1]",
            "::1",
            "::1:80",
            "localhost",
            "nas",
            "printer.local",
            "x.localhost",
            "a.b:0",
            "a.b:70000",
            "bücher.example",
        ] {
            assert!(Site::parse(bad).is_err(), "{bad}");
        }
        assert!(Site::one("*.a.b").is_err());
        assert_eq!(Site::one(" A.B. ").unwrap().to_string(), "a.b");
        assert_eq!(Site::parse("*.A.b:81").unwrap().to_string(), "*.a.b:81");
    }

    #[test]
    fn a_rule_covers_what_it_says() {
        let one = Site::parse("a.example").unwrap();
        assert!(one.covers("a.example", 443) && one.covers("A.Example.", 80));
        for (name, port) in [
            ("a.example", 22),
            ("b.a.example", 443),
            ("xa.example", 443),
            ("a.example.evil", 443),
            ("a.example\0.evil", 443),
        ] {
            assert!(!one.covers(name, port), "{name}:{port}");
        }
        let odd = Site::parse("a.example:8443").unwrap();
        assert!(odd.covers("a.example", 8443) && !odd.covers("a.example", 443));
        let secure = Site::parse("a.example:443").unwrap();
        assert!(one.includes(&one) && one.includes(&secure) && odd.includes(&odd));
        assert!(!one.includes(&odd) && !odd.includes(&one) && !secure.includes(&one));
        let all = Site::parse("*.a.example").unwrap();
        assert!(all.covers("x.y.a.example", 443));
        assert!(all.includes(&all) && all.includes(&Site::parse("x.a.example").unwrap()));
        assert!(!all.includes(&one) && !one.includes(&all));
        assert!(!all.covers("a.example", 443) && !all.covers("xa.example", 443));
    }
}
