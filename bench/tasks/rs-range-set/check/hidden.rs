#[path = "src/lib.rs"]
#[allow(dead_code)]
mod set;
use set::RangeSet;

const MAX: u64 = u64::MAX;

fn of(ranges: &[(u64, u64)]) -> RangeSet {
    let mut s = RangeSet::new();
    for r in ranges {
        s.insert(r.0, r.1);
    }
    s
}

#[test]
fn examples() {
    assert_eq!(of(&[(0, 4), (5, 9)]).ranges(), [(0, 9)]);
    assert_eq!(of(&[(5, 9), (0, 4)]).ranges(), [(0, 9)]);
    assert_eq!(of(&[(0, 4), (6, 9)]).ranges(), [(0, 4), (6, 9)]);
    assert_eq!(of(&[(0, 100), (5, 9)]).ranges(), [(0, 100)]);
    assert_eq!(of(&[(1, 1), (3, 3), (5, 5), (7, 7), (0, 6)]).ranges(), [(0, 7)]);
    assert_eq!(of(&[(9, 5)]).ranges(), []);
    let mut s = of(&[(0, 9)]);
    s.remove(3, 5);
    assert_eq!(s.ranges(), [(0, 2), (6, 9)]);
    s.remove(7, 6);
    assert_eq!(s.ranges(), [(0, 2), (6, 9)]);
    assert_eq!(s.missing(0, 12), [(3, 5), (10, 12)]);
    assert_eq!(s.missing(4, 4), [(4, 4)]);
    assert_eq!(s.missing(1, 2), []);
    assert_eq!(s.missing(5, 4), []);
}

#[test]
fn whole_number_space() {
    let mut s = of(&[(MAX, MAX), (0, 0)]);
    assert_eq!(s.ranges(), [(0, 0), (MAX, MAX)]);
    assert!(s.contains(MAX) && s.contains(0) && !s.contains(1));
    assert_eq!(s.missing(0, MAX), [(1, MAX - 1)]);
    s.insert(1, MAX - 1);
    assert_eq!(s.ranges(), [(0, MAX)]);
    assert_eq!(s.count(), 1 << 64);
    assert_eq!(s.missing(0, MAX), []);
    s.insert(5, MAX);
    s.remove(MAX, MAX);
    s.remove(0, 0);
    assert_eq!(s.ranges(), [(1, MAX - 1)]);
    s.remove(0, MAX);
    assert_eq!((s.ranges().len(), s.count()), (0, 0));
}

#[test]
fn same_as_a_plain_set() {
    let mut seed = 7u64;
    let mut random = |n: u64| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) % n
    };
    for _ in 0..300 {
        let (mut s, mut plain) = (RangeSet::new(), [false; 64]);
        for _ in 0..25 {
            let first = random(60);
            let last = (first + random(8)).min(63);
            let add = random(3) > 0;
            if add { s.insert(first, last) } else { s.remove(first, last) }
            plain[first as usize..=last as usize].fill(add);
            let runs = |want: bool, from: u64, to: u64| {
                let mut out: Vec<(u64, u64)> = vec![];
                for n in (from..=to).filter(|n| plain[*n as usize] == want) {
                    match out.last_mut() {
                        Some(r) if r.1 + 1 == n => r.1 = n,
                        _ => out.push((n, n)),
                    }
                }
                out
            };
            assert_eq!(s.ranges(), runs(true, 0, 63));
            assert_eq!(s.missing(first, 63), runs(false, first, 63));
            assert_eq!(s.count(), plain.iter().filter(|p| **p).count() as u128);
            assert!((0..64).all(|n| s.contains(n) == plain[n as usize]));
        }
    }
}

#[test]
fn quick() {
    let mut s = RangeSet::new();
    let began = std::time::Instant::now();
    for n in 0..100_000 {
        s.insert(n * 3, n * 3);
    }
    let mut hits = 0;
    for n in 0..300_000 {
        hits += s.contains(n) as u32;
        assert!(n % 256 > 0 || began.elapsed().as_secs() < 4, "too slow");
    }
    assert_eq!(hits, 100_000);
}
