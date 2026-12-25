use std::time::Duration;

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Error {
    Invalid,
    TooLarge,
}

/// In nanoseconds, large to small.
const UNITS: [(&str, u128); 5] = [
    ("d", 86_400_000_000_000),
    ("h", 3_600_000_000_000),
    ("m", 60_000_000_000),
    ("s", 1_000_000_000),
    ("ms", 1_000_000),
];

pub fn parse(text: &str) -> Result<Duration, Error> {
    let mut rest = text.trim();
    if rest == "0" {
        return Ok(Duration::ZERO);
    }
    if rest.is_empty() {
        return Err(Error::Invalid);
    }
    let mut total = 0f64;
    let mut units = &UNITS[..];
    while !rest.is_empty() {
        let whole = digits(&mut rest)?;
        let mut fraction = "";
        if let Some(after) = rest.strip_prefix('.') {
            rest = after;
            fraction = digits(&mut rest)?;
        }
        let end = rest.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(rest.len());
        let at = units.iter().position(|u| u.0 == &rest[..end]).ok_or(Error::Invalid)?;
        let nanos = units[at].1;
        units = &units[at + 1..];
        rest = rest[end..].trim_start();
        if !fraction.is_empty() && !rest.is_empty() {
            return Err(Error::Invalid);
        }
        let number: f64 = format!("{whole}.{fraction}0").parse().map_err(|_| Error::Invalid)?;
        total += number * nanos as f64 / 1e9;
    }
    Duration::try_from_secs_f64(total).map_err(|_| Error::TooLarge)
}

/// Takes one or more digits off the front.
fn digits<'a>(rest: &mut &'a str) -> Result<&'a str, Error> {
    let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    let (digits, after) = rest.split_at(end);
    *rest = after;
    if digits.is_empty() { Err(Error::Invalid) } else { Ok(digits) }
}

pub fn format(duration: Duration) -> String {
    let mut left = duration.as_nanos();
    if left == 0 {
        return "0".into();
    }
    let mut out = String::new();
    for (unit, nanos) in UNITS {
        let whole = left / nanos;
        left %= nanos;
        if unit == "ms" && left > 0 {
            let fraction = format!("{left:06}");
            out += &format!("{whole}.{}ms", fraction.trim_end_matches('0'));
        } else if whole > 0 {
            out += &format!("{whole}{unit}");
        }
    }
    out
}
