use std::time::Duration;

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Error {
    Invalid,
    TooLarge,
}

const UNITS: [(&str, u32); 5] = [("d", 86_400_000), ("h", 3_600_000), ("m", 60_000), ("s", 1000), ("ms", 1)];

pub fn parse(text: &str) -> Result<Duration, Error> {
    let mut total: u32 = 0;
    let mut number = String::new();
    let mut unit = String::new();
    for c in text.chars().chain(['0']) {
        if c.is_numeric() || c == '.' {
            if !unit.is_empty() {
                let n: f32 = number.parse().map_err(|_| Error::Invalid)?;
                let (_, ms) = UNITS.iter().find(|u| u.0 == unit).ok_or(Error::Invalid)?;
                total = total.wrapping_add((n as u32).wrapping_mul(*ms));
                number.clear();
                unit.clear();
            }
            number.push(c);
        } else if !c.is_whitespace() {
            unit.push(c);
        }
    }
    Ok(Duration::from_millis(total as u64))
}

pub fn format(duration: Duration) -> String {
    let mut left = duration.as_millis() as u32;
    let mut out = String::new();
    for (unit, ms) in UNITS {
        if left / ms > 0 {
            out += &format!("{}{unit}", left / ms);
            left %= ms;
        }
    }
    out
}
