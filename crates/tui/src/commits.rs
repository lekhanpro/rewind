//! Commits, branches and tags of the agent on the page of an apply. The plan of them comes just before that of the
//! files.

use crate::{
    app::{App, Page, Ruling},
    clean::{clean, visible_name},
    row::{Row, styled, wrap},
};
use rw_core::*;

/// Files listed for one commit. All of them are in the plan below, unless a later commit undid them.
const FILES: usize = 12;

fn commits(n: usize) -> String {
    match n {
        1 => "1 commit".into(),
        n => format!("{n} commits"),
    }
}

impl App {
    /// The plan for the page that is open, if it is about all files.
    pub(crate) fn commit_plan(&self) -> Option<&CommitPlan> {
        let Some(Page::Review { step, out, .. }) = &self.page else {
            return None;
        };
        let (of, plan) = self.commits.as_ref()?;
        (of == step && out.is_empty()).then_some(plan)
    }

    /// Whether everything goes along, as commits need all their files.
    fn whole(&self) -> bool {
        matches!(&self.page, Some(Page::Review { plan: Some(p), .. }) if p.conflicts.is_empty())
    }

    /// The answers that a plan with commits adds. The one for the files alone is told apart then.
    pub(crate) fn commit_rulings(&self, list: &mut Vec<(Ruling, String)>) {
        let Some(plan) = self.commit_plan().filter(|p| p.offers() && self.whole()) else {
            return;
        };
        let files = list.iter().any(|r| r.0 == Ruling::Apply);
        let mut new = vec![];
        if plan.tip.is_some() {
            let n = commits(plan.commits.len());
            let and = if files { ", with" } else { ", bring" };
            new.push((Ruling::Commits, format!("Yes{and} {n}")));
        }
        if !plan.refs.is_empty() {
            let mut names: Vec<_> = (plan.refs.iter().take(3))
                .map(|r| visible_name(&r.title()))
                .collect();
            if plan.refs.len() > 3 {
                names.push(format!("{} more", plan.refs.len() - 3));
            }
            let with = match plan.tip {
                Some(_) => format!("{} and ", commits(plan.commits.len())),
                None => String::new(),
            };
            let on = plan.refs.iter().find(|r| r.switch);
            let on = on.map_or("", |_| ", and check it out");
            let line = format!("Yes, with {with}the new {}{on}", names.join(", "));
            new.push((Ruling::Refs, line));
        }
        for (ruling, text) in list.iter_mut() {
            if *ruling == Ruling::Apply {
                *text = "Yes, but only the files".into();
            }
        }
        new.append(list);
        if !new.iter().any(|r| r.0 == Ruling::No) {
            new.push((Ruling::No, "No".into()));
        }
        *list = new;
    }

    /// What the question on the page is about besides files.
    pub(crate) fn commit_question(&self, files: usize) -> Option<String> {
        let plan = self.commit_plan().filter(|p| p.offers() && self.whole())?;
        let what = match (&plan.tip, plan.commits.len()) {
            (Some(_), n) => format!("{} for {}", commits(n), on(plan)),
            (None, _) => "what the agent made with git".into(),
        };
        Some(match files {
            0 => format!("Bring {what}?"),
            1 => format!("Apply 1 file and {what}?"),
            n => format!("Apply {n} files and {what}?"),
        })
    }

    /// Yes to the commits, and to the new branches and tags if `refs`.
    pub(crate) fn agree_commits(&mut self, refs: bool) {
        let Some(take) = self.commit_plan().map(|p| p.take(refs)) else {
            return;
        };
        if let Some(Page::Review { step, sent, .. }) = &mut self.page
            && !*sent
        {
            *sent = true;
            let step = *step;
            self.outbox.push(Command::ApplyWith { step, take });
        }
    }

    /// What an apply did besides the files, for the line that says so. What did not work is left on the screen.
    pub(crate) fn tell_brought(&mut self) -> String {
        let Some(b) = self.brought.take() else {
            return String::new();
        };
        let mut out = String::new();
        if b.commits > 0 {
            let on = b.branch.as_deref().unwrap_or("HEAD");
            out = format!(
                " and {} to {}",
                commits(b.commits as usize),
                visible_name(on)
            );
        }
        if !b.refs.is_empty() {
            out += &format!(", made {}", visible_name(&b.refs.join(", ")));
        }
        out
    }
}

fn on(plan: &CommitPlan) -> String {
    visible_name(plan.branch.as_deref().unwrap_or("HEAD"))
}

/// Above the files on the page.
pub(crate) fn rows(app: &App, w: usize) -> Vec<Row> {
    let t = &app.theme;
    let mut out = vec![];
    let Some(plan) = app.commit_plan() else {
        let there = matches!((&app.page, &app.commits), (Some(Page::Review { step, .. }), Some((s, _))) if step == s);
        if there {
            out.push(Row::default());
            out.push(Row::text(
                "The commits stay behind, as not all files are chosen",
                t.dim(),
            ));
        }
        return out;
    };
    let text = |out: &mut Vec<Row>, text: &str, style, by: u16| {
        let lines = wrap(
            &styled(text, style),
            w.saturating_sub(by as usize),
            "",
            "  ",
            style,
        );
        out.extend(lines.into_iter().map(|r| r.indent(by)));
    };
    let one = |out: &mut Vec<Row>, c: &CommitInfo| {
        let id = c.id.get(..9).unwrap_or(&c.id);
        text(
            out,
            &format!("{id}  {}", visible_name(c.subject())),
            t.text(),
            2,
        );
        let mut body = c.message.lines().skip(1).filter(|l| !l.trim().is_empty());
        for line in body.by_ref().take(8) {
            text(out, &visible_name(line), t.dim(), 4);
        }
        let mut files: Vec<_> = (c.files.iter().take(FILES))
            .map(|(p, k)| {
                let sign = match k {
                    ChangeKind::Added => '+',
                    ChangeKind::Deleted => '-',
                    ChangeKind::Modified => '~',
                };
                format!("{sign}{}", visible_name(&p.to_string_lossy()))
            })
            .collect();
        if c.files.len() > FILES {
            files.push(format!("and {} more", c.files.len() - FILES));
        }
        let by = visible_name(&c.author);
        text(out, &format!("{by}  {}", files.join("  ")), t.faint(), 4);
    };
    if !plan.commits.is_empty() {
        out.push(Row::default());
        let n = commits(plan.commits.len());
        let head = match plan.tip {
            Some(_) => format!("{n} would go to {}:", on(plan)),
            None => format!("{n} of the agent:"),
        };
        text(&mut out, &head, t.strong(), 0);
        for c in &plan.commits {
            one(&mut out, c);
        }
    }
    if let Some(held) = &plan.held {
        out.push(Row::default());
        for line in clean(held).lines() {
            text(&mut out, line, ratatui::style::Style::new().fg(t.gone), 0);
        }
    }
    for new in &plan.refs {
        out.push(Row::default());
        let what = match new.commits.len() {
            0 => String::new(),
            n => format!(" with {}", commits(n)),
        };
        let head = format!("New {}{what}, if you want it", visible_name(&new.title()));
        text(&mut out, &head, t.strong(), 0);
        // The same ones may be above already.
        for c in new.commits.iter().filter(|c| !plan.commits.contains(c)) {
            one(&mut out, c);
        }
    }
    for note in &plan.notes {
        out.push(Row::default());
        text(&mut out, &clean(note), t.dim(), 0);
    }
    out
}
