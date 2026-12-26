//! The agent's commits in the card of an apply.

use crate::text::{code, one_line};
use rw_core::{Brought, CommitInfo, CommitPlan};

const MOST: usize = 20;

pub(crate) fn count(n: usize) -> String {
    match n {
        1 => "1 commit".into(),
        n => format!("{n} commits"),
    }
}

fn lines(commits: &[CommitInfo]) -> String {
    let line = |c: &CommitInfo| {
        let names = c.files.iter().take(8).map(|f| code(&f.0.to_string_lossy()));
        let mut names: Vec<_> = names.collect();
        if c.files.len() > 8 {
            names.push(format!("and {} more", c.files.len() - 8));
        }
        let what = one_line(c.subject(), 120);
        let who = one_line(&c.author, 80);
        format!(
            "- {}, by {}: {}\n",
            code(&what),
            code(&who),
            names.join(", ")
        )
    };
    let mut out: String = commits.iter().take(MOST).map(line).collect();
    if commits.len() > MOST {
        out += &format!("- and {} more\n", commits.len() - MOST);
    }
    out
}

/// What the user sees before they agree.
pub(crate) fn shown(plan: &CommitPlan) -> String {
    let mut out = String::new();
    if plan.tip.is_some() {
        let on = plan.branch.as_deref().unwrap_or("HEAD");
        out += &format!(
            "\n{} would go to {}:\n\n",
            count(plan.commits.len()),
            code(on)
        );
        out += &lines(&plan.commits);
    }
    for new in &plan.refs {
        let title = code(&new.title());
        out += &format!(
            "\nThe agent made the {title}. It stays in this session; `/apply` in `rewind` can bring it.\n"
        );
    }
    for note in plan.held.iter().chain(&plan.notes) {
        out += &format!("\n{}\n", one_line(note, 1000));
    }
    out
}

pub(crate) fn told(brought: &Brought) -> String {
    let mut out = String::new();
    if brought.commits > 0 {
        let on = brought.branch.as_deref().unwrap_or("HEAD");
        out = format!(" {} went to {}.", count(brought.commits as usize), code(on));
    }
    for note in &brought.notes {
        out += &format!(" {}", one_line(note, 1000));
    }
    out
}
