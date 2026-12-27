//! Views that take the whole column for a while: help, everything that changed, and the review before files go into
//! the user's folder.

use crate::{
    app::{App, Aside, Page},
    clean::{fit, visible_name},
    popup::COMMANDS,
    review::{self, Spot},
    risk::risks,
    row::{Row, seen, styled, wrap},
    theme::Theme,
};
use ratatui::{style::Style, text::Span};
use rw_core::*;

pub fn rows(app: &App, w: usize) -> Vec<Row> {
    match &app.page {
        Some(Page::Help) => help(app, w),
        Some(Page::Diff { step }) => diff(app, *step, w),
        Some(Page::Report { title, text }) => report(title, text, w, &app.theme),
        Some(Page::Aside(a)) => aside(a, w, &app.theme),
        Some(Page::Review {
            plan: Some(p),
            out,
            picking: Some(at),
            ..
        }) => files(app, p, out, *at, w),
        Some(Page::Review {
            step, plan, error, ..
        }) => review(app, *step, plan.as_ref(), error.as_deref(), w),
        // It draws itself.
        Some(
            Page::Pets
            | Page::Usage
            | Page::Memory(_)
            | Page::Connect(_)
            | Page::Shelf(_)
            | Page::Terminal(_),
        )
        | None => vec![],
    }
}

fn named(app: &App, step: StepId) -> String {
    match app.tree.get(step) {
        Some(s) if s.kind != StepKind::Root => {
            let name = super::tape::title_of(app, step).replace(['`', '*', '"'], "");
            let name = name.trim_start_matches("▸ ");
            format!("step {step}, \"{}\"", fit(name.trim_end_matches('.'), 60))
        }
        _ => "the start".into(),
    }
}

fn title(text: &str, w: usize, t: &Theme) -> Row {
    Row::text(fit(text, w), t.strong())
}

/// The answer to a command. A line that is set in from the one above it says more about that one, so it stands back.
fn report(head: &str, text: &str, w: usize, t: &Theme) -> Vec<Row> {
    let w = w.min(100);
    let mut out = vec![title(head, w, t), Row::default()];
    let lines: Vec<&str> = text.trim_end().lines().collect();
    let inner = |l: &str| l.starts_with("  ") && !l.trim().is_empty();
    let nested = lines.iter().any(|l| inner(l));
    for l in lines {
        let deep = inner(l);
        // "Model     gemini-4": the name stands back behind what it is.
        if !deep
            && let Some((what, is)) = l.split_once("  ")
            && !what.is_empty()
            && !is.trim().is_empty()
        {
            let lead = l.len() - is.trim_start().len();
            let (first, rest) = (&l[..lead], " ".repeat(lead.min(w / 2)));
            out.extend(wrap(
                &coded(is.trim(), t.text(), t),
                w,
                first,
                &rest,
                t.faint(),
            ));
            continue;
        }
        let style = if nested && !deep { t.text() } else { t.dim() };
        let by = l.len() - l.trim_start().len();
        let by = by.min(w / 2);
        out.extend(
            wrap(&coded(l.trim_start(), style, t), w - by, "", "", style)
                .into_iter()
                .map(|r| r.indent(by as u16)),
        );
    }
    out
}

/// A line in which `code` has its colour and not its marks.
pub fn coded(line: &str, style: Style, t: &Theme) -> crate::row::Styled {
    let parts: Vec<&str> = line.split('`').collect();
    if parts.len().is_multiple_of(2) {
        return styled(line, style);
    }
    let parts = parts.into_iter().enumerate();
    parts
        .flat_map(|(i, part)| styled(part, if i % 2 == 1 { t.text() } else { style }))
        .collect()
}

/// A side question, its answer as far as it has come, and that it stays apart.
fn aside(a: &Aside, w: usize, t: &Theme) -> Vec<Row> {
    let w = w.min(100);
    let mut out = sentence(&a.question, t.strong(), w);
    out.push(Row::default());
    out.extend(crate::md::render(&a.text, w, t));
    let gap = |out: &mut Vec<Row>| {
        if !a.text.trim().is_empty() {
            out.push(Row::default());
        }
    };
    match (&a.error, &a.wait) {
        (Some(e), _) => {
            gap(&mut out);
            out.extend(sentence(e, Style::new().fg(t.gone), w));
        }
        (_, Some((_, why))) => out.extend(sentence(
            &format!("Waiting for the server: {why}"),
            t.dim(),
            w,
        )),
        _ if a.over => {
            gap(&mut out);
            let apart = "This stays out of the conversation, and the agent does not know of it.";
            out.extend(sentence(apart, t.faint(), w));
        }
        _ if a.text.is_empty() => out.push(Row::text("Thinking about it", t.dim())),
        _ => {}
    }
    out
}

fn diff(app: &App, step: StepId, w: usize) -> Vec<Row> {
    let t = &app.theme;
    let mut out = vec![
        title(
            &format!("Everything that changed up to {}", named(app, step)),
            w,
            t,
        ),
        Row::default(),
    ];
    let Some(files) = app.diffs.get(&(step, true)) else {
        out.push(Row::text("Reading the changes", t.dim()));
        return out;
    };
    if files.is_empty() {
        out.push(Row::text(
            "The files are as they were at the start.",
            t.dim(),
        ));
    }
    for (n, f) in files.iter().enumerate() {
        let count = |m| f.lines.iter().filter(|l| l.mark == m).count() as u32;
        let mut head = vec![Span::styled(visible_name(&f.path), t.strong())];
        head.extend(super::talk::counts(
            count(crate::diff::Mark::Added),
            count(crate::diff::Mark::Removed),
            t,
        ));
        let mut head = Row::new(head);
        head.spot = Some(Spot::File(n));
        out.push(head);
        let (rows, cut) = review::rows(app, step, n, f, w);
        out.extend(rows);
        if cut > 0 {
            out.push(Row::text(
                format!("{} more lines are not shown here", number(cut as u64)),
                Style::new().fg(t.gone),
            ));
        }
        out.push(Row::default());
    }
    out
}

fn sentence(text: &str, style: Style, w: usize) -> Vec<Row> {
    wrap(&styled(text, style), w, "", "", style)
}

/// The files of the review, to take or to leave out.
fn files(
    app: &App,
    plan: &ApplyPlan,
    out: &std::collections::HashSet<usize>,
    at: usize,
    w: usize,
) -> Vec<Row> {
    let t = &app.theme;
    let mut rows = vec![
        title("Which files should be applied?", w, t),
        Row::default(),
    ];
    for (i, c) in plan.changes.iter().enumerate() {
        let theirs = plan.conflicts.contains(&c.path);
        let mark = if theirs {
            "×  "
        } else if out.contains(&i) {
            "○  "
        } else {
            "●  "
        };
        let name = visible_name(&c.path.to_string_lossy());
        let style = if out.contains(&i) || theirs {
            t.faint()
        } else if i == at {
            t.strong()
        } else {
            t.text()
        };
        let mut row = Row::new(vec![
            Span::styled(
                mark,
                if out.contains(&i) || theirs {
                    t.faint()
                } else {
                    t.hot()
                },
            ),
            Span::styled(name, style),
        ]);
        row.spans.extend(super::talk::counts(c.added, c.removed, t));
        if theirs {
            row.spans.push(Span::styled(
                "  you changed it too",
                Style::new().fg(t.gone),
            ));
        }
        rows.push(if i == at {
            row.mark('▸', t.hot())
        } else {
            row
        });
    }
    rows
}

/// What the last test on the way to these files said. Nobody should have to remember that before a yes.
fn tested(app: &App, step: StepId, w: usize) -> Vec<Row> {
    let t = &app.theme;
    let Some(last) = app.result_for(step) else {
        return vec![Row::text("Not tested", t.dim())];
    };
    let (sign, word, color) = if last.verdict.ok {
        ("✓", "passed", t.pass)
    } else {
        ("✕", "failed", t.gone)
    };
    let when = if last.step == step {
        "at this step".to_string()
    } else {
        format!("at step {}", last.step)
    };
    let end = format!(" {word} {when}");
    let command = fit(&last.verdict.command, w.saturating_sub(end.len() + 2));
    let said = Row::text(format!("{sign} {command}{end}"), Style::new().fg(color));
    let since = Row::text("Not tested since the last change", t.dim());
    match (last.stale, last.verdict.ok) {
        (false, _) => vec![said],
        // A pass from before says little about these files, so it stands back.
        (true, true) => vec![since, Row::text(format!("{command}{end}"), t.faint())],
        (true, false) => vec![said, since],
    }
}

fn review(
    app: &App,
    step: StepId,
    plan: Option<&ApplyPlan>,
    error: Option<&str>,
    w: usize,
) -> Vec<Row> {
    let t = &app.theme;
    let red = Style::new().fg(t.gone);
    // The whole path, however long: this is where the files go.
    let mut out = sentence(
        &format!("Apply {} to {}", named(app, step), app.project),
        t.strong(),
        w,
    );
    if let Some(e) = error {
        out.push(Row::default());
        out.extend(sentence(e, red, w));
    }
    out.extend(tested(app, step, w));
    let Some(plan) = plan else {
        out.push(Row::default());
        out.push(Row::text("Comparing with your folder", t.dim()));
        return out;
    };
    let n = plan.changes.len();
    let (add, del) = plan.changes.iter().fold((0u32, 0u32), |a, c| {
        (a.0.saturating_add(c.added), a.1.saturating_add(c.removed))
    });
    let mut sum = vec![Span::styled(
        match n {
            0 => "Nothing would change; your folder already has all of this.".to_string(),
            1 => "1 file would change".to_string(),
            n => format!("{n} files would change"),
        },
        t.dim(),
    )];
    if n > 0 {
        sum.extend(super::talk::counts(add, del, t));
    }
    out.push(Row::new(sum));
    out.extend(crate::commits::rows(app, w));
    if !plan.conflicts.is_empty() {
        out.push(Row::default());
        out.extend(sentence(
            if plan.changes.iter().any(|c| !plan.conflicts.contains(&c.path)) {
                "You and the agent changed the same lines in these, so they are left out. Ask the agent to bring both \
                 together:"
            } else {
                "You and the agent changed the same lines here, so nothing can be applied. Ask the agent to bring both \
                 together:"
            },
            red,
            w,
        ));
        for p in &plan.conflicts {
            out.push(Row::text(visible_name(&p.to_string_lossy()), t.text()).indent(2));
        }
    }
    let files = app.diffs.get(&(step, true));
    let file = |c: &Change| {
        let p = c.path.to_string_lossy();
        files.and_then(|f| f.iter().enumerate().find(|(_, f)| f.path == p))
    };
    // What acts on its own comes before everything else.
    let bold = red.add_modifier(ratatui::style::Modifier::BOLD);
    let risky: Vec<_> = plan
        .changes
        .iter()
        .map(|c| (c, risks(c, file(c).map(|f| f.1))))
        .filter(|r| !r.1.is_empty())
        .collect();
    if !risky.is_empty() {
        out.push(Row::default());
        out.push(Row::text(
            if risky.len() == 1 {
                "Look twice at this one:"
            } else {
                "Look twice at these:"
            },
            bold,
        ));
        for (c, why) in &risky {
            let name = visible_name(&c.path.to_string_lossy());
            for w1 in why {
                let mut text = styled(&name, t.strong());
                text.extend(styled(&format!(" {w1}"), t.text()));
                out.extend(
                    wrap(&text, w.saturating_sub(2), "", "  ", red)
                        .into_iter()
                        .map(|r| r.indent(2)),
                );
            }
        }
    }
    // The commits have a part of their own.
    let told = app.commit_plan().is_some();
    let git = |p: &std::path::Path| told && p.as_os_str() == ".git";
    if plan.skipped.iter().any(|s| !git(&s.0)) {
        out.push(Row::default());
        out.push(Row::text("Left out:", t.dim()));
        for (p, why) in plan.skipped.iter().filter(|s| !git(&s.0)) {
            let text = format!(
                "{}  {}",
                visible_name(&p.to_string_lossy()),
                visible_name(why)
            );
            out.extend(
                wrap(
                    &styled(&text, t.dim()),
                    w.saturating_sub(2),
                    "",
                    "  ",
                    t.dim(),
                )
                .into_iter()
                .map(|r| r.indent(2)),
            );
        }
    }
    for (place, c) in plan.changes.iter().enumerate() {
        out.push(Row::default());
        let mut head = seen(&c.path.to_string_lossy(), t.strong(), t);
        let how = match c.kind {
            ChangeKind::Added => "  new",
            ChangeKind::Deleted => "  deleted",
            ChangeKind::Modified => "",
        };
        head.extend(styled(
            how,
            if c.kind == ChangeKind::Deleted {
                red
            } else {
                t.faint()
            },
        ));
        let mut row = Row::new(crate::row::spans(&head));
        row.spans.extend(super::talk::counts(c.added, c.removed, t));
        if c.by_shell {
            row.spans.push(Span::styled("  ◂ by a command", t.hot()));
        }
        row.spot = Some(Spot::File(place));
        out.push(row);
        match file(c) {
            Some((n, f)) => {
                let (rows, cut) = review::rows(app, step, n, f, w);
                out.extend(rows);
                if cut > 0 {
                    out.push(Row::text(
                        format!("{} more lines are not shown here", number(cut as u64)),
                        bold,
                    ));
                }
            }
            None if files.is_none() => out.push(Row::text("reading the change", t.faint())),
            None if c.path.to_string_lossy().ends_with('/') => {
                out.push(Row::text("an empty folder", t.faint()));
            }
            // Never let the user agree to something the page keeps quiet about.
            None => out.push(Row::text("its content cannot be shown here", bold)),
        }
    }
    out
}

/// How wide the names stand before what they mean.
const NAMES: usize = 22;

const KEYS: &[(&str, &[(&str, &str)])] = &[
    (
        "Writing",
        &[
            ("enter", "send, or queue it while it works"),
            ("enter twice", "send it to the running turn"),
            ("alt+enter  ctrl+j", "a new line"),
            ("↑ ↓", "earlier prompts"),
            ("ctrl+r", "search earlier prompts"),
            ("/  @  !  #", "command, file, shell, memory"),
            ("ctrl+v", "paste, pictures too"),
            ("ctrl+x ctrl+e", "write in your own editor"),
            ("ctrl+s", "put the draft aside, or bring it back"),
            ("ctrl+_", "undo typing"),
            ("shift+tab", "mode: ask, accept edits, auto, plan"),
        ],
    ),
    (
        "Questions",
        &[
            ("↑ ↓  1 2 3", "choose an answer"),
            ("enter", "give it"),
            ("esc", "no"),
        ],
    ),
    (
        "Time",
        &[
            ("←, when empty", "go back in time; so does esc esc"),
            ("← →", "one step"),
            ("↑ ↓", "another branch"),
            ("enter", "continue from there"),
            ("a  d  c", "apply, changes, check"),
            ("esc", "back to now"),
            ("ctrl+t", "keep the whole tape in view"),
        ],
    ),
    (
        "Looking",
        &[
            ("ctrl+o", "the full or the short version"),
            ("click", "open one line"),
            ("page up  page down", "read back"),
            ("ctrl+f", "find in the conversation"),
            ("mouse", "select to copy"),
            ("ctrl+g", "lanes of a race side by side"),
            ("alt+1 to 9", "watch one lane"),
            ("alt+c", "everybody at work"),
            ("esc", "stop"),
            ("ctrl+z", "back to the shell, fg returns"),
            ("ctrl+c twice", "leave"),
        ],
    ),
];

/// A command with its arguments, or without them when they are too long to stand in the column.
fn named_with(name: &str, args: &str) -> String {
    let all = format!("/{name} {args}");
    if all.chars().count() > 20 {
        format!("/{name}")
    } else {
        all.trim_end().into()
    }
}

const GROUPS: &[(&str, &[&str])] = &[
    (
        "Changes",
        &[
            "diff",
            "apply",
            "apply-only",
            "unapply",
            "check",
            "autocheck",
        ],
    ),
    (
        "Time and attempts",
        &["undo", "rewind", "race", "bisect", "goal", "loop"],
    ),
    (
        "Model",
        &[
            "model", "fallback", "effort", "mode", "plan", "connect", "helpers",
        ],
    ),
    (
        "Session",
        &[
            "new", "sessions", "rename", "find", "history", "compact", "copy", "export", "context",
            "cost", "status", "btw", "help", "quit",
        ],
    ),
    (
        "Agents and tools",
        &[
            "agents",
            "workflow",
            "guests",
            "jobs",
            "mcp",
            "plugins",
            "skills",
            "memory",
            "init",
            "hooks",
            "permissions",
            "diagnostics",
        ],
    ),
    ("Looks", &["theme", "pets", "vim"]),
];

fn help(app: &App, w: usize) -> Vec<Row> {
    let t = &app.theme;
    let table = |head: &str, list: Vec<(String, String)>| -> Vec<Row> {
        let mut rows = vec![Row::text(head.to_string(), t.strong())];
        for (k, what) in list {
            rows.push(Row::new(vec![
                Span::styled(format!("{k:<NAMES$}"), t.text()),
                Span::styled(fit(&what, w.saturating_sub(NAMES)), t.dim()),
            ]));
        }
        rows
    };
    let keys = KEYS.iter().map(|(h, l)| {
        let l = l
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        table(h, l)
    });
    let own: Vec<_> = app.keys.said().cloned().collect();
    let own = (!own.is_empty()).then(|| table("Your own keys", own));
    let known = |n: &str| COMMANDS.iter().any(|c| c.0 == n);
    let mut all: Vec<(String, (String, String))> = COMMANDS
        .iter()
        .map(|(n, a, b)| (n.to_string(), (named_with(n, a), b.to_string())))
        .collect();
    let (built, own_ones): (Vec<_>, Vec<_>) = app
        .actions
        .iter()
        .filter(|a| !known(&a.name))
        .partition(|a| matches!(a.source.as_str(), "built in" | ""));
    let named = |a: &&rw_core::Action| {
        (
            a.name.clone(),
            (named_with(&a.name, &a.args), a.about.clone()),
        )
    };
    all.extend(built.iter().map(named));
    let short = |l: Vec<(String, String)>| l.into_iter().map(|(k, v)| (fit(&k, 20), v)).collect();
    let mut commands: Vec<Row> = vec![];
    let mut group = |head: &str, list: Vec<(String, String)>| {
        if !list.is_empty() {
            if !commands.is_empty() {
                commands.push(Row::default());
            }
            commands.extend(table(head, short(list)));
        }
    };
    for (head, names) in GROUPS {
        let mut list = vec![];
        for n in *names {
            if let Some(i) = all.iter().position(|a| a.0 == *n) {
                list.push(all.remove(i).1);
            }
        }
        group(head, list);
    }
    group("More", all.into_iter().map(|a| a.1).collect());
    group(
        "Of this project and yours",
        own_ones.iter().map(|a| named(a).1).collect(),
    );
    let mut keys: Vec<Vec<Row>> = keys.collect();
    let looking = keys.pop().unwrap_or_default();
    keys.extend(own);
    let gap = || vec![Row::default()];
    let widest = |rows: &[Row]| rows.iter().map(Row::width).max().unwrap_or(0);
    let doing = keys.join(&Row::default());
    let all = [doing.clone(), gap(), looking.clone()].concat();
    // As many columns as fit without cutting a word.
    if widest(&all) + 6 + widest(&commands) <= w {
        beside(all, commands)
    } else if widest(&doing) + 4 + widest(&looking) <= w {
        [beside(doing, looking), gap(), commands].concat()
    } else {
        [all, gap(), commands].concat()
    }
}

fn beside(left: Vec<Row>, right: Vec<Row>) -> Vec<Row> {
    let half = left.iter().map(Row::width).max().unwrap_or(0) + 4;
    (0..left.len().max(right.len()))
        .map(|i| {
            let mut row = left.get(i).cloned().unwrap_or_default();
            if let Some(r) = right.get(i) {
                row.spans.push(Span::raw(" ".repeat(half - row.width())));
                row.spans.extend(r.clone().spans);
            }
            row
        })
        .collect()
}
