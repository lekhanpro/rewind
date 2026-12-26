//! Where workflows are kept: those that come with Rewind, the user's, the project's and those of plugins.

use crate::run::within;
use crate::script::{MAX_SCRIPT, Script, check_name};
use anyhow::{Context, Result, bail, ensure};
use rw_core::Action;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// The ones that come with Rewind.
pub const READY_MADE: [(&str, &str); 3] = [
    ("review.js", include_str!("../workflows/review.js")),
    ("migrate.js", include_str!("../workflows/migrate.js")),
    ("research.js", include_str!("../workflows/research.js")),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Owner {
    Rewind,
    User,
    Project,
    Plugin(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    pub path: PathBuf,
    pub owner: Owner,
}

/// Reads the folders each time it is asked, which takes well under a millisecond, so there is nothing to refresh.
#[derive(Clone, Debug, Default)]
pub struct Library {
    /// The first has the most say.
    pub folders: Vec<Folder>,
    /// Scripts named by path have to be in here or in one of the folders.
    pub project: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct Found {
    /// What the user types and `workflow()` takes. A project's file whose name is taken is `project:name`, and those of
    /// plugins are always `plugin:name`.
    pub name: String,
    pub owner: Owner,
    pub script: Script,
    /// None for those that come with Rewind.
    pub path: Option<PathBuf>,
}

impl Library {
    /// The usual folders. `config` is Rewind's own, such as `~/.config/rewind`.
    pub fn new(project: &Path, home: &Path, config: &Path) -> Library {
        let folder = |path: PathBuf, owner| Folder { path, owner };
        let mut folders = vec![
            folder(config.join("workflows"), Owner::User),
            folder(home.join(".claude/workflows"), Owner::User),
        ];
        // Up to the top of the repository, the nearest first.
        let top = project
            .ancestors()
            .position(|p| p.join(".git").exists())
            .unwrap_or(0);
        for above in project
            .ancestors()
            .take(top + 1)
            .filter(|p| *p != home || *p == project)
        {
            folders.push(folder(above.join(".rewind/workflows"), Owner::Project));
            folders.push(folder(above.join(".claude/workflows"), Owner::Project));
        }
        Library {
            folders,
            project: Some(project.into()),
        }
    }

    pub fn add_plugin(&mut self, name: &str, path: impl Into<PathBuf>) {
        self.folders.push(Folder {
            path: path.into(),
            owner: Owner::Plugin(name.into()),
        });
    }

    /// Everything there is, and what is wrong with files that were left out.
    pub fn list(&self) -> (Vec<Found>, Vec<String>) {
        let (mut found, mut wrong): (Vec<Found>, _) = (vec![], vec![]);
        for folder in &self.folders {
            let entries = std::fs::read_dir(&folder.path)
                .into_iter()
                .flatten()
                .flatten();
            let mut files: Vec<_> = entries.map(|e| e.path()).filter(|p| is_script(p)).collect();
            files.sort();
            for path in files {
                match self.open(&path, &folder.owner) {
                    Ok(script) => add(&mut found, script, folder.owner.clone(), Some(path)),
                    Err(e) => wrong.push(format!("{}: {e:#}", path.display())),
                }
            }
        }
        for (file, source) in READY_MADE {
            let taken =
                |f: &Found| f.name == file.trim_end_matches(".js") && f.owner == Owner::User;
            if !found.iter().any(taken) {
                let script = Script::parse(file, source).expect("tested");
                add(&mut found, script, Owner::Rewind, None);
            }
        }
        // Theirs would otherwise be started by somebody who means ours.
        let ours: Vec<_> = found
            .iter()
            .filter(|f| f.owner == Owner::Rewind)
            .map(|f| f.name.clone())
            .collect();
        for f in found
            .iter_mut()
            .filter(|f| f.owner == Owner::Project && ours.contains(&f.name))
        {
            f.name = format!("project:{}", f.name);
        }
        let mut names = std::collections::HashSet::new();
        found.retain(|f| names.insert(f.name.clone()));
        (found, wrong)
    }

    fn open(&self, path: &Path, owner: &Owner) -> Result<Script> {
        let project = self.project.as_deref().filter(|_| *owner == Owner::Project);
        if let Some(project) = project {
            let top = project
                .ancestors()
                .find(|p| p.join(".git").exists())
                .unwrap_or(project);
            ensure!(within(path, top), "it is a link that leaves the project");
        }
        let mut script = read(path)?;
        script.group = match owner {
            Owner::Project => Some("project".into()),
            Owner::Plugin(name) => Some(name.clone()),
            _ => None,
        };
        Ok(script)
    }

    pub fn find(&self, name: &str) -> Result<Found> {
        let (found, wrong) = self.list();
        let names: Vec<_> = found.iter().map(|f| f.name.clone()).collect();
        if let Some(found) = found.into_iter().find(|f| f.name == name) {
            return Ok(found);
        }
        let file = format!("{name}.js");
        match wrong.into_iter().find(|w| w.contains(&file)) {
            Some(wrong) => bail!("The workflow `{name}` cannot be used. {wrong}"),
            None => bail!(
                "There is no workflow `{name}`. There are: {}.",
                names.join(", ")
            ),
        }
    }

    /// A script by its path, as far as scripts may be read from there.
    pub fn at(&self, path: &Path) -> Result<Script> {
        let path = match &self.project {
            Some(project) => project.join(path),
            None => path.into(),
        };
        let folder = self.folders.iter().find(|f| within(&path, &f.path));
        let inside = folder.is_some() || self.project.as_deref().is_some_and(|p| within(&path, p));
        ensure!(
            inside && is_script(&path),
            "{} is not a script in the project or in a folder for workflows",
            path.display()
        );
        let owner = folder.map_or(Owner::Project, |f| f.owner.clone());
        self.open(&path, &owner)
    }

    /// For `workflow()` in a script from `group`.
    pub(crate) fn inner(&self, which: &str, path: bool, group: Option<&str>) -> Result<Script> {
        if path {
            return self.at(Path::new(which));
        }
        let own = group.and_then(|g| self.find(&format!("{g}:{which}")).ok());
        match own {
            Some(own) => Ok(own.script),
            None => self.find(which).map(|f| f.script),
        }
    }

    /// For the list of what can be typed after a slash.
    pub fn actions(&self) -> Vec<Action> {
        let action = |f: Found| Action {
            name: f.name,
            about: f.script.meta.description,
            args: "<input>".into(),
            source: "workflow".into(),
        };
        self.list().0.into_iter().map(action).collect()
    }

    /// One line for each, for the model.
    pub fn note(&self) -> String {
        let line = |f: &Found| {
            let when = f
                .script
                .meta
                .when
                .as_deref()
                .unwrap_or(&f.script.meta.description);
            let when: String = when
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(200)
                .collect();
            format!("- {}: {when}", f.name)
        };
        self.list()
            .0
            .iter()
            .take(40)
            .map(line)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Keeps a script as `<name>.js` in the first folder of the user or the project, and returns where. A file that is
    /// already there is only replaced when `replace` is set.
    pub fn save(&self, script: &Script, owner: &Owner, replace: bool) -> Result<PathBuf> {
        check_name(&script.meta.name)?;
        let folder = self.folders.iter().find(|f| f.owner == *owner);
        let folder = &folder.context("There is no folder to keep it in")?.path;
        let path = folder.join(format!("{}.js", script.meta.name));
        let is_link = |p: &Path| p.symlink_metadata().is_ok_and(|m| m.is_symlink());
        // A project could send the file somewhere else. The user's own folders may well be links.
        let above = folder.parent().filter(|_| *owner == Owner::Project);
        for p in above
            .into_iter()
            .chain(above.map(|_| &**folder))
            .chain([&*path])
        {
            ensure!(
                !is_link(p),
                "{} is a link, so nothing was written",
                p.display()
            );
        }
        ensure!(
            replace || !path.exists(),
            "{} is already there",
            path.display()
        );
        std::fs::create_dir_all(folder)?;
        // A name nobody can know, and only for a file that was not there: a link laid out for it is never followed.
        let new = tempfile::Builder::new()
            .prefix(".new-")
            .permissions(std::fs::Permissions::from_mode(0o666))
            .tempfile_in(folder);
        let mut new = new.with_context(|| format!("Cannot write in {}", folder.display()))?;
        new.write_all(script.source.as_bytes())?;
        let kept = match replace {
            true => new.persist(&path),
            false => new.persist_noclobber(&path),
        };
        kept.map_err(|e| e.error)
            .with_context(|| format!("Cannot write {}", path.display()))?;
        Ok(path)
    }
}

fn add(found: &mut Vec<Found>, script: Script, owner: Owner, path: Option<PathBuf>) {
    let mut name = script.meta.name.clone();
    match &owner {
        Owner::Plugin(plugin) => name = format!("{plugin}:{name}"),
        Owner::Project
            if found
                .iter()
                .any(|f| f.name == name && f.owner == Owner::User) =>
        {
            name = format!("project:{name}");
        }
        _ => {}
    }
    found.push(Found {
        name,
        owner,
        script,
        path,
    });
}

fn is_script(path: &Path) -> bool {
    let hidden = path
        .file_name()
        .is_some_and(|n| n.as_encoded_bytes().starts_with(b"."));
    !hidden && path.extension().is_some_and(|e| e == "js" || e == "mjs") && path.is_file()
}

fn read(path: &Path) -> Result<Script> {
    let size = path.metadata()?.len();
    ensure!(size <= MAX_SCRIPT as u64, "it is too long");
    let source = std::fs::read_to_string(path)?;
    let file = path.file_name().unwrap_or_default().to_string_lossy();
    Ok(Script::parse(&file, &source)?)
}

/// What was typed after the name of a workflow. JSON is taken as such, anything else is text.
pub fn typed(text: &str) -> Option<serde_json::Value> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let json = text.starts_with(['[', '{', '"']);
    let value = json.then(|| serde_json::from_str(text).ok()).flatten();
    Some(value.unwrap_or_else(|| text.into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn put(dir: &Path, name: &str, about: &str) {
        std::fs::create_dir_all(dir).unwrap();
        let text =
            format!("export const meta = {{ name: '{name}', description: '{about}' }}\nreturn 1");
        std::fs::write(dir.join(format!("{name}.js")), text).unwrap();
    }

    fn names(l: &Library) -> Vec<String> {
        l.list().0.into_iter().map(|f| f.name).collect()
    }

    #[test]
    fn finds_workflows_and_keeps_owners_apart() {
        let t = tempfile::tempdir().unwrap();
        let top = t.path().canonicalize().unwrap();
        let (home, repo) = (top.join("home"), top.join("repo"));
        let project = repo.join("app");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        let mut l = Library::new(&project, &home, &home.join(".config/rewind"));
        assert_eq!(names(&l), ["review", "migrate", "research"]);

        put(&home.join(".config/rewind/workflows"), "mine", "user");
        put(&home.join(".claude/workflows"), "claude", "user");
        put(&project.join(".rewind/workflows"), "mine", "project");
        put(&project.join(".rewind/workflows"), "review", "project");
        put(&repo.join(".claude/workflows"), "deploy", "project");
        put(&top.join("plugin"), "deploy", "plugin");
        put(&top.join(".rewind/workflows"), "outside", "nobody");
        std::fs::write(repo.join(".claude/workflows/bad.js"), "nonsense").unwrap();
        std::os::unix::fs::symlink(
            top.join(".rewind/workflows/outside.js"),
            repo.join(".claude/workflows/link.js"),
        )
        .unwrap();
        l.add_plugin("acme", top.join("plugin"));
        assert_eq!(
            names(&l),
            [
                "mine",
                "claude",
                "project:mine",
                "project:review",
                "deploy",
                "acme:deploy",
                "review",
                "migrate",
                "research"
            ]
        );
        let wrong = l.list().1;
        assert_eq!(wrong.len(), 2, "{wrong:?}");
        assert!(
            l.find("bad")
                .unwrap_err()
                .to_string()
                .contains("starts with `export const meta")
        );
        assert!(
            l.find("link")
                .unwrap_err()
                .to_string()
                .contains("leaves the project")
        );
        assert!(
            l.find("nope")
                .unwrap_err()
                .to_string()
                .contains("There are: mine, claude")
        );

        // The user's own takes the place of ours.
        put(&home.join(".claude/workflows"), "review", "better");
        assert_eq!(l.find("review").unwrap().script.meta.description, "better");
        assert_eq!(
            l.find("project:review").unwrap().script.meta.description,
            "project"
        );
        // A script from the project means the project's.
        assert_eq!(
            l.inner("mine", false, Some("project"))
                .unwrap()
                .meta
                .description,
            "project"
        );
        assert_eq!(
            l.inner("mine", false, None).unwrap().meta.description,
            "user"
        );
        assert_eq!(
            l.inner("deploy", false, Some("acme"))
                .unwrap()
                .meta
                .description,
            "plugin"
        );

        assert!(l.at(Path::new(".rewind/workflows/mine.js")).is_ok());
        assert!(l.at(&home.join(".claude/workflows/claude.js")).is_ok());
        for no in [
            "../../.rewind/workflows/outside.js",
            "/etc/passwd",
            "missing.js",
        ] {
            assert!(l.at(Path::new(no)).is_err(), "{no}");
        }
        assert!(
            l.actions()
                .iter()
                .any(|a| a.name == "acme:deploy" && a.source == "workflow")
        );
        assert!(l.note().contains("- claude: user"));
    }

    #[test]
    fn saves_without_following_links() {
        let t = tempfile::tempdir().unwrap();
        let project = t.path().join("p");
        std::fs::create_dir_all(project.join(".rewind")).unwrap();
        let l = Library::new(&project, &t.path().join("home"), &t.path().join("config"));
        let script = Script::parse("x.js", READY_MADE[0].1).unwrap();
        let path = l.save(&script, &Owner::Project, false).unwrap();
        assert_eq!(path, project.join(".rewind/workflows/review.js"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), READY_MADE[0].1);
        assert!(
            l.save(&script, &Owner::Project, false)
                .unwrap_err()
                .to_string()
                .contains("already there")
        );
        l.save(&script, &Owner::Project, true).unwrap();
        std::fs::remove_dir_all(project.join(".rewind/workflows")).unwrap();
        std::os::unix::fs::symlink(t.path(), project.join(".rewind/workflows")).unwrap();
        assert!(
            l.save(&script, &Owner::Project, true)
                .unwrap_err()
                .to_string()
                .contains("is a link")
        );
        assert!(!t.path().join("review.js").exists());

        // Links in the place of files that writing could go through on the way.
        let (folder, precious) = (project.join(".rewind/workflows"), t.path().join(".bashrc"));
        std::fs::remove_file(&folder).unwrap();
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(&precious, "precious").unwrap();
        for name in [".review.new", ".review.js.new", ".review.tmp", "review.new"] {
            std::os::unix::fs::symlink(&precious, folder.join(name)).unwrap();
        }
        let path = l.save(&script, &Owner::Project, false).unwrap();
        assert_eq!(std::fs::read_to_string(&precious).unwrap(), "precious");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), READY_MADE[0].1);
        // Others in the project can read it, and nothing is left behind.
        assert_ne!(path.metadata().unwrap().permissions().mode() & 0o044, 0);
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 5);
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&precious, &path).unwrap();
        for replace in [false, true] {
            assert!(l.save(&script, &Owner::Project, replace).is_err());
        }
        assert_eq!(std::fs::read_to_string(&precious).unwrap(), "precious");
        assert!(l.save(&script, &Owner::User, false).is_ok());
    }

    #[test]
    fn typed_input() {
        assert_eq!(typed("  "), None);
        assert_eq!(typed("src/a b"), Some("src/a b".into()));
        assert_eq!(typed("[1, 2]"), Some(json!([1, 2])));
        assert_eq!(typed("[wip] fix it"), Some("[wip] fix it".into()));
        assert_eq!(typed("42"), Some("42".into()));
    }
}
