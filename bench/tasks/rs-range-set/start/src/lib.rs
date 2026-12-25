/// Numbers, kept as sorted inclusive ranges.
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
        let at = self.ranges.partition_point(|r| r.0 < first);
        if at > 0 && self.ranges[at - 1].1 > first {
            self.ranges[at - 1].1 = last;
        } else {
            self.ranges.insert(at, (first, last));
        }
    }

    pub fn remove(&mut self, first: u64, last: u64) {
        self.ranges.retain(|r| r.0 < first || r.1 > last);
    }

    pub fn contains(&self, n: u64) -> bool {
        self.ranges.iter().any(|r| r.0 <= n && n < r.1)
    }

    pub fn missing(&self, first: u64, last: u64) -> Vec<(u64, u64)> {
        let mut out = vec![];
        let mut next = first;
        for r in &self.ranges {
            if r.0 > next {
                out.push((next, r.0 - 1));
            }
            next = r.1 + 1;
        }
        if next < last {
            out.push((next, last));
        }
        out
    }

    pub fn count(&self) -> u128 {
        self.ranges.iter().map(|r| (r.1 - r.0 + 1) as u128).sum()
    }
}
