use crate::read::show;
use anyhow::{Context, Result, ensure};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Whose file it is. A project's files may come from anyone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    User,
    Project,
}

impl Origin {
    /// For names such as `project:deploy`.
    pub fn word(self) -> &'static str {
        match self {
            Origin::User => "user",
            Origin::Project => "project",
        }
    }
}

/// The folders everything is found in.
#[derive(Clone, Debug)]
pub struct Places {
    /// Canonical.
    pub project: PathBuf,
    pub home: PathBuf,
    /// Usually `~/.config/rewind`.
    pub config: PathBuf,
    /// Usually `~/.local/share/rewind`. Approvals and memory live here, never in the project.
    pub data: PathBuf,
    /// Plugins that are switched on.
    pub packs: crate::Packs,
    /// The project first, then the folders above it up to the top of its git repository.
    pub(crate) roots: Vec<PathBuf>,
}

impl Places {
    /// All but `project` may be missing. Fails when the project could write its own approvals.
    pub fn new(
        project: impl AsRef<Path>,
        home: impl Into<PathBuf>,
        config: impl Into<PathBuf>,
        data: impl Into<PathBuf>,
    ) -> Result<Places> {
        let project = project.as_ref();
        let project = project
            .canonicalize()
            .with_context(|| format!("cannot open {}", show(project)))?;
        let (home, config, data) = (home.into(), config.into(), data.into());
        let home = home.canonicalize().unwrap_or(home);
        ensure!(
            data.is_absolute(),
            "the data folder must be an absolute path"
        );
        ensure!(
            !real(&data).starts_with(&project),
            "the data folder {} lies inside the project",
            show(&data)
        );
        let roots = roots(&project, &home, &data);
        Ok(Places {
            project,
            home,
            config,
            data,
            packs: Default::default(),
            roots,
        })
    }

    /// From HOME and the XDG variables. Relative ones are ignored, as the XDG rules say.
    pub fn from_env(project: impl AsRef<Path>) -> Result<Places> {
        let home = std::env::home_dir()
            .filter(|h| h.is_absolute())
            .context("cannot find your home folder; set HOME")?;
        let xdg = |var: &str, usual: &str| {
            let set = std::env::var_os(var).map(PathBuf::from);
            let set = set.filter(|p| p.is_absolute());
            set.unwrap_or_else(|| home.join(usual)).join("rewind")
        };
        let config = xdg("XDG_CONFIG_HOME", ".config");
        let data = xdg("XDG_DATA_HOME", ".local/share");
        Places::new(project, home, config, data)
    }

    /// Links in a project must stay below this.
    pub(crate) fn top(&self) -> &Path {
        self.roots.last().unwrap_or(&self.project)
    }

    pub(crate) fn fence(&self, origin: Origin) -> Option<&Path> {
        (origin == Origin::Project).then(|| self.top())
    }

    /// A name for this project that no other one has.
    pub(crate) fn key(&self) -> String {
        let hash = blake3::hash(self.project.as_os_str().as_encoded_bytes()).to_hex();
        let name = self.project.file_name().unwrap_or_default();
        let name = name.to_string_lossy();
        let name = name.chars().filter(|c| c.is_ascii_alphanumeric());
        format!("{}-{}", name.take(40).collect::<String>(), &hash[..16])
    }

    /// Shorter where it can be: relative to the project, or with `~`.
    pub(crate) fn short(&self, path: &Path) -> String {
        if let Ok(rel) = path.strip_prefix(&self.project) {
            return show(rel);
        }
        match path.strip_prefix(&self.home) {
            Ok(rel) => format!("~/{}", show(rel)),
            Err(_) => show(path),
        }
    }
}

/// The path with links resolved as far as it exists.
fn real(path: &Path) -> PathBuf {
    let mut missing = vec![];
    let mut at = path;
    loop {
        if let Ok(real) = at.canonicalize() {
            return missing.iter().rev().fold(real, |p, n| p.join(n));
        }
        let (Some(parent), Some(name)) = (at.parent(), at.file_name()) else {
            return path.into();
        };
        missing.push(name);
        at = parent;
    }
}

fn roots(project: &Path, home: &Path, data: &Path) -> Vec<PathBuf> {
    let alone = vec![project.to_path_buf()];
    let Ok(owner) = project.metadata().map(|m| m.uid()) else {
        return alone;
    };
    let mut out = vec![];
    for dir in project.ancestors().take(40) {
        if home.starts_with(dir) || dir.parent().is_none() || real(data).starts_with(dir) {
            break;
        }
        out.push(dir.to_path_buf());
        // One that somebody else put above us, in /tmp for example, does not count.
        if let Ok(git) = dir.join(".git").symlink_metadata() {
            return if git.uid() == owner { out } else { alone };
        }
    }
    alone
}
