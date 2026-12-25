#[path = "src/lib.rs"]
#[allow(dead_code)]
mod duration;
use duration::{Error, format, parse};
use std::time::Duration;

const DAY: u64 = 86_400;

fn ns(n: u64) -> Duration {
    Duration::from_nanos(n)
}
fn s(n: u64) -> Duration {
    Duration::from_secs(n)
}

#[test]
fn good() {
    for (text, want) in [
        ("0", s(0)), (" 0 ", s(0)), ("0s", s(0)), ("90m", s(5400)), ("1h30m", s(5400)), ("1h 30m", s(5400)), ("  1d12h  ", s(DAY * 3 / 2)),
        ("100000h", s(360_000_000)), ("250ms", ns(250_000_000)), ("1m500ms", ns(60_500_000_000)), ("1d2h3m4s5ms", ns(93_784_005_000_000)),
        ("1.5h", s(5400)), ("1h0.5m", s(3630)), ("0.1s", ns(100_000_000)), ("0.000001ms", ns(1)), ("1.10s", ns(1_100_000_000)),
        ("0.000000001s", ns(1)), ("007s", s(7)), ("90s", s(90)), ("1.000000000000000000000000000000000000000000000s", s(1)),
        ("16777217ms", ns(16_777_217_000_000)), ("9007199254740993s", s(9_007_199_254_740_993)), ("213503982334601d", s(213_503_982_334_601 * DAY)),
        ("18446744073709551615s999.999999ms", Duration::MAX),
        ("100.123456789s", ns(100_123_456_789)), ("0.00390625d", ns(337_500_000_000)),
    ] {
        assert_eq!(parse(text), Ok(want), "{text}");
    }
}

#[test]
fn bad() {
    for text in [
        "", " ", "90", "1h30", "h", "1", "1x", "1H", "1.5", "1.5h30m", "30m1h", "1h1h", "1 h", "1.s", ".5s", "1..5s", "1.5.5s", "-1s", "+1s",
        "1e3s", "1,5s", "\u{0661}s", "1µs", "1h,30m", "1h-30m", "0 0", "00", "0.0000001ms", "1.0000000001s", "1ms1s", "1h\u{0}", "1sm", "0.0", "é",
        "1é", "1hé", "0.00000000000001157407407407407407407d",
    ] {
        assert_eq!(parse(text), Err(Error::Invalid), "{text:?}");
    }
    let nines = "9".repeat(400) + "s";
    let zeros = "0".repeat(400) + "1s";
    assert_eq!(parse(&zeros), Ok(s(1)));
    for text in [&nines, "18446744073709551616s", "213503982334602d", "18446744073709551615s1000ms", "340282366920938463463374607431768211456ms"] {
        assert_eq!(parse(text), Err(Error::TooLarge), "{text}");
    }
}

#[test]
fn there_and_back() {
    for (d, want) in [
        (s(0), "0"), (s(5400), "1h30m"), (ns(1_500_000_000), "1s500ms"), (ns(60_000_000_500), "1m0.0005ms"), (ns(1_002_250_000), "1s2.25ms"),
        (ns(1), "0.000001ms"), (s(400 * DAY), "400d"), (ns(999_999_999), "999.999999ms"), (s(u64::MAX), "213503982334601d7h15s"),
    ] {
        assert_eq!(format(d), want);
        assert_eq!(parse(want), Ok(d));
    }
    let mut seed = 3u64;
    for i in 0..20_000 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let d = Duration::new(seed >> (i % 64), (seed % 1_000_000_000) as u32);
        assert_eq!(parse(&format(d)), Ok(d), "{d:?}");
    }
}
