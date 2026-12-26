//! Where the repository of a project is, when it is not in the project itself: for a worktree, a submodule or a folder
//! inside a larger repository.

use crate::sandbox::refuse_secret;
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Git {
    /// Holds everything: the common folder of all worktrees.
    pub dir: PathBuf,
    /// The index of this worktree, relative to `dir`.
    pub index: PathBuf,
    /// The project within the repository, when it is only a part of it.
    pub part: Option<PathBuf>,
}

/// None when the repository lies in the project, and when there is none. `project` and `home` are real paths.
pub fn find(project: &Path, home: &Path) -> Option<Git> {
    for root in project.ancestors() {
        // A repository for the settings in the home folder says nothing about the projects there.
        if home.starts_with(root) {
            return None;
        }
        let dot = root.join(".git");
        let Ok(meta) = dot.symlink_metadata() else {
            continue;
        };
        let part = root != project;
        let own = match meta.is_dir() {
            true if !part => return None,
            true => dot,
            false => linked(root, &dot)?,
        };
        let dir = match fs::read_to_string(own.join("commondir")) {
            Ok(common) => own.join(common.trim_end()).canonicalize().ok()?,
            Err(_) => own.clone(),
        };
        let is_git = dir.join("objects").is_dir() && dir.join("HEAD").is_file();
        let apart = !dir.starts_with(project) && !project.starts_with(&dir);
        if !is_git || !apart || refuse_secret(&dir).is_err() {
            return None;
        }
        return Some(Git {
            index: own.strip_prefix(&dir).ok()?.join("index"),
            part: project
                .strip_prefix(root)
                .ok()
                .filter(|_| part)
                .map(Into::into),
            dir,
        });
    }
    None
}

/// Follows a file `.git`. The project may come from anywhere and could name any folder, so that one must name the
/// project in turn.
fn linked(root: &Path, dot: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(dot).ok()?;
    let own = root.join(text.strip_prefix("gitdir: ")?.trim_end());
    let own = own.canonicalize().ok()?;
    let back = match fs::read_to_string(own.join("gitdir")) {
        Ok(back) => own.join(back.trim_end()).parent()?.to_path_buf(),
        Err(_) => {
            // A submodule.
            let config = fs::read_to_string(own.join("config")).ok()?;
            let tree = config.lines().find_map(|l| {
                let (key, value) = l.split_once('=')?;
                (key.trim().eq_ignore_ascii_case("worktree"))
                    .then(|| value.trim().trim_matches('"'))
            })?;
            own.join(tree)
        }
    };
    (back.canonicalize().ok()? == root).then_some(own)
}

/// The user's name and address as git knows them, for a config of its own in the sandbox. Everything else in the user's
/// config stays outside, as it may name programs and hold keys.
pub fn identity(project: &Path, home: &Path, config: Option<&Path>) -> Option<String> {
    let mut out = String::from("[user]\n");
    let found = ["name", "email"].map(|key| {
        let mut git = std::process::Command::new("git");
        git.args([
            "config",
            "--global",
            "--includes",
            "--get",
            &format!("user.{key}"),
        ])
        .current_dir(project)
        .env("HOME", home)
        .stdin(std::process::Stdio::null());
        match config {
            Some(dir) => git.env("XDG_CONFIG_HOME", dir),
            None => git.env_remove("XDG_CONFIG_HOME"),
        };
        let got = git.output().ok()?;
        let value = String::from_utf8(got.stdout).ok()?;
        let value = value.trim();
        let fine = got.status.success() && !value.is_empty() && !value.contains(char::is_control);
        let value = value.replace('\\', "\\\\").replace('"', "\\\"");
        fine.then(|| out.push_str(&format!("\t{key} = \"{value}\"\n")))
    });
    found.iter().any(Option::is_some).then_some(out)
}
