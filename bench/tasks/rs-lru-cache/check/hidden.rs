#[path = "src/lib.rs"]
#[allow(dead_code)]
mod lru;
use lru::Lru;
use std::rc::Rc;
use std::time::Instant;

fn list(c: &Lru<u32, &'static str>) -> Vec<(u32, &'static str)> {
    c.iter().map(|(k, v)| (*k, *v)).collect()
}

#[test]
fn order() {
    let mut c = Lru::new(3);
    assert_eq!(c.put(1, "a"), None);
    assert_eq!(c.put(2, "b"), None);
    assert_eq!(c.put(3, "c"), None);
    assert_eq!(c.get(&1), Some(&"a"));
    assert_eq!(c.peek(&2), Some(&"b"));
    assert_eq!(c.get(&9), None);
    assert_eq!(list(&c), [(1, "a"), (3, "c"), (2, "b")]);
    assert_eq!(c.put(4, "d"), Some((2, "b")));
    // The oldest entry must survive a replacement in a full cache.
    assert_eq!(c.put(1, "A"), Some((1, "a")));
    assert_eq!(list(&c), [(1, "A"), (4, "d"), (3, "c")]);
    assert_eq!(c.put(3, "C"), Some((3, "c")));
    assert_eq!(list(&c), [(3, "C"), (1, "A"), (4, "d")]);
    assert_eq!(c.len(), 3);
    assert_eq!(c.remove(&4), Some("d"));
    assert_eq!(c.remove(&4), None);
    assert_eq!(c.len(), 2);
    assert_eq!(c.put(4, "e"), None);
    assert_eq!(c.put(5, "f"), Some((1, "A")));
    assert_eq!(list(&c), [(5, "f"), (4, "e"), (3, "C")]);
}

#[test]
fn small() {
    let mut c = Lru::new(0);
    assert_eq!(c.put(1, "a"), Some((1, "a")));
    assert!(c.is_empty() && c.get(&1).is_none());
    let mut c = Lru::new(1);
    assert_eq!(c.put(1, "a"), None);
    assert_eq!(c.put(1, "b"), Some((1, "a")));
    assert_eq!(c.put(2, "c"), Some((1, "b")));
    assert_eq!(list(&c), [(2, "c")]);
}

#[test]
fn lets_go_of_keys() {
    let key = Rc::new(1);
    let mut c = Lru::new(4);
    c.put(key.clone(), ());
    let held = Rc::strong_count(&key);
    for _ in 0..1000 {
        c.get(&key);
        c.put(key.clone(), ());
        c.get(&Rc::new(2));
    }
    assert!(Rc::strong_count(&key) <= held + 1, "copies of the key pile up");
    c.remove(&key);
    assert_eq!(Rc::strong_count(&key), 1);
}

#[test]
fn quick() {
    let n = 200_000u32;
    let mut c = Lru::new(n as usize);
    let began = Instant::now();
    for i in 0..n {
        c.put(i, i);
    }
    for i in 0..n {
        assert_eq!(c.get(&(i * 7 % n)), Some(&(i * 7 % n)));
    }
    for i in 0..n {
        c.put(n + i, i);
    }
    for i in (0..n).rev() {
        assert_eq!(c.remove(&(n + i)), Some(i));
    }
    assert!(began.elapsed().as_secs() < 5, "too slow");
}
