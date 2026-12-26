//! Plugins that are switched on. Each is a home folder of its own with the parts in it, read by the same code as the
//! user's files, and everything in it gets the name of the plugin in front: `plugin:skill`.

use crate::{Ext, Hooks, Origin, Places, agents, prompts};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, PoisonError, RwLock};

/// Name and folder of each. Shared by all copies of [`Places`], so that a change reaches a session that is open.
#[derive(Clone, Debug, Default)]
pub struct Packs(Arc<RwLock<Two>>);

#[derive(Debug, Default)]
struct Two {
    homes: Vec<(String, PathBuf)>,
    workflows: Vec<(String, PathBuf)>,
}

impl Packs {
    /// The home folder of each plugin, laid out like the user's.
    pub fn homes(&self) -> Vec<(String, PathBuf)> {
        let now = self.0.read().unwrap_or_else(PoisonError::into_inner);
        now.homes.clone()
    }

    /// Folders with the workflows of plugins, by the name of the plugin.
    pub fn workflows(&self) -> Vec<(String, PathBuf)> {
        let now = self.0.read().unwrap_or_else(PoisonError::into_inner);
        now.workflows.clone()
    }

    /// Counts from the next time the files are read.
    pub fn set(&self, homes: Vec<(String, PathBuf)>, workflows: Vec<(String, PathBuf)>) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = Two { homes, workflows };
    }
}

impl Places {
    /// The same project with the home of a plugin in the place of the user's. Nothing of the project is read.
    fn of_pack(&self, home: PathBuf) -> Places {
        Places {
            config: home.join("no-config"),
            home,
            roots: vec![],
            packs: Packs::default(),
            ..self.clone()
        }
    }
}

/// Adds the parts of all plugins to what the user and the project have.
pub(crate) fn add(ext: &mut Ext) {
    for (pack, home) in ext.places.packs.homes() {
        let places = ext.places.of_pack(home.clone());
        let full = |name: &str| format!("{pack}:{}", name.strip_prefix("user:").unwrap_or(name));
        let mut prompts = prompts::load(&places, &[], &mut ext.warnings);
        let mut agents = agents::load(&places, &mut ext.warnings);
        let named: HashSet<String> = agents.iter().map(|a| a.name.clone()).collect();
        for p in &mut prompts {
            p.name = full(&p.name);
            // The plugin means its own.
            p.agent = p.agent.take().map(|a| match named.contains(&a) {
                true => full(&a),
                false => a,
            });
        }
        for a in &mut agents {
            a.name = full(&a.name);
            for skill in &mut a.skills {
                if prompts.iter().any(|p| p.name == full(skill)) {
                    *skill = full(skill);
                }
            }
        }
        let mut taken: HashSet<String> = HashSet::new();
        prompts.retain(|p| taken.insert(p.name.clone()));
        ext.prompts.extend(prompts);
        ext.agents.extend(agents);
        let mut hooks = Hooks::load(&places, &mut ext.warnings);
        hooks
            .list
            .retain(|h| h.origin == Origin::User && h.file.starts_with(&home));
        ext.hooks.list.extend(hooks.list);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn the_parts_of_a_plugin_come_with_its_name_and_only_while_it_is_on() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().canonicalize().unwrap();
        let write = |path: &str, text: &str| {
            let path = at.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        write(
            "pack/.claude/skills/deploy/SKILL.md",
            "---\nname: deploy\ndescription: Ship it\nagent: checker\n---\nDo it in ${CLAUDE_PROJECT_DIR}",
        );
        write("pack/.claude/commands/help.md", "Say hello to $ARGUMENTS");
        write(
            "pack/.claude/agents/checker.md",
            "---\nname: checker\ndescription: Looks twice\nskills: deploy\n---\nLook.",
        );
        write(
            "pack/.claude/settings.json",
            r#"{"hooks": {"PostToolUse": [{"matcher": "Edit", "hooks": [{"command": "echo from the plugin"}]}]}}"#,
        );
        write(
            "project/.claude/settings.json",
            r#"{"hooks": {"PostToolUse": [{"hooks": [{"command": "echo from the project"}]}]}}"#,
        );
        write(
            "project/.claude/skills/mine/SKILL.md",
            "---\ndescription: Mine\n---\nx",
        );
        let places = Places::new(
            at.join("project"),
            at.join("home"),
            at.join("conf"),
            at.join("data"),
        )
        .unwrap();
        let before = Ext::load(places.clone());
        assert_eq!((before.prompts.len(), before.hooks.list().len()), (1, 1));

        places
            .packs
            .set(vec![("ship".into(), at.join("pack"))], vec![]);
        // The copy that an open session holds sees it as well.
        let ext = Ext::load(before.places.clone());
        let mut names: Vec<&str> = ext.prompts.iter().map(|p| p.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["mine", "ship:deploy", "ship:help"]);
        let deploy = ext.prompt("ship:deploy").unwrap();
        assert_eq!(deploy.agent.as_deref(), Some("ship:checker"));
        assert!(
            deploy
                .expand("")
                .unwrap()
                .contains(&*at.join("project").to_string_lossy())
        );
        assert_eq!(ext.agent("ship:checker").unwrap().skills, ["ship:deploy"]);
        let lines: Vec<String> = ext.hooks.list().iter().map(|h| h.line()).collect();
        assert_eq!(lines, ["echo from the project", "echo from the plugin"]);
        // It runs only after a yes, like every other hook.
        let trust = crate::Trust::open(&ext.places);
        let pending = ext.hooks.pending(&ext.places, &trust);
        assert_eq!(pending.len(), 2);
        // The yes may be given elsewhere, while a session is open.
        let other = crate::Trust::open(&ext.places);
        pending.iter().for_each(|a| other.record(a, true).unwrap());
        assert_eq!(ext.hooks.pending(&ext.places, &trust).len(), 2);
        trust.refresh();
        assert!(ext.hooks.pending(&ext.places, &trust).is_empty());

        places.packs.set(vec![], vec![]);
        assert_eq!(Ext::load(places).prompts.len(), 1);
    }
}
