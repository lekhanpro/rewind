/// Numbers, kept as sorted inclusive ranges that neither overlap nor touch.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct RangeSet {
    ranges: Vec<(u64, u64)>,
}

impl RangeSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn ranges(&self) -> &[(u64, u64)] {
        &self.ranges
    }

    pub fn insert(&mut self, first: u64, last: u64) {
        if first > last {
            return;
        }
        let mut at = self.ranges.partition_point(|r| r.0 < first);
        if at > 0 && self.ranges[at - 1].1.saturating_add(1) >= first {
            at -= 1;
            self.ranges[at].1 = self.ranges[at].1.max(last);
        } else {
            self.ranges.insert(at, (first, last));
        }
        if at + 1 < self.ranges.len() && self.ranges[at + 1].0 <= self.ranges[at].1.saturating_add(1) {
            let next = self.ranges.remove(at + 1);
            self.ranges[at].1 = self.ranges[at].1.max(next.1);
        }
    }

    pub fn remove(&mut self, first: u64, last: u64) {
        let (from, to) = self.overlapping(first, last);
        if first > last || from == to {
            return;
        }
        let (start, end) = (self.ranges[from].0, self.ranges[to - 1].1);
        let left = (start < first).then(|| (start, first - 1));
        let right = (end > last).then(|| (last + 1, end));
        self.ranges.splice(from..to, left.into_iter().chain(right));
    }

    pub fn contains(&self, n: u64) -> bool {
        let (from, to) = self.overlapping(n, n);
        from < to
    }

    pub fn missing(&self, first: u64, last: u64) -> Vec<(u64, u64)> {
        if first > last {
            return vec![];
        }
        let mut gaps = vec![];
        let mut next = Some(first);
        let (from, to) = self.overlapping(first, last);
        for r in &self.ranges[from..to] {
            if let Some(n) = next.filter(|n| *n < r.0) {
                gaps.push((n, r.0 - 1));
            }
            // None once the end of the number space is covered.
            next = r.1.checked_add(1);
        }
        gaps.extend(next.filter(|n| *n <= last).map(|n| (n, last)));
        gaps
    }

    pub fn count(&self) -> u128 {
        self.ranges.iter().map(|r| (r.1 - r.0) as u128 + 1).sum()
    }

    fn overlapping(&self, first: u64, last: u64) -> (usize, usize) {
        let from = self.ranges.partition_point(|r| r.1 < first);
        let to = self.ranges.partition_point(|r| r.0 <= last);
        (from, to)
    }
}
