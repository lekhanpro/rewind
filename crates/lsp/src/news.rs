//! Tells new problems from those that were there before.

use rw_core::{Diagnostic, Severity};
use std::collections::BTreeMap;

/// The longest message that is passed on. Some compilers print whole types.
const MAX_MESSAGE: usize = 700;

/// Two problems with the same key can be the same one, only on another line.
fn key(d: &Diagnostic) -> (&std::path::Path, Severity, &str, &str) {
    (&d.path, d.severity, &d.source, &d.message)
}

/// Those of `now` that have no counterpart in `before`, though it may have moved to another line.
pub fn fresh(now: &[Diagnostic], before: &[Diagnostic]) -> Vec<Diagnostic> {
    let mut groups: BTreeMap<_, (Vec<&Diagnostic>, Vec<i64>)> = BTreeMap::new();
    for d in now {
        groups.entry(key(d)).or_default().0.push(d);
    }
    for d in before {
        if let Some(group) = groups.get_mut(&key(d)) {
            group.1.push(d.line.into());
        }
    }
    let mut out = vec![];
    for (mut new, mut old) in groups.into_values() {
        // Take away those that did not move, then those that moved by the same number of lines, and so on.
        while new.len() > old.len() && !old.is_empty() {
            let mut moves: BTreeMap<i64, usize> = BTreeMap::new();
            for d in &new {
                for line in &old {
                    *moves.entry(i64::from(d.line) - line).or_default() += 1;
                }
            }
            let stayed = moves.contains_key(&0).then_some(0);
            let best = || {
                let best = moves.iter().max_by_key(|(by, n)| (**n, -by.abs()));
                best.map(|(by, _)| *by)
            };
            let Some(by) = stayed.or_else(best) else {
                break;
            };
            new.retain(|d| {
                let was = old.iter().position(|line| i64::from(d.line) - line == by);
                was.map(|n| old.swap_remove(n)).is_none()
            });
        }
        if new.len() > old.len() {
            out.extend(new.into_iter().cloned());
        }
    }
    out.retain(|d| !before.iter().any(|b| twins(d, b)));
    out
}

/// The same finding by two sources: rust-analyzer finds by itself some of what the compiler says, in other words.
pub fn twins(a: &Diagnostic, b: &Diagnostic) -> bool {
    a.source != b.source
        && (&a.path, a.line, a.severity) == (&b.path, b.line, b.severity)
        && code(&a.message).is_some_and(|c| code(&b.message) == Some(c))
}

/// The code that every source puts at the end of its messages.
fn code(message: &str) -> Option<&str> {
    Some(message.strip_suffix(']')?.rsplit_once(" [")?.1)
}

/// Errors first, no hints, each only once, in the order of the files.
pub fn tidy(mut all: Vec<Diagnostic>) -> Vec<Diagnostic> {
    all.retain(|d| d.severity != Severity::Hint);
    for d in &mut all {
        let text = d.message.trim();
        let mut end = text.len().min(MAX_MESSAGE);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let more = if end < text.len() { " ..." } else { "" };
        d.message = format!("{}{more}", text[..end].trim_end());
    }
    all.sort_by(|a, b| {
        let place = |d: &Diagnostic| (d.severity, d.path.clone(), d.line, d.column);
        (place(a), &a.source, &a.message).cmp(&(place(b), &b.source, &b.message))
    });
    all.dedup();
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(path: &str, line: u32, message: &str) -> Diagnostic {
        Diagnostic {
            path: path.into(),
            line,
            column: 1,
            severity: Severity::Error,
            message: message.into(),
            source: "t".into(),
        }
    }

    fn lines(now: &[u32], before: &[u32]) -> Vec<u32> {
        let all = |l: &[u32]| l.iter().map(|l| d("a", *l, "m")).collect::<Vec<_>>();
        fresh(&all(now), &all(before))
            .iter()
            .map(|d| d.line)
            .collect()
    }

    #[test]
    fn what_moved_is_not_new() {
        assert_eq!(lines(&[14, 24], &[10, 20]), [0; 0]);
        assert_eq!(lines(&[12, 15, 25], &[10, 20]), [12]);
        assert_eq!(lines(&[10, 16, 21], &[10, 20]), [16]);
        assert_eq!(lines(&[3], &[3, 9]), [0; 0]);
        assert_eq!(lines(&[3, 4], &[]), [3, 4]);
        let other = fresh(&[d("a", 1, "x"), d("b", 1, "m")], &[d("a", 1, "m")]);
        assert_eq!(other.len(), 2);
        let mut twin = d("a", 1, "in other words [E1]");
        twin.source = "u".into();
        assert_eq!(fresh(&[twin.clone()], &[d("a", 1, "m [E1]")]), []);
        assert_eq!(fresh(&[twin], &[d("a", 1, "m [E2]")]).len(), 1);
    }

    #[test]
    fn tidy_sorts_and_cuts() {
        let mut warning = d("a", 1, "w");
        warning.severity = Severity::Warning;
        let mut hint = warning.clone();
        hint.severity = Severity::Hint;
        let long = d("b", 2, &"é".repeat(900));
        let all = tidy(vec![
            warning.clone(),
            hint,
            long,
            d("a", 9, " x\n"),
            d("a", 9, "x"),
        ]);
        assert_eq!(all.len(), 3);
        assert_eq!(all[0], d("a", 9, "x"));
        assert!(all[1].message.ends_with("é ...") && all[1].message.len() < 710);
        assert_eq!(all[2], warning);
    }
}
