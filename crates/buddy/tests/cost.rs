//! What a picture costs, in instructions: unlike time they are the same on a busy machine. The test fails when a theme takes a third more than
//! it did. After a change that is worth it, take the numbers it prints.
//!
//! cargo test --release -p rw-buddy --test cost -- --nocapture

#![cfg(target_arch = "x86_64")]

use rw_buddy::{Depth, Panel, gallery, kitty};
use std::time::Duration;

/// Millions of instructions for a picture of 1920 by 1080, dark: with `--release`, and in an ordinary test. The compiler of 2026, AVX2.
const COST: [(&str, f64, f64); 11] = [
    ("koi", 65.0, 93.0),
    ("starry", 65.0, 99.0),
    ("wave", 78.0, 109.0),
    ("almond", 42.0, 53.0),
    ("monet", 66.0, 100.0),
    ("glass", 71.0, 90.0),
    ("blackhole", 39.0, 50.0),
    ("collision", 52.0, 69.0),
    ("nebula", 56.0, 96.0),
    ("neurons", 23.0, 30.0),
    ("leonardo", 54.0, 83.0),
];

/// Counts the instructions of this thread and of those it starts from now on, outside of the system.
struct Count(i32);

impl Count {
    /// None where the system does not let us count.
    fn new() -> Option<Self> {
        // `perf_event_attr` in its first size that every system knows: the kind, the size, what to count, and the flags.
        let mut attr = [0u64; 8];
        attr[0] = 64 << 32;
        attr[1] = 1;
        // Threads too, neither the kernel nor what is below it.
        attr[5] = 1 << 1 | 1 << 5 | 1 << 6;
        // SAFETY: the system reads as many bytes as the second number says.
        let fd = unsafe { libc::syscall(libc::SYS_perf_event_open, attr.as_ptr(), 0, -1, -1, 0) };
        (fd >= 0).then_some(Self(fd as i32))
    }

    fn now(&self) -> f64 {
        let mut n = 0u64;
        // SAFETY: a counter is eight bytes.
        unsafe { libc::read(self.0, (&raw mut n).cast(), 8) };
        n as f64 / 1e6
    }
}

/// On processors with two kinds of cores a counter counts on one kind, so this stays on the first cores, which are of that one.
fn stay() {
    // SAFETY: an empty set is all zeros, and the system reads as much as it is told.
    unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        libc::CPU_SET(0, &mut set);
        libc::CPU_SET(1, &mut set);
        libc::sched_setaffinity(0, size_of_val(&set), &set);
    }
}

#[test]
fn a_picture_costs_what_it_did() {
    stay();
    if !std::is_x86_feature_detected!("avx2") {
        return println!("without AVX2 there is nothing to compare with");
    }
    kitty::set(true, false);
    let mut worse = vec![];
    for (id, release, test) in COST {
        assert!(gallery::exists(id));
        let Some(count) = Count::new() else {
            return println!("this system does not let us count instructions");
        };
        let was = if cfg!(debug_assertions) {
            test
        } else {
            release
        };
        let mut p = Panel::new(id, true, false, None);
        let (mut from, mut pictures) = (0.0, 0);
        // The first ones make the theme and write its name.
        for i in 0..110 {
            if i == 70 {
                (from, pictures) = (count.now(), 0);
            }
            p.arrange((192, 54), Some((10, 20)), Depth::True, 5);
            p.update(true);
            pictures += !p.image().is_empty() as usize;
            p.tick(Duration::from_millis(50), true);
        }
        let now = (count.now() - from) / pictures as f64;
        println!("    (\"{id}\", {now:.0}), was {was:.0}");
        if now > was * 4.0 / 3.0 {
            worse.push(format!("{id}: {now:.0} million instructions, was {was:.0}"));
        }
    }
    // Nobody read the pictures.
    kitty::sweep();
    assert!(
        worse.is_empty(),
        "a picture costs a third more than it did: {worse:?}"
    );
}
