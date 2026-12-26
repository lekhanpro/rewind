//! `rewind update`. The install script does the work, so that there is one way of downloading, checking and replacing.

use crate::completions::NAME;
use anyhow::{Context, Result, bail};
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

const SCRIPT: &str = include_str!("../../../install.sh");

/// Whether it went well. The script has said everything there is to say.
pub fn update(check: bool) -> Result<bool> {
    let program = std::env::current_exe().context("cannot tell where this program is")?;
    let receipt =
        std::fs::read_to_string(crate::config::data_dir()?.join("installed")).unwrap_or_default();
    if let Some(way) = other_way(&program, &receipt) {
        bail!("{way}");
    }
    let mut script = Command::new("sh");
    script
        .args(["-s", "--"])
        .args(check.then_some("--check"))
        .stdin(Stdio::piped());
    let mut script = script.spawn().context("cannot run sh")?;
    script
        .stdin
        .take()
        .context("no way to talk to sh")?
        .write_all(SCRIPT.as_bytes())?;
    Ok(script.wait()?.success())
}

/// How to update a program that the script did not install.
fn other_way(program: &Path, receipt: &str) -> Option<String> {
    let mine = format!("file {}", program.display());
    if receipt.lines().any(|l| l == mine) {
        let known = receipt.lines().any(|l| l.starts_with("from "));
        return (!known).then(|| {
            "this version was installed from a folder, so there is no place to look for a newer one. Download one and run \
             its install.sh --from FOLDER"
                .into()
        });
    }
    let place = program.display();
    Some(if program.starts_with("/nix/store") {
        format!(
            "{NAME} came from Nix here, so Nix updates it: nix profile upgrade {NAME}, or your system's flake"
        )
    } else if program.starts_with("/usr") && !program.starts_with("/usr/local") {
        format!(
            "{NAME} came with your system's packages ({place}), so it is updated together with them"
        )
    } else {
        format!(
            "the install script did not put {place} there, so update it the way you got it, such as git pull and a new build"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_the_script_installed() {
        let at = |program: &str, receipt: &str| other_way(Path::new(program), receipt);
        let receipt = "from https://x.example/releases\nfile /home/me/.local/bin/rewind\n";
        assert_eq!(at("/home/me/.local/bin/rewind", receipt), None);
        assert!(
            at("/home/me/.local/bin/rewin", receipt)
                .unwrap()
                .contains("the way you got it")
        );
        assert!(
            at(
                "/home/me/.local/bin/rewind",
                "file /home/me/.local/bin/rewind\n"
            )
            .unwrap()
            .contains("--from")
        );
        assert!(
            at("/nix/store/abc/bin/rewind", receipt)
                .unwrap()
                .contains("Nix")
        );
        assert!(at("/usr/bin/rewind", "").unwrap().contains("packages"));
    }

    #[test]
    fn the_script_knows_the_same_name() {
        assert!(SCRIPT.contains(&format!("\nname={NAME}\n")));
    }
}
