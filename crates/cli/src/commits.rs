//! What `rewind run` says about the agent's commits.

use rw_core::{Brought, CommitInfo, CommitPlan};

fn count(n: usize) -> String {
    match n {
        1 => "1 commit".into(),
        n => format!("{n} commits"),
    }
}

fn lines(commits: &[CommitInfo]) -> impl Iterator<Item = String> {
    commits.iter().map(|c| {
        let id = c.id.get(..9).unwrap_or(&c.id);
        let s = if c.files.len() == 1 { "" } else { "s" };
        format!("  {id} {}  ({} file{s})", c.subject(), c.files.len())
    })
}

/// Before or instead of an apply.
pub fn planned(plan: &CommitPlan) -> Vec<String> {
    let mut out = vec![];
    if plan.held.is_none() && !plan.commits.is_empty() {
        let on = plan.branch.as_deref().unwrap_or("HEAD");
        out.push(format!("{} for {on}:", count(plan.commits.len())));
        out.extend(lines(&plan.commits));
    }
    for new in &plan.refs {
        out.push(match new.commits.len() {
            0 => format!("new {}", new.title()),
            n => format!("new {} with {}:", new.title(), count(n)),
        });
        out.extend(lines(&new.commits));
    }
    out.extend(plan.held.iter().chain(&plan.notes).cloned());
    out
}

/// After an apply. New branches and tags need a yes of their own, which nobody can give here.
pub fn brought(plan: &CommitPlan, brought: Option<&Brought>, session: &str) -> Vec<String> {
    let mut out = vec![];
    if let Some(b) = brought {
        if b.commits > 0 {
            let on = b.branch.as_deref().unwrap_or("HEAD");
            out.push(format!("brought {} to {on}", count(b.commits as usize)));
        }
        out.extend(b.notes.iter().cloned());
    }
    if !plan.refs.is_empty() {
        let names: Vec<_> = plan.refs.iter().map(|r| r.title()).collect();
        out.push(format!(
            "not brought: {}; to take {} open it with: rewind --session {session}, and type /apply",
            names.join(", "),
            if names.len() == 1 { "it" } else { "them" }
        ));
    }
    out
}
