//! `/apply-only`: copies a part of the changes. What stays behind is hidden from the apply by a layer in which those
//! files are as the user has them. That layer belongs to no step.

use crate::tools::search::quote_path;
use crate::{Engine, lock};
use anyhow::{Context, bail, ensure};
use rw_core::*;
use std::path::{Path, PathBuf};

pub const NAME: &str = "apply-only";

pub fn is_apply_only(command: &Command) -> bool {
    matches!(command, Command::Action { name, .. } if name.trim().trim_start_matches('/') == NAME)
}

/// Names of files as one types them: apart by spaces, with quotes or a backslash around those in a name.
fn words(line: &str) -> Vec<String> {
    let mut out = vec![];
    let (mut word, mut quote, mut any) = (String::new(), None, false);
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (c, quote) {
            (c, Some(q)) if c == q => quote = None,
            ('\\', None) => word.extend(chars.next()),
            ('"' | '\'', None) => (quote, any) = (Some(c), true),
            (c, None) if c.is_whitespace() => {
                if any || !word.is_empty() {
                    out.push(std::mem::take(&mut word));
                }
                any = false;
            }
            (c, _) => word.push(c),
        }
    }
    if any || !word.is_empty() {
        out.push(word);
    }
    out
}

impl Engine {
    /// `args` names files and folders. Without any, everything is copied that the user has not changed too.
    pub async fn apply_only(&self, step: StepId, args: &str) -> anyhow::Result<Event> {
        self.is_whole()?;
        let Some(layer) = self.layer_at(step)? else {
            bail!("Nothing is changed at this step, so there is nothing to copy.");
        };
        let plan = self.files.plan_apply(layer).await?;
        let mut names = vec![];
        for word in words(args) {
            // Those of `@` in the input line are meant without it.
            let word = word.strip_prefix('@').unwrap_or(&word);
            names.push(PathBuf::from(crate::tools::relative(
                word,
                &self.opts.project,
            )?));
        }
        let wanted = |path: &Path| match names.is_empty() {
            true => !plan.conflicts.iter().any(|c| c == path),
            false => names
                .iter()
                .any(|n| n == Path::new(".") || path.starts_with(n)),
        };
        for name in names.iter().filter(|n| *n != Path::new(".")) {
            ensure!(
                plan.changes.iter().any(|c| c.path.starts_with(name)),
                "{} has no changes to copy. Nothing was copied. Changed are: {}",
                name.display(),
                list(plan.changes.iter().map(|c| &c.path))
            );
        }
        let (now, rest): (Vec<_>, Vec<_>) = plan.changes.iter().partition(|c| wanted(&c.path));
        ensure!(!now.is_empty(), "There is nothing to copy.");
        let both = plan.conflicts.iter().filter(|c| wanted(c));
        let both = list(both);
        ensure!(
            both.is_empty(),
            "Not copied: you changed the same lines as the agent in {both}. Name other files, or ask the agent to bring \
             both together."
        );
        if rest.is_empty() {
            return self.apply(step, &Take::default()).await;
        }
        let (part, parents) = {
            let mut session = lock(&self.session);
            (session.take_layer()?, session.tree.layers(step))
        };
        self.files.begin(part, &parents).await?;
        let made = async {
            self.leave_out(part, &rest).await?;
            self.files.commit(part).await
        };
        if let Err(e) = made.await {
            self.abandon(part, None).await;
            return Err(e.context("These files cannot be copied apart from the others"));
        }
        // A folder of its own is only there for a file that comes along or not.
        let check = self.files.plan_apply(part).await?;
        let odd = check.changes.iter().map(|c| &c.path);
        let odd = list(odd.filter(|p| !wanted(p) && !p.to_string_lossy().ends_with('/')));
        ensure!(
            odd.is_empty() && check.conflicts.is_empty(),
            "These files cannot be copied without {odd}. Nothing was copied."
        );
        let id = self.files.apply(part).await?;
        Ok(Event::Applied {
            step,
            id,
            files: check.changes.len() as u32,
        })
    }

    /// Makes these files in the open `layer` what they are in the user's folder.
    async fn leave_out(&self, layer: LayerId, rest: &[&Change]) -> anyhow::Result<()> {
        let mut last = vec![];
        for change in rest {
            let shown = change
                .path
                .to_str()
                .context("a name that is not valid UTF-8")?;
            let real = self.opts.project.join(&change.path);
            let quoted = quote_path(shown);
            if shown.ends_with('/') {
                last.push(match change.kind {
                    ChangeKind::Deleted => format!("mkdir -p -- {quoted}"),
                    _ => format!("{{ rmdir -- {quoted} 2>/dev/null || :; }}"),
                });
                continue;
            }
            let kept = tokio::task::spawn_blocking(move || Kept::of(&real)).await?;
            match kept.with_context(|| format!("cannot read {shown}"))? {
                Kept::Gone => {
                    last.push(format!("rm -rf -- {quoted}"));
                    // Folders that only it needed.
                    let above = change.path.ancestors().skip(1).filter_map(Path::to_str);
                    for dir in above.filter(|d| !d.is_empty()) {
                        if !self.opts.project.join(dir).is_dir() {
                            let dir = quote_path(dir);
                            last.push(format!("{{ rmdir -- {dir} 2>/dev/null || :; }}"));
                        }
                    }
                }
                Kept::Link(to) => {
                    let to = to.to_str().context("a link that is not valid UTF-8")?;
                    let to = to.replace('\'', r"'\''");
                    last.push(format!("ln -sfn -- '{to}' {quoted}"));
                }
                Kept::File(data, mode) => {
                    self.files.write(layer, shown, &data).await?;
                    last.push(format!("chmod {mode:o} -- {quoted}"));
                }
            }
        }
        // Not all in one, as a command line has an end.
        for some in last.chunks(200) {
            let done = self.exec_in(layer, some.join(" && "), &self.stop).await?;
            ensure!(done.code == Some(0), "{}", done.output.trim());
        }
        Ok(())
    }
}

/// What is at a path in the user's folder.
enum Kept {
    Gone,
    File(Vec<u8>, u32),
    Link(PathBuf),
}

impl Kept {
    fn of(path: &Path) -> std::io::Result<Self> {
        use std::os::unix::fs::PermissionsExt;
        let meta = match std::fs::symlink_metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Kept::Gone),
            Err(e) if e.kind() == std::io::ErrorKind::NotADirectory => return Ok(Kept::Gone),
            meta => meta?,
        };
        if meta.is_symlink() {
            return Ok(Kept::Link(std::fs::read_link(path)?));
        }
        if !meta.is_file() {
            return Err(std::io::Error::other("it is not a file"));
        }
        let mode = meta.permissions().mode() & 0o777;
        Ok(Kept::File(std::fs::read(path)?, mode))
    }
}

fn list<'a>(paths: impl Iterator<Item = &'a PathBuf>) -> String {
    let all: Vec<_> = paths.map(|p| p.display().to_string()).collect();
    match all.len() {
        0..=8 => all.join(", "),
        n => format!("{} and {} more", all[..8].join(", "), n - 8),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_taken_apart() {
        assert_eq!(
            words(" a.rs  b/c\\ d.rs \"e f\" 'g\"'"),
            ["a.rs", "b/c d.rs", "e f", "g\""]
        );
        assert!(words("  ").is_empty());
    }
}
