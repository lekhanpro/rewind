//! A file's diff as rows: number, sign, text, and the words that changed standing out.

use crate::{
    diff::{DiffFile, DiffLine, Mark},
    row::{Join, Row, Styled, folded as wrapped, seen},
    theme::Theme,
};
use ratatui::{style::Style, text::Span};

/// The lines with only one unchanged line around what changed, and no empty ones at the edges. That is enough to know
/// the place, and a one line change then takes three rows instead of eight.
pub fn close(f: &DiffFile) -> DiffFile {
    folded(f).0
}

/// The same with the place that each line has in `f`.
pub fn folded(f: &DiffFile) -> (DiffFile, Vec<usize>) {
    let changed = |l: &DiffLine| matches!(l.mark, Mark::Added | Mark::Removed | Mark::Note);
    let n = f.lines.len();
    let near = |i: usize| (i.saturating_sub(1)..(i + 2).min(n)).any(|k| changed(&f.lines[k]));
    let (mut lines, mut places): (Vec<DiffLine>, Vec<usize>) = Default::default();
    let mut skipped = false;
    for (i, l) in f.lines.iter().enumerate() {
        let edge = l.mark == Mark::Same
            && l.text.trim().is_empty()
            && !(i > 0 && i + 1 < n && changed(&f.lines[i - 1]) && changed(&f.lines[i + 1]));
        if l.mark == Mark::Gap || !near(i) || edge {
            skipped = true;
            continue;
        }
        if std::mem::take(&mut skipped) && !lines.is_empty() {
            lines.push(DiffLine {
                mark: Mark::Gap,
                number: 0,
                text: String::new(),
                words: vec![],
            });
            places.push(i);
        }
        lines.push(l.clone());
        places.push(i);
    }
    let file = DiffFile {
        path: f.path.clone(),
        lines,
        binary: f.binary,
        modes: f.modes.clone(),
    };
    (file, places)
}

/// At most `max` rows, and how many lines are left out. Nothing is ever cut inside a line: long ones wrap.
pub fn rows(f: &DiffFile, max: usize, w: usize, t: &Theme) -> (Vec<Row>, usize) {
    let mut out: Vec<Row> = vec![];
    if f.binary {
        out.push(Row::text(
            "not text, so there is nothing to show",
            t.faint(),
        ));
    }
    if !f.modes.0.is_empty() && !f.modes.1.is_empty() && f.modes.0 != f.modes.1 {
        out.push(Row::text(
            format!("mode {} becomes {}", f.modes.0, f.modes.1),
            t.dim(),
        ));
    }
    let digits = f
        .lines
        .iter()
        .map(|l| l.number)
        .max()
        .unwrap_or(0)
        .to_string()
        .len()
        .max(3);
    for (i, l) in f.lines.iter().enumerate() {
        if l.mark == Mark::Gap {
            // The first place needs no divider.
            if i > 0 {
                out.push(Row::text(
                    format!("{:>digits$}", "⋮"),
                    Style::new().fg(t.trace),
                ));
            }
            continue;
        }
        let mut rows = line(l, digits, w, t);
        rows.iter_mut().for_each(|r| r.line = Some(i));
        if out.len() + rows.len() > max && !out.is_empty() {
            while out.last().is_some_and(|r| r.plain().trim() == "⋮") {
                out.pop();
            }
            let left = f.lines[i..]
                .iter()
                .filter(|l| !matches!(l.mark, Mark::Gap | Mark::Note))
                .count();
            return (out, left);
        }
        out.extend(rows);
    }
    (out, 0)
}

fn line(l: &DiffLine, digits: usize, w: usize, t: &Theme) -> Vec<Row> {
    let (sign, color, back, word) = match l.mark {
        Mark::Added => ("+", t.pass, Some(t.pass_bg), t.pass_word),
        Mark::Removed => ("-", t.gone, Some(t.gone_bg), t.gone_word),
        _ => (" ", t.dim, None, t.ground),
    };
    if l.mark == Mark::Note {
        return vec![Row::text(format!("{:digits$}   {}", "", l.text), t.faint())];
    }
    let base = if back.is_some() { t.text() } else { t.dim() };
    let mut text: Styled = vec![];
    let mut from = 0;
    for r in &l.words {
        text.extend(seen(&l.text[from..r.start], base, t));
        text.extend(seen(&l.text[r.clone()], base.bg(word), t));
        from = r.end;
    }
    // Tabs are measured within each piece, which is close enough for a line that was split by a change.
    text.extend(seen(&l.text[from..], base, t));
    let gutter = digits + 3;
    wrapped(&text, w.saturating_sub(gutter))
        .into_iter()
        .enumerate()
        .map(|(i, part)| {
            let number = if i == 0 {
                l.number.to_string()
            } else {
                String::new()
            };
            let sign = if i == 0 { sign } else { " " };
            let mut all = vec![
                Span::styled(format!("{number:>digits$} "), Style::new().fg(t.trace)),
                Span::styled(format!("{sign} "), Style::new().fg(color)),
            ];
            let lead = part.lead;
            all.extend(part.spans);
            let mut row = Row::new(all);
            row.lead = gutter as u16 + lead;
            row.join = if i == 0 { Join::Line } else { Join::Glue };
            row.fill = back.map(|b| (b, digits as u16 + 1));
            row
        })
        .collect()
}

#[cfg(test)]
#[test]
fn a_small_change_stays_small() {
    let f = &crate::diff::parse(
        "diff --git a/cart.py b/cart.py\n--- a/cart.py\n+++ b/cart.py\n@@ -1,7 +1,7 @@\n a\n \n b\n-c\n+d\n \n \n e\n@@ -20,3 +20,4 @@\n f\n+g\n h\n i\n",
    )[0];
    let said: Vec<String> = close(f)
        .lines
        .iter()
        .map(|l| {
            if l.mark == Mark::Gap {
                "...".into()
            } else {
                l.text.clone()
            }
        })
        .collect();
    assert_eq!(said, ["b", "c", "d", "...", "f", "g", "h"]);
}
