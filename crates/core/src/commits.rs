//! What the agent did with git in its copy, and what of that is to come into the user's repository.

use crate::ChangeKind;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// What an apply could bring besides the files. Empty when the agent made no commits, branches or tags.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitPlan {
    /// The branch the user is on. None when no branch is checked out.
    pub branch: Option<String>,
    /// Those that this branch does not have yet, oldest first.
    pub commits: Vec<CommitInfo>,
    /// Where the branch would move to. None when it cannot, or there is nothing new for it.
    pub tip: Option<String>,
    /// Why the commits cannot be brought, and what to do instead.
    pub held: Option<String>,
    /// New branches and tags. They are only offered.
    pub refs: Vec<NewRef>,
    /// What else to know before saying yes, such as that nobody signed them.
    pub notes: Vec<String>,
}

impl CommitPlan {
    pub fn is_empty(&self) -> bool {
        *self == CommitPlan::default()
    }
    /// There is something to agree to.
    pub fn offers(&self) -> bool {
        self.tip.is_some() || !self.refs.is_empty()
    }
    /// Everything that a yes can mean: the commits, and with `refs` the new branches and tags too.
    pub fn take(&self, refs: bool) -> Take {
        let refs = self.refs.iter().filter(|_| refs);
        Take {
            tip: self.tip.clone(),
            refs: refs.map(|r| (r.name.clone(), r.tip.clone())).collect(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitInfo {
    pub id: String,
    /// Name and address.
    pub author: String,
    /// All of it. The first line is the subject.
    pub message: String,
    pub files: Vec<(PathBuf, ChangeKind)>,
}

impl CommitInfo {
    pub fn subject(&self) -> &str {
        self.message.lines().next().unwrap_or("")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewRef {
    /// In full, such as "refs/heads/feature".
    pub name: String,
    pub tip: String,
    /// The agent has it checked out and it goes on from where the user is. Taking it checks it out there, too.
    pub switch: bool,
    /// Those that the user has nowhere, oldest first.
    pub commits: Vec<CommitInfo>,
}

impl NewRef {
    /// Such as "branch feature" or "tag v1".
    pub fn title(&self) -> String {
        match self.name.strip_prefix("refs/tags/") {
            Some(tag) => format!("tag {tag}"),
            None => format!(
                "branch {}",
                self.name.strip_prefix("refs/heads/").unwrap_or(&self.name)
            ),
        }
    }
}

/// What the user agreed to, by the names and ids they were shown. Nothing else is brought.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Take {
    /// `CommitPlan::tip`. None leaves the branch where it is.
    pub tip: Option<String>,
    /// Names and tips of those in `CommitPlan::refs` that are wanted.
    #[serde(default)]
    pub refs: Vec<(String, String)>,
}

impl Take {
    pub fn is_empty(&self) -> bool {
        self.tip.is_none() && self.refs.is_empty()
    }
}

/// What an apply did in the user's repository.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Brought {
    /// None when no branch is checked out.
    pub branch: Option<String>,
    /// How many commits that branch got.
    pub commits: u32,
    /// Branches and tags that were made, as in `NewRef::title`.
    pub refs: Vec<String>,
    /// What was asked for and did not happen, why, and what to do.
    pub notes: Vec<String>,
}
