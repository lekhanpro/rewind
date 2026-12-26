//! Whose version of a file counts. Every agent starts with the files as the agents before it left them. When it is done,
//! what it changed is taken over file by file. Where somebody else changed the same file in the meantime, the first
//! version stays and both are named.

use rw_core::{Change, ChangeKind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ops::Bound::{Excluded, Unbounded};
use std::path::{Path, PathBuf};

/// Names what an agent left behind, in the words of the one who runs agents, such as the number of its last step.
pub type Work = String;

/// A file an agent changed. The two sides are only compared, never shown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Touched {
    pub path: PathBuf,
    /// As the agent found it. None when it was not there.
    pub before: Option<String>,
    /// As it left it. None when it deleted it.
    pub after: Option<String>,
}

impl Touched {
    /// From the contents. `tag` tells apart what they do not, such as "x" for a program and "l" for a link.
    pub fn new(
        path: impl Into<PathBuf>,
        before: Option<(&[u8], &str)>,
        after: Option<(&[u8], &str)>,
    ) -> Self {
        let mark = |(data, tag): (&[u8], &str)| format!("{}{tag}", blake3::hash(data).to_hex());
        Self {
            path: path.into(),
            before: before.map(mark),
            after: after.map(mark),
        }
    }
}

/// Take this file from that work.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pick {
    pub path: PathBuf,
    /// None when the file is to be deleted.
    pub from: Option<Work>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conflict {
    pub path: PathBuf,
    /// Whose version counts. It came first.
    pub kept: String,
    /// Whose version was left out, and where to find it.
    pub other: String,
    pub work: Work,
    /// The file of `kept` that is in the way, when it has another path: one of the two is a file where the other is a
    /// folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_by: Option<PathBuf>,
}

/// Files as they are after some agents. What is not listed was never touched.
#[derive(Clone, Debug, Default)]
pub struct Files(BTreeMap<PathBuf, Version>);

#[derive(Clone, Debug, PartialEq)]
struct Version {
    mark: Option<String>,
    work: Work,
    by: String,
    /// Before the workflow.
    first: Option<String>,
}

impl Files {
    /// Leaves out what was put back to how it was.
    fn changed(&self) -> impl Iterator<Item = (&PathBuf, &Version)> {
        self.0.iter().filter(|(_, v)| v.mark != v.first)
    }

    pub fn picks(&self) -> Vec<Pick> {
        let picks = self.changed().map(|(path, v)| Pick {
            path: path.clone(),
            from: v.mark.is_some().then(|| v.work.clone()),
        });
        picks.collect()
    }

    /// What has changed against the start.
    pub fn changes(&self) -> Vec<Change> {
        let changes = self.changed().map(|(path, v)| Change {
            path: path.clone(),
            kind: match (&v.first, &v.mark) {
                (None, _) => ChangeKind::Added,
                (_, None) => ChangeKind::Deleted,
                _ => ChangeKind::Modified,
            },
            added: 0,
            removed: 0,
            by_shell: false,
        });
        changes.collect()
    }

    /// Files that are not as they were in `then`.
    pub fn since(&self, then: &Files) -> Vec<PathBuf> {
        let mark = |files: &Files, path, v: &Version| {
            files
                .0
                .get(path)
                .map_or(v.first.clone(), |v| v.mark.clone())
        };
        let new = self
            .0
            .iter()
            .filter(|(path, v)| v.mark != mark(then, *path, v));
        new.map(|(path, _)| path.clone()).collect()
    }

    /// The same for the same files, whoever made them.
    pub fn mark(&self) -> String {
        let mut hash = blake3::Hasher::new();
        for (path, v) in self.changed() {
            hash.update(path.as_os_str().as_encoded_bytes());
            hash.update(&[0, v.mark.is_some().into()]);
            hash.update(v.mark.as_deref().unwrap_or_default().as_bytes());
            hash.update(&[0]);
        }
        hash.finalize().to_hex().to_string()
    }

    /// A file that cannot be there together with one at `path`, since one would have to be in the other.
    fn in_the_way(&self, path: &Path) -> Option<(&PathBuf, &Version)> {
        let there = |(_, v): &(&PathBuf, &Version)| v.mark.is_some();
        let above = path.ancestors().skip(1);
        let above = above.filter_map(|p| self.0.get_key_value(p)).find(there);
        // What is in a folder comes right behind it.
        let below = self.0.range::<Path, _>((Excluded(path), Unbounded));
        let mut below = below.take_while(|(p, _)| p.starts_with(path));
        above.or_else(|| below.find(there))
    }

    /// Takes over what `by` did.
    pub fn add(&mut self, by: &str, work: &str, touched: &[Touched]) -> Vec<Conflict> {
        let mut conflicts = vec![];
        // First what goes, as it can make room for a folder or be one that becomes a file.
        let (gone, there): (Vec<_>, Vec<_>) = touched
            .iter()
            .filter(|t| t.before != t.after)
            .partition(|t| t.after.is_none());
        for t in gone.into_iter().chain(there) {
            let now = self.0.get(&t.path);
            // A file nobody has touched is as this agent found it.
            let mark = now.map_or(&t.before, |v| &v.mark);
            if *mark == t.after {
                continue;
            }
            if let Some(now) = now.filter(|v| v.mark != t.before) {
                conflicts.push(Conflict {
                    path: t.path.clone(),
                    kept: now.by.clone(),
                    other: by.into(),
                    work: work.into(),
                    blocked_by: None,
                });
                continue;
            }
            if let Some((file, theirs)) = self.in_the_way(&t.path).filter(|_| t.after.is_some()) {
                conflicts.push(Conflict {
                    path: t.path.clone(),
                    kept: theirs.by.clone(),
                    other: by.into(),
                    work: work.into(),
                    blocked_by: Some(file.clone()),
                });
                continue;
            }
            self.set(&t.path, t.before.clone(), t.after.clone(), work, by);
        }
        conflicts
    }

    fn set(
        &mut self,
        path: &Path,
        before: Option<String>,
        mark: Option<String>,
        work: &str,
        by: &str,
    ) {
        let first = self.0.get(path).map_or(before, |v| v.first.clone());
        let version = Version {
            mark,
            work: work.into(),
            by: by.into(),
            first,
        };
        self.0.insert(path.into(), version);
    }

    /// Takes over what happened on a branch that began as a copy of `fork`.
    pub fn join(&mut self, branch: &Files, fork: &Files) -> Vec<Conflict> {
        let mut conflicts = vec![];
        let (gone, there): (Vec<_>, Vec<_>) = branch.0.iter().partition(|(_, v)| v.mark.is_none());
        for (path, theirs) in gone.into_iter().chain(there) {
            let mark = |files: &Files| {
                files
                    .0
                    .get(path)
                    .map_or(theirs.first.clone(), |v| v.mark.clone())
            };
            let (then, ours) = (mark(fork), mark(self));
            if theirs.mark == then || theirs.mark == ours {
                continue;
            }
            if ours != then {
                conflicts.push(Conflict {
                    path: path.clone(),
                    kept: self.0.get(path).map(|v| v.by.clone()).unwrap_or_default(),
                    other: theirs.by.clone(),
                    work: theirs.work.clone(),
                    blocked_by: None,
                });
                continue;
            }
            if let Some((file, ours)) = self.in_the_way(path).filter(|_| theirs.mark.is_some()) {
                conflicts.push(Conflict {
                    path: path.clone(),
                    kept: ours.by.clone(),
                    other: theirs.by.clone(),
                    work: theirs.work.clone(),
                    blocked_by: Some(file.clone()),
                });
                continue;
            }
            self.set(
                path,
                theirs.first.clone(),
                theirs.mark.clone(),
                &theirs.work,
                &theirs.by,
            );
        }
        conflicts
    }
}

/// Two rounds of work by the same agent as one.
pub fn after(first: Vec<Touched>, then: Vec<Touched>) -> Vec<Touched> {
    let mut all: BTreeMap<PathBuf, Touched> =
        first.into_iter().map(|t| (t.path.clone(), t)).collect();
    for t in then {
        all.entry(t.path.clone())
            .and_modify(|old| old.after = t.after.clone())
            .or_insert(t);
    }
    all.into_values().filter(|t| t.before != t.after).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(path: &str, before: &str, after: &str) -> Touched {
        let side = |s: &str| (!s.is_empty()).then(|| s.to_string());
        Touched {
            path: path.into(),
            before: side(before),
            after: side(after),
        }
    }

    fn picks(files: &Files) -> String {
        let picks = files.picks().into_iter().map(|p| {
            let from = p.from.unwrap_or("-".into());
            format!("{}:{from}", p.path.display())
        });
        picks.collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn later_agents_build_on_earlier_ones_and_parallel_ones_conflict() {
        let mut f = Files::default();
        assert!(
            f.add(
                "A",
                "1",
                &[t("a", "0", "1"), t("new", "", "n"), t("same", "s", "s")]
            )
            .is_empty()
        );
        // Began after A.
        assert!(
            f.add(
                "B",
                "2",
                &[t("a", "1", "2"), t("new", "n", ""), t("old", "o", "")]
            )
            .is_empty()
        );
        assert_eq!(picks(&f), "a:2 old:-");
        // Began before both.
        let conflicts = f.add(
            "C",
            "3",
            &[t("a", "0", "3"), t("c", "", "c"), t("old", "o", "")],
        );
        assert_eq!(picks(&f), "a:2 c:3 old:-");
        assert_eq!(conflicts.len(), 1);
        let c = &conflicts[0];
        assert_eq!(
            (c.path.to_str(), &*c.kept, &*c.other, &*c.work),
            (Some("a"), "B", "C", "3")
        );
        // The same change by two is none.
        assert!(f.add("D", "4", &[t("a", "0", "2")]).is_empty());
        let kinds: Vec<_> = f.changes().into_iter().map(|c| c.kind).collect();
        assert_eq!(
            kinds,
            [ChangeKind::Modified, ChangeKind::Added, ChangeKind::Deleted]
        );
    }

    #[test]
    fn putting_a_file_back_leaves_nothing() {
        let mut f = Files::default();
        f.add("A", "1", &[t("a", "0", "1")]);
        let mark = f.mark();
        f.add("B", "2", &[t("a", "1", "0")]);
        assert_ne!(mark, f.mark());
        assert_eq!(f.mark(), Files::default().mark());
        assert!(f.picks().is_empty() && f.changes().is_empty());
        // Began after A and before B.
        let conflicts = f.add("C", "3", &[t("a", "1", "3")]);
        assert_eq!((&*conflicts[0].kept, &*conflicts[0].other), ("B", "C"));
    }

    #[test]
    fn branches_join_once() {
        let mut trunk = Files::default();
        trunk.add("A", "1", &[t("a", "0", "1"), t("z", "0", "1")]);
        let fork = trunk.clone();
        let mut branch = fork.clone();
        branch.add(
            "B",
            "2",
            &[t("a", "1", "2"), t("b", "", "2"), t("z", "1", "0")],
        );
        trunk.add("C", "3", &[t("a", "1", "3"), t("c", "", "3")]);
        let conflicts = trunk.join(&branch, &fork);
        assert_eq!(conflicts.len(), 1);
        assert_eq!((&*conflicts[0].kept, &*conflicts[0].other), ("C", "B"));
        assert_eq!(picks(&trunk), "a:3 b:2 c:3");
    }

    #[test]
    fn a_file_and_a_folder_of_the_same_name_conflict() {
        let named = |conflicts: Vec<Conflict>| {
            let one = |c: Conflict| {
                let by = c.blocked_by.map(|p| p.display().to_string());
                let by = by.unwrap_or("itself".into());
                format!("{} of {}: {by} of {}", c.path.display(), c.other, c.kept)
            };
            conflicts.into_iter().map(one).collect::<Vec<_>>()
        };
        // Whoever comes first, and with something of nearly the same name between them.
        let mut f = Files::default();
        assert!(
            f.add("A", "1", &[t("notes", "", "n"), t("notes-old", "", "o")])
                .is_empty()
        );
        let conflicts = f.add("B", "2", &[t("notes/a/today.md", "", "t"), t("b", "", "b")]);
        assert_eq!(named(conflicts), ["notes/a/today.md of B: notes of A"]);
        assert_eq!(picks(&f), "b:2 notes:1 notes-old:1");
        let mut f = Files::default();
        f.add(
            "B",
            "2",
            &[t("notes/a/today.md", "", "t"), t("notes-old", "", "o")],
        );
        let conflicts = f.add("A", "1", &[t("notes", "", "n"), t("a", "", "a")]);
        assert_eq!(named(conflicts), ["notes of A: notes/a/today.md of B"]);
        assert_eq!(picks(&f), "a:1 notes/a/today.md:2 notes-old:2");

        // Somebody who began later can turn one into the other, and back.
        let into_folder = [t("notes", "n", ""), t("notes/x", "", "x")];
        let into_file = [t("notes", "", "n"), t("notes/x", "x", "")];
        let mut f = Files::default();
        f.add("A", "1", &[t("notes", "", "n")]);
        assert!(f.add("B", "2", &into_folder).is_empty());
        assert_eq!(picks(&f), "notes/x:2");
        assert!(f.add("C", "3", &into_file).is_empty());
        assert_eq!(picks(&f), "notes:3");

        // On a branch, too.
        let fork = f.clone();
        let mut branch = fork.clone();
        branch.add("D", "4", &into_folder);
        assert!(f.clone().join(&branch, &fork).is_empty());
        f.add("E", "5", &[t("notes", "n", "m")]);
        let conflicts = f.join(&branch, &fork);
        assert_eq!(
            named(conflicts),
            ["notes of D: itself of E", "notes/x of D: notes of E"]
        );
        assert_eq!(picks(&f), "notes:5");
    }

    #[test]
    fn two_rounds_count_as_one() {
        let all = after(
            vec![t("a", "0", "1"), t("b", "", "1")],
            vec![t("a", "1", "2"), t("b", "1", ""), t("c", "c", "d")],
        );
        assert_eq!(all, [t("a", "0", "2"), t("c", "c", "d")]);
        let x = Touched::new("p", Some((b"1", "")), Some((b"1", "x")));
        assert_ne!(x.before, x.after);
    }
}
