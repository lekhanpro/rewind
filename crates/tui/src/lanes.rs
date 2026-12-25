//! Where each step sits on the tape: how far along, and on which track.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lanes {
    pub depth: Vec<usize>,
    pub lane: Vec<usize>,
    pub count: usize,
    pub length: usize,
}

/// `parents[i]` must be below `i`. The line through `main` gets track 0; every other branch goes on the first track
/// below its parent that is free for its whole stretch.
pub fn place(parents: &[Option<usize>], main: usize) -> Lanes {
    let n = parents.len();
    let mut depth = vec![0usize; n];
    let mut kids = vec![vec![]; n];
    for (i, p) in parents.iter().enumerate() {
        if let Some(p) = p.filter(|&p| p < i) {
            depth[i] = depth[p] + 1;
            kids[p].push(i);
        }
    }
    const NONE: usize = usize::MAX;
    let mut lane = vec![NONE; n];
    let mut at = Some(main).filter(|&m| m < n);
    while let Some(i) = at {
        lane[i] = 0;
        at = parents[i].filter(|&p| p < i);
    }
    at = kids.get(main).and_then(|k| k.last().copied());
    while let Some(i) = at {
        lane[i] = 0;
        at = kids[i].last().copied();
    }

    let mut taken: Vec<Vec<(usize, usize)>> = vec![vec![]];
    for i in 0..n {
        if lane[i] != NONE {
            continue;
        }
        let mut line = vec![i];
        while let Some(&k) = kids[line[line.len() - 1]]
            .iter()
            .find(|&&k| lane[k] == NONE)
        {
            line.push(k);
        }
        // One extra column each side leaves room for the bend and for the next step.
        let (a, b) = (depth[i].saturating_sub(1), depth[line[line.len() - 1]] + 1);
        let above = parents[i].filter(|&p| p < i).map_or(0, |p| lane[p]);
        let mut l = above + 1;
        while taken
            .get(l)
            .is_some_and(|t| t.iter().any(|&(x, y)| a <= y && x <= b))
        {
            l += 1;
        }
        if taken.len() <= l {
            taken.resize(l + 1, vec![]);
        }
        taken[l].push((a, b));
        for s in line {
            lane[s] = l;
        }
    }
    Lanes {
        count: lane.iter().max().map_or(1, |m| m + 1),
        length: depth.iter().max().map_or(0, |m| m + 1),
        depth,
        lane,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_stays_on_one_track() {
        let l = place(&[None, Some(0), Some(1), Some(2)], 3);
        assert_eq!(
            (l.lane, l.depth, l.count),
            (vec![0; 4], vec![0, 1, 2, 3], 1)
        );
    }

    #[test]
    fn the_line_in_use_is_on_top_and_forks_reuse_free_tracks() {
        // 0-1-2-3-4-5-6-7, a fork at 1 (8) and one at 6 (9).
        let p = [
            None,
            Some(0),
            Some(1),
            Some(2),
            Some(3),
            Some(4),
            Some(5),
            Some(6),
            Some(1),
            Some(6),
        ];
        let l = place(&p, 7);
        assert_eq!((l.lane[7], l.lane[8], l.lane[9]), (0, 1, 1));
        let l = place(&p, 8);
        assert_eq!((l.lane[8], l.lane[2], l.lane[9]), (0, 1, 2));
    }

    #[test]
    fn overlapping_lanes_never_share_a_track() {
        let p: Vec<_> = std::iter::once(None)
            .chain((1..200).map(|i| Some((i * 7 % 13).min(i - 1))))
            .collect();
        let l = place(&p, 50);
        for a in 0..p.len() {
            for b in 0..a {
                assert!(
                    l.lane[a] != l.lane[b] || l.depth[a] != l.depth[b],
                    "{a} and {b}"
                );
            }
        }
    }

    #[test]
    fn nonsense_does_not_panic() {
        place(&[], 0);
        place(&[Some(4), Some(0)], 9);
    }
}
