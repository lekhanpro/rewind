//! Files changed at the playhead, and how.

use super::{bold, clock, put, put_right, rect};
use crate::{
    app::{App, At},
    clean::{fit, fit_end, one_line},
    diff::{DiffLine, Mark},
    theme::mix,
};
use ratatui::{buffer::Buffer, layout::Rect, style::Style};
use rw_core::*;
use std::{collections::BTreeMap, path::PathBuf, rc::Rc};

/// All changes on the way to `id`, one entry per file.
pub fn total(app: &App, id: StepId) -> Vec<Change> {
    changes_of(app, app.tree.path(id).into_iter())
}

pub fn changes_of(app: &App, steps: impl Iterator<Item = StepId>) -> Vec<Change> {
    let mut all: BTreeMap<PathBuf, Change> = BTreeMap::new();
    for s in steps {
        for c in &app.tree.steps[s as usize].changes {
            match all.get_mut(&c.path) {
                Some(old) => {
                    old.added += c.added;
                    old.removed += c.removed;
                    old.by_shell &= c.by_shell;
                    old.kind = match (old.kind, c.kind) {
                        (ChangeKind::Added, ChangeKind::Modified) => ChangeKind::Added,
                        (ChangeKind::Deleted, ChangeKind::Added) => ChangeKind::Modified,
                        (_, new) => new,
                    };
                }
                None => {
                    all.insert(c.path.clone(), c.clone());
                }
            }
        }
    }
    all.into_values().collect()
}

pub fn sums(changes: &[Change]) -> (u32, u32) {
    changes.iter().fold((0, 0), |(a, r), c| {
        (a.saturating_add(c.added), r.saturating_add(c.removed))
    })
}

/// Lines added and removed, at the right end of the first row of `area`.
pub fn totals(app: &App, buf: &mut Buffer, area: Rect, added: u32, removed: u32) {
    let mut area = area;
    if removed > 0 {
        let x = put_right(buf, area, area.y, &format!("−{removed}"), app.theme.gone);
        area.width = (x - area.x).saturating_sub(1);
    }
    if added > 0 {
        put_right(buf, area, area.y, &format!("+{added}"), app.theme.pass);
    }
}

fn lines(app: &App) -> Option<Rc<Vec<DiffLine>>> {
    app.diffs.get(&(app.side_step()?, app.whole)).cloned()
}

fn files(app: &App) -> Vec<Change> {
    match app.side_step() {
        Some(s) if app.whole => total(app, s),
        Some(s) => app.tree.steps[s as usize].changes.clone(),
        None => vec![],
    }
}

/// The diff row where the given file of the list starts.
pub fn offset_of(app: &App, file: usize) -> usize {
    let (Some(lines), Some(f)) = (lines(app), files(app).get(file).cloned()) else {
        return 0;
    };
    let path = one_line(&f.path.to_string_lossy());
    lines
        .iter()
        .position(|l| l.mark == Mark::File && l.text == path)
        .unwrap_or(0)
}

/// One row per file. Returns the rows used.
pub fn file_list(
    app: &mut App,
    buf: &mut Buffer,
    area: Rect,
    files: &[Change],
    skip: usize,
    pick: bool,
) -> u16 {
    let t = app.theme;
    let shown = files.len().saturating_sub(skip).min(area.height as usize);
    let most = files
        .iter()
        .map(|c| c.added + c.removed)
        .max()
        .unwrap_or(1)
        .max(1);
    for (i, c) in files.iter().enumerate().skip(skip).take(shown) {
        let y = area.y + (i - skip) as u16;
        let (mark, color) = match c.kind {
            ChangeKind::Added => ("+", t.pass),
            ChangeKind::Modified => ("~", t.dim),
            ChangeKind::Deleted => ("−", t.gone),
        };
        let row = rect(area.x, y, area.width, 1);
        put(buf, row, row.x, y, mark, color);
        // From the right: counts, a bar of their size, and whether a command did it.
        let minus = if c.removed > 0 {
            format!("−{}", c.removed)
        } else {
            String::new()
        };
        let plus = if c.added > 0 || c.removed == 0 {
            format!("+{}", c.added)
        } else {
            String::new()
        };
        put_right(buf, row, y, &format!("{minus:>5}"), t.gone);
        let left = rect(row.x, y, row.width.saturating_sub(5), 1);
        put_right(buf, left, y, &format!("{plus:>6}"), t.pass);
        let mut end = left.right().saturating_sub(6);
        if area.width >= 44 {
            let cells = 6usize;
            let size = ((c.added + c.removed) as f32 / most as f32).sqrt() * cells as f32;
            let red =
                (size * c.removed as f32 / (c.added + c.removed).max(1) as f32).round() as usize;
            let size = (size.ceil() as usize).clamp(1, cells);
            end -= cells as u16 + 1;
            for k in 0..size {
                let color = if k < size.saturating_sub(red) {
                    t.pass
                } else {
                    t.gone
                };
                put(buf, row, end + k as u16, y, "▬", mix(color, t.ground, 0.25));
            }
            end -= 1;
        }
        if c.by_shell {
            end = end.saturating_sub(7);
            put(buf, row, end, y, "⣿ shell", t.sand);
            end = end.saturating_sub(1);
        }
        let room = end.saturating_sub(row.x + 2) as usize;
        let path = fit_end(&one_line(&c.path.to_string_lossy()), room);
        let picked = pick && i == app.file;
        let split = path.rfind('/').map_or(0, |i| i + 1);
        let x = put(buf, row, row.x + 2, y, &path[..split], t.faint);
        put(
            buf,
            row,
            x,
            y,
            &path[split..],
            if picked {
                bold(t.bone)
            } else {
                Style::new().fg(t.soft)
            },
        );
        if pick {
            app.hits.files.push((row, i));
        }
    }
    shown as u16
}

pub fn draw(app: &mut App, buf: &mut Buffer, area: Rect) {
    app.hits.side = area;
    let t = app.theme;
    let Some(id) = app.side_step() else {
        put(buf, area, area.x, area.y, "Files", bold(t.bone));
        put(
            buf,
            area,
            area.x,
            area.y + 2,
            "Nothing has changed yet",
            t.dim,
        );
        return;
    };
    let step = &app.tree.steps[id as usize];
    let files = files(app);
    let (added, removed) = sums(&files);
    let title = match step.kind {
        StepKind::Root => "The start".to_string(),
        _ if app.whole => format!("Start to step {id}"),
        _ => format!("Step {id}"),
    };
    let x = put(buf, area, area.x, area.y, &title, bold(t.bone));
    if !files.is_empty() {
        let s = if files.len() == 1 { "" } else { "s" };
        put(
            buf,
            area,
            x + 2,
            area.y,
            &format!("{} file{s}", files.len()),
            t.dim,
        );
        totals(app, buf, area, added, removed);
    } else if step.took_ms > 0 {
        put_right(buf, area, area.y, &clock(step.took_ms / 1000), t.faint);
    }
    let mut y = area.y + 2;
    if files.is_empty() {
        let live = matches!(app.at, At::Live(_));
        let none = if live {
            "No files changed yet"
        } else {
            "No files changed at this step"
        };
        put(buf, area, area.x, y, none, t.dim);
        let all = total(app, id);
        if !all.is_empty() && y + 3 < area.bottom() {
            put(buf, area, area.x, y + 2, "So far", bold(t.soft));
            let below = rect(
                area.x,
                y + 4,
                area.width,
                area.bottom().saturating_sub(y + 4),
            );
            file_list(app, buf, below, &all, 0, false);
        }
        return;
    }
    let room = area.bottom().saturating_sub(y);
    let list = (files.len() as u16).min((room / 3).max(1)).min(9);
    let skip = (app.file + 1).saturating_sub(list as usize);
    y += file_list(
        app,
        buf,
        rect(area.x, y, area.width, list),
        &files,
        skip,
        true,
    );
    if files.len() > list as usize && y < area.bottom() {
        put(
            buf,
            area,
            area.x + 2,
            y,
            &format!(
                "{} more, tab steps through them",
                files.len() - list as usize
            ),
            t.faint,
        );
        y += 1;
    }
    y += 1;
    let body = rect(area.x, y, area.width, area.bottom().saturating_sub(y));
    match lines(app) {
        Some(lines) => app.side_scroll = diff(app, buf, body, &lines, app.side_scroll),
        None if step_has_layer(app, id) => {
            put(buf, body, body.x, body.y, "reading the diff", t.faint);
        }
        None => {}
    }
}

fn step_has_layer(app: &App, id: StepId) -> bool {
    app.tree.get(id).is_some_and(|s| s.layer.is_some())
}

/// Returns `scroll`, kept within the diff.
pub fn diff(app: &App, buf: &mut Buffer, area: Rect, lines: &[DiffLine], scroll: usize) -> usize {
    let t = app.theme;
    let scroll = scroll.min(lines.len().saturating_sub((area.height as usize).min(4)));
    let mut lang = lines[..scroll]
        .iter()
        .rev()
        .find(|l| l.mark == Mark::File)
        .map_or(String::new(), |l| ext(&l.text));
    let mut y = area.y;
    for (i, l) in lines.iter().enumerate().skip(scroll) {
        if y >= area.bottom() {
            break;
        }
        let (sign, back) = match l.mark {
            Mark::File => {
                lang = ext(&l.text);
                if i > scroll {
                    y += 1;
                }
                let name = fit_end(&l.text, area.width as usize);
                let x = put(buf, area, area.x, y, &name, bold(t.soft));
                put(
                    buf,
                    area,
                    x + 1,
                    y,
                    &"─".repeat(area.right().saturating_sub(x + 1) as usize),
                    t.rule,
                );
                y += 1;
                continue;
            }
            Mark::Gap => {
                // The first hunk of a file needs no mark unless it says where it is.
                if i > 0 && lines[i - 1].mark == Mark::File && l.text.is_empty() {
                    continue;
                }
                let text = fit(&l.text, (area.width as usize).saturating_sub(8));
                put(buf, area, area.x + 4, y, "⋯", t.faint);
                put(buf, area, area.x + 7, y, &text, t.faint);
                y += 1;
                continue;
            }
            Mark::Same => (" ", t.ground),
            Mark::Added => ("+", t.pass_bg),
            Mark::Removed => ("−", t.gone_bg),
        };
        let row = rect(area.x, y, area.width, 1);
        buf.set_style(row.intersection(buf.area), Style::new().bg(back));
        let edge = match l.mark {
            Mark::Added => t.pass,
            Mark::Removed => t.gone,
            _ => t.faint,
        };
        put(
            buf,
            row,
            row.x,
            y,
            &format!("{:>4}", l.number),
            mix(edge, t.ground, 0.4),
        );
        put(buf, row, row.x + 5, y, sign, edge);
        let text = fit(&l.text, (area.width as usize).saturating_sub(8));
        let mut x = row.x + 7;
        for s in crate::md::code(&text, &lang, &t) {
            let fg = s.style.fg.unwrap_or(t.soft);
            let fg = match l.mark {
                Mark::Added => mix(fg, t.pass, 0.3),
                Mark::Removed => mix(mix(fg, t.gone, 0.5), t.ground, 0.15),
                _ => mix(fg, t.ground, 0.25),
            };
            x = put(buf, row, x, y, &s.content, s.style.fg(fg));
        }
        y += 1;
    }
    let left = lines.len().saturating_sub(scroll + area.height as usize);
    if left > 0 && y >= area.bottom() {
        let more = format!(" {left} more ");
        put_right(
            buf,
            area,
            area.bottom().saturating_sub(1),
            &more,
            Style::new().fg(t.dim).bg(t.raised),
        );
    }
    scroll
}

fn ext(path: &str) -> String {
    path.rsplit('/')
        .next()
        .and_then(|n| n.rsplit_once('.'))
        .map(|(_, e)| e.to_string())
        .unwrap_or_default()
}
