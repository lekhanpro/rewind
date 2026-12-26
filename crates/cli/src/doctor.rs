use crate::config::{Settings, data_dir, user_file, without_login};
use crate::setup::{System, wrap};
use anyhow::Result;
use rw_tui::clean;
use std::{env, io::IsTerminal, path::Path};

enum Mark {
    Good,
    /// Works, but not as well as it could.
    Note,
    Bad,
}

/// Prints what works, what does not and what to do about it. False if something needs fixing.
pub fn doctor(project: &Path, note: Option<String>, settings: Result<Settings>) -> bool {
    let mut advice = None;
    let mut lines: Vec<(Mark, String, String)> = rw_layers::doctor()
        .into_iter()
        .map(|(name, result)| match result {
            Ok(text) => (Mark::Good, name, text),
            Err(text) => {
                advice = Some(System::here().advice(&name, &text));
                (Mark::Bad, name, "see below".into())
            }
        })
        .collect();

    if let Some(text) = note {
        lines.push((Mark::Note, "project".into(), text));
    }
    lines.push(match data_dir() {
        Ok(dir) => (
            Mark::Good,
            "sessions".into(),
            format!("kept in {}", dir.display()),
        ),
        Err(e) => (Mark::Bad, "sessions".into(), format!("{e:#}")),
    });
    let (mark, text) = terminal(|name| env::var(name).ok(), std::io::stdout().is_terminal());
    lines.push((mark, "terminal".into(), text));

    match settings {
        Err(e) => lines.push((Mark::Bad, "config".into(), format!("{e:#}"))),
        Ok(s) => {
            let file = user_file().ok().filter(|f| f.exists());
            let own = match file {
                Some(f) => f.display().to_string(),
                None => "defaults; `rewind init-config` writes a file to edit".into(),
            };
            let theirs = project.join("rewind.toml").exists();
            let text = if theirs {
                format!("{own}, and this project's rewind.toml")
            } else {
                own
            };
            lines.push((Mark::Good, "config".into(), text));
            if s.user.allow_network {
                let text = "commands may use the network without asking (allow_network)";
                lines.push((Mark::Note, "network".into(), text.into()));
            }
            if !s.user.allow_network && !s.user.allow_hosts.is_empty() {
                let names = s.user.allow_hosts.join(", ");
                let text = format!("commands may reach {names} without asking (allow_hosts)");
                lines.push((Mark::Note, "network".into(), text));
            }
            if let Some(text) = s.ignored_address() {
                lines.push((Mark::Note, "address".into(), text));
            }
            let (good, text) = crate::search::describe(&s.user.search);
            let mark = if good { Mark::Good } else { Mark::Note };
            lines.push((mark, "web search".into(), text));
            lines.push(if s.is_demo(None) {
                (Mark::Good, "model".into(), "the scripted demo model".into())
            } else {
                match s.llm() {
                    Ok(c) => {
                        let key = if crate::accounts::on_plan(&s, None).is_some() {
                            "with your ChatGPT plan"
                        } else if c.api_key.is_some() {
                            "with a key"
                        } else {
                            "without a key"
                        };
                        let url = without_login(&c.base_url);
                        (
                            Mark::Good,
                            "model".into(),
                            format!("{} at {url}, {key} (not contacted)", c.model),
                        )
                    }
                    Err(e) => (Mark::Bad, "model".into(), format!("{e:#}")),
                }
            });
        }
    }

    let mut good = true;
    for (mark, name, text) in lines {
        let mark = match mark {
            Mark::Good => "ok  ",
            Mark::Note => "note",
            Mark::Bad => {
                good = false;
                "FAIL"
            }
        };
        let text = clean(&text)
            .replace("\n\n", "\n")
            .replace('\n', &format!("\n{:24}", ""));
        println!("{mark}  {:<16}  {text}", clean(&name));
    }
    if let Some(text) = advice {
        println!("\n{}", wrap(&clean(&text)));
    }
    println!(
        "\n{}",
        if good {
            "Everything needed is there."
        } else {
            "Fix the lines marked FAIL, then run this again."
        }
    );
    good
}

fn terminal(var: impl Fn(&str) -> Option<String>, is_terminal: bool) -> (Mark, String) {
    let set = |name: &str| var(name).filter(|v| !v.is_empty());
    let term = set("TERM").unwrap_or_default();
    if !is_terminal {
        return (
            Mark::Note,
            "the output is not a terminal; here only `rewind run` works".into(),
        );
    }
    if term.is_empty() || term == "dumb" {
        return (
            Mark::Bad,
            "TERM is not set or \"dumb\"; use a terminal that can draw, or `rewind run`".into(),
        );
    }
    if set("NO_COLOR").is_some() {
        return (
            Mark::Note,
            "NO_COLOR is set, so everything is drawn without colour".into(),
        );
    }
    let full = set("COLORTERM").is_some_and(|v| v == "truecolor" || v == "24bit")
        || term.contains("direct");
    if full {
        (Mark::Good, format!("full colour ({term})"))
    } else {
        let text =
            format!("{term} does not announce full colour. If it has it, set COLORTERM=truecolor");
        (Mark::Note, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminals() {
        let check = |vars: &[(&str, &str)], tty| {
            let (mark, text) = terminal(
                |n| vars.iter().find(|v| v.0 == n).map(|v| v.1.to_string()),
                tty,
            );
            let mark = match mark {
                Mark::Good => 'g',
                Mark::Note => 'n',
                Mark::Bad => 'b',
            };
            (mark, text)
        };
        assert_eq!(
            check(&[("TERM", "foot"), ("COLORTERM", "truecolor")], true).0,
            'g'
        );
        let (mark, text) = check(&[("TERM", "xterm-256color")], true);
        assert!(mark == 'n' && text.contains("COLORTERM"), "{text}");
        assert_eq!(check(&[("TERM", "dumb")], true).0, 'b');
        assert_eq!(check(&[], true).0, 'b');
        assert_eq!(check(&[("TERM", "foot")], false).0, 'n');
        assert_eq!(check(&[("TERM", "foot"), ("NO_COLOR", "1")], true).0, 'n');
    }
}
