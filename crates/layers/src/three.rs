//! Brings two versions of a text together that come from the same one, line by line.

use crate::changes::compare;
use similar::DiffOp;
use std::ops::Range;

/// Lines of the old text and what they became.
struct Hunk {
    old: Range<usize>,
    new: Range<usize>,
}

/// None when both changed the same place in different ways. Changes that touch each other count as one place, as they do
/// for git. Where one side holds everything the other one did there, that side is taken.
pub fn merge(base: &str, yours: &str, theirs: &str) -> Option<String> {
    let (b, y, t) = (lines(base), lines(yours), lines(theirs));
    let (ours, others) = (hunks(base, yours), hunks(base, theirs));
    let (mut i, mut j, mut at) = (0, 0, 0);
    let mut out: Vec<&str> = vec![];
    loop {
        let starts = [ours.get(i), others.get(j)];
        let Some(start) = starts.iter().flatten().map(|h| h.old.start).min() else {
            break;
        };
        out.extend(&b[at..start]);
        let (from_i, from_j, mut end) = (i, j, start);
        loop {
            let next = [(&mut i, &ours), (&mut j, &others)]
                .into_iter()
                .find_map(|(n, all)| {
                    let hunk = all.get(*n).filter(|h| h.old.start <= end)?;
                    *n += 1;
                    Some(hunk.old.end)
                });
            match next {
                Some(to) => end = end.max(to),
                None => break,
            }
        }
        let place = start..end;
        let mine = side(&ours[from_i..i], &place).map(|r| &y[r]);
        let other = side(&others[from_j..j], &place).map(|r| &t[r]);
        let old = &b[place];
        out.extend(match (mine, other) {
            (Some(mine), None) => mine,
            (None, Some(other)) => other,
            (Some(mine), Some(other)) if mine == other || holds(old, mine, other) => other,
            // One that only took lines out is held by any larger change, which says nothing.
            (Some(mine), Some(other)) if adds(old, other) && holds(old, other, mine) => mine,
            _ => return None,
        });
        at = end;
    }
    out.extend(&b[at..]);
    // A last line without its end would run into the next one.
    let whole = out.iter().rev().skip(1).all(|l| l.ends_with('\n'));
    whole.then(|| out.concat())
}

/// Whether `now` still has all that leads from `old` to `new`.
pub fn keeps(old: &str, new: &str, now: &str) -> bool {
    holds(&lines(old), &lines(new), &lines(now))
}

fn lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

fn hunks(old: &str, new: &str) -> Vec<Hunk> {
    let mut out: Vec<Hunk> = vec![];
    for op in compare(old, new).ops() {
        if matches!(op, DiffOp::Equal { .. }) {
            continue;
        }
        let (old, new) = (op.old_range(), op.new_range());
        match out.last_mut() {
            Some(last) if last.old.end == old.start && last.new.end == new.start => {
                (last.old.end, last.new.end) = (old.end, new.end);
            }
            _ => out.push(Hunk { old, new }),
        }
    }
    out
}

/// What `place` of the old text became. None when nothing in it changed.
fn side(hunks: &[Hunk], place: &Range<usize>) -> Option<Range<usize>> {
    let (first, last) = (hunks.first()?, hunks.last()?);
    let start = first.new.start - (first.old.start - place.start);
    Some(start..last.new.end + (place.end - last.old.end))
}

fn adds(old: &[&str], one: &[&str]) -> bool {
    one.iter().any(|l| !l.trim().is_empty() && !old.contains(l))
}

/// Whether `all` has every change that leads from `old` to `one`: the new lines together and in the same order, and none
/// of those that went.
fn holds(old: &[&str], one: &[&str], all: &[&str]) -> bool {
    let (before, after) = (old.concat(), one.concat());
    let mut from = 0;
    for hunk in hunks(&before, &after) {
        let new = &one[hunk.new.clone()];
        if !new.is_empty() {
            let found = (from..=all.len().saturating_sub(new.len()))
                .find(|n| all.get(*n..*n + new.len()) == Some(new));
            let Some(found) = found else {
                return false;
            };
            from = found + new.len();
        }
        let count = |list: &[&str], line: &str| list.iter().filter(|l| **l == line).count();
        let gone = old[hunk.old].iter().filter(|l| !l.trim().is_empty());
        if gone.into_iter().any(|l| count(all, l) > count(one, l)) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_in_different_places_come_together() {
        let base = "a\nb\nc\nd\ne\nf\n";
        let merged = merge(base, "top\na\nb\nc\nd\ne\nf\n", "a\nb\nc\nd\ne\nF\ng\n");
        assert_eq!(merged.as_deref(), Some("top\na\nb\nc\nd\ne\nF\ng\n"));
        let merged = merge(base, "a\nc\nd\ne\nf\n", "a\nb\nc\nD\ne\nf\n");
        assert_eq!(merged.as_deref(), Some("a\nc\nD\ne\nf\n"));
        // Nothing new on one side, or the same on both.
        assert_eq!(merge(base, base, "x\n").as_deref(), Some("x\n"));
        assert_eq!(merge(base, "x\n", base).as_deref(), Some("x\n"));
        assert_eq!(
            merge(base, "a\nX\nc\nd\ne\nf\n", "a\nX\nc\nd\nE\nf\n").as_deref(),
            Some("a\nX\nc\nd\nE\nf\n")
        );
    }

    #[test]
    fn the_same_place_is_a_conflict() {
        assert_eq!(merge("a\nb\nc\n", "a\nX\nc\n", "a\nY\nc\n"), None);
        // Next to each other, as for git.
        assert_eq!(merge("a\nb\nc\n", "A\nb\nc\n", "a\nB\nc\n"), None);
        assert_eq!(merge("a\n", "user\n", "a\nagent\n"), None);
        assert_eq!(merge("", "user\n", "agent\n"), None);
        assert_eq!(merge("a\nb\nc", "a\nb\nc\nd", "a\nb\nC"), None);
    }

    #[test]
    fn a_side_that_has_both_wins() {
        // The agent has put the user's line into its own version, or the other way round.
        let base = "a\nb\nc\n";
        assert_eq!(
            merge(base, "a\nuser\nc\n", "a\nuser\nagent\nc\n").as_deref(),
            Some("a\nuser\nagent\nc\n")
        );
        assert_eq!(
            merge(base, "a\nagent\nuser\nc\n", "a\nagent\nc\n").as_deref(),
            Some("a\nagent\nuser\nc\n")
        );
        assert_eq!(merge("", "u\n", "u\nmore\n").as_deref(), Some("u\nmore\n"));
        // What the user took out is still there, or one of the new lines is missing.
        assert_eq!(merge(base, "a\nuser\nc\n", "a\nb\nuser\nagent\nc\n"), None);
        assert_eq!(merge(base, "a\nu1\nu2\nc\n", "a\nu1\nagent\nc\n"), None);
    }

    #[test]
    fn whatever_is_merged_has_the_lines_of_both() {
        // A small random check: lines that only one side added must all be there.
        let mut z = 7u64;
        let mut next = |n: u64| {
            z = z
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (z >> 33) % n
        };
        let (mut clean, mut not) = (0, 0);
        for round in 0..2000 {
            let base: Vec<String> = (0..next(12)).map(|n| format!("l{n}\n")).collect();
            let mut change = |who: &str| {
                let mut out = base.clone();
                for k in 0..1 + next(2) {
                    let at = next(out.len() as u64 + 1) as usize;
                    match next(3) {
                        0 if at < out.len() => drop(out.remove(at)),
                        1 if at < out.len() => out[at] = format!("{who}{round}.{k}\n"),
                        _ => out.insert(at, format!("{who}{round}.{k}\n")),
                    }
                }
                out
            };
            let (y, t) = (change("y"), change("t"));
            let Some(m) = merge(&base.concat(), &y.concat(), &t.concat()) else {
                not += 1;
                continue;
            };
            clean += 1;
            let m = lines(&m);
            for l in &base {
                let stays = y.contains(l) && t.contains(l);
                assert_eq!(m.contains(&l.as_str()), stays, "{base:?} {y:?} {t:?} {m:?}");
            }
            for l in y.iter().chain(&t).filter(|l| !base.contains(l)) {
                assert!(m.contains(&l.as_str()), "{base:?} {y:?} {t:?} {m:?}");
            }
        }
        assert!(clean > 300 && not > 300, "{clean} {not}");
    }
}
