//! Files that do something later without anyone starting them. Copying one of those into a project is more than
//! changing some text, so the review says it in plain words.

use crate::diff::DiffFile;
use rw_core::{Change, ChangeKind};
use std::path::Path;

/// Why a changed file deserves a second look. `file` is its part of the diff, where there is one.
pub fn risks(change: &Change, file: Option<&DiffFile>) -> Vec<&'static str> {
    if change.kind == ChangeKind::Deleted {
        return vec![];
    }
    let mut out = vec![];
    out.extend(by_name(&change.path));
    if let Some(f) = file {
        if f.turns_executable() {
            out.push(EXECUTABLE);
        }
        if f.is_link() {
            let to = f
                .lines
                .iter()
                .rev()
                .find(|l| l.mark == crate::diff::Mark::Added)
                .map_or("", |l| l.text.as_str());
            if Path::new(to)
                .components()
                .any(|c| c.as_os_str().eq_ignore_ascii_case(".git"))
            {
                out.push("is a link into .git, where hooks and settings live");
            } else if to.starts_with('/') || to.split('/').any(|p| p == "..") {
                out.push("is a link that may lead out of the project");
            }
        }
    }
    out
}

/// Those of them that need nobody to start them, or that decide what other programs may do. A build file is not one: whoever runs a build
/// means to.
pub fn by_itself(change: &Change, file: Option<&DiffFile>) -> Vec<&'static str> {
    let waits = |why: &str| why.starts_with("holds ") || why == EXECUTABLE;
    let mut all = risks(change, file);
    all.retain(|why| !waits(why));
    all
}

const EXECUTABLE: &str = "can be started as a program from now on";

fn by_name(path: &Path) -> Option<&'static str> {
    let whole = path.to_string_lossy().to_lowercase();
    let parts: Vec<&str> = whole.split('/').collect();
    let name = *parts.last()?;
    let within = |dir: &str| parts[..parts.len() - 1].contains(&dir);
    Some(match name {
        _ if parts.contains(&".git") => "is inside .git; hooks there run by themselves",
        _ if within(".githooks")
            || within(".husky")
            || within("hooks") && name.starts_with("pre-") =>
        {
            "is a git hook and runs when you commit or push"
        }
        ".pre-commit-config.yaml"
        | "lefthook.yml"
        | "lefthook.yaml"
        | ".lefthook.yml"
        | ".huskyrc" => "sets up git hooks, which run when you commit",
        ".envrc" => "runs in your shell when you enter the folder (direnv)",
        "mise.toml" | ".mise.toml" | ".autoenv" | ".env.leave" => {
            "can run commands when you enter the folder"
        }
        _ if within(".vscode") => "is read by VS Code, whose tasks can run when the folder opens",
        _ if within(".idea") => "is read by JetBrains editors and can hold run steps",
        _ if within(".zed") || within(".fleet") => "is read by your editor and can hold tasks",
        _ if within(".devcontainer") || name == ".devcontainer.json" => {
            "runs commands when the container is built"
        }
        ".exrc" | ".vimrc" | ".nvimrc" | ".nvim.lua" | ".lvimrc" | ".dir-locals.el" => {
            "is run by your editor when it opens this folder"
        }
        "package.json" => "holds package scripts; install scripts run by themselves",
        ".npmrc" | ".yarnrc" | ".yarnrc.yml" | ".pnpmfile.cjs" => {
            "steers the package manager and can point it at other code"
        }
        "makefile" | "gnumakefile" | "justfile" | ".justfile" | "rakefile" | "taskfile.yml"
        | "taskfile.yaml" | "cmakelists.txt" | "meson.build" | "build.gradle"
        | "build.gradle.kts" => "holds commands that run with your next build",
        _ if name.ends_with(".mk") => "holds commands that run with your next build",
        "config" | "config.toml" if within(".cargo") => {
            "is cargo's config and can replace the compiler, linker or runner"
        }
        "build.rs" => "runs on your machine with the next cargo build",
        "conftest.py" | "setup.py" | "sitecustomize.py" | "usercustomize.py" | "noxfile.py" => {
            "is run by Python tools by themselves"
        }
        _ if name.ends_with(".pth") => "is run by Python at every start",
        _ if within(".github") && within("workflows") => "runs on GitHub after you push",
        ".gitlab-ci.yml" | "azure-pipelines.yml" | "jenkinsfile" | ".travis.yml" => {
            "runs on your build server after you push"
        }
        ".gitattributes" | ".gitmodules" | ".gitconfig" => {
            "changes what git does here and can bring in filters or other code"
        }
        "flake.nix" | "shell.nix" | "default.nix" => "runs when a nix shell opens here",
        ".mcp.json" | "rewind.toml" => "steers coding agents, which may start what it names",
        _ if within(".claude") || within(".cursor") || within(".codex") || within(".rewind") => {
            "steers coding agents, which may start what it names"
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::parse;

    fn of(path: &str, diff: &str) -> Vec<&'static str> {
        let c = Change {
            path: path.into(),
            kind: ChangeKind::Added,
            added: 1,
            removed: 0,
            by_shell: false,
        };
        risks(&c, parse(diff).first())
    }

    #[test]
    fn what_runs_by_itself_is_named() {
        for p in [
            ".git/hooks/pre-commit",
            ".husky/pre-push",
            ".envrc",
            ".vscode/tasks.json",
            "web/package.json",
            "Makefile",
            "sub/GNUmakefile",
            ".cargo/config.toml",
            ".CARGO/config",
            "build.rs",
            ".github/workflows/x.yml",
        ] {
            assert_eq!(of(p, "").len(), 1, "{p}");
        }
        for p in [
            "src/main.rs",
            "config.toml",
            "README.md",
            "docs/hooks/use.md",
        ] {
            assert!(of(p, "").is_empty(), "{p}");
        }
    }

    #[test]
    fn modes_and_links() {
        let runs = "diff --git a/x b/x\nnew file mode 100755\n--- /dev/null\n+++ b/x\n@@ -0,0 +1 @@\n+hi\n";
        assert_eq!(of("x", runs), ["can be started as a program from now on"]);
        let link = |to: &str| {
            format!(
                "diff --git a/x b/x\nnew file mode 120000\n--- /dev/null\n+++ b/x\n@@ -0,0 +1 @@\n+{to}\n\\ No newline at end of file\n"
            )
        };
        assert!(of("x", &link("../.git/hooks"))[0].contains(".git"));
        assert!(of("x", &link("/etc"))[0].contains("out of the project"));
        assert!(of("x", &link("src")).is_empty());
    }
}
