//! Easing. Values are read from the clock, never stepped, so a slow frame cannot change where things end up.

use std::time::Duration;

pub fn out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

pub fn in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// How far from `start` over `dur`, 0 to 1. Zero length is already done.
pub fn progress(now: Duration, start: Duration, dur: Duration) -> f32 {
    if dur.is_zero() {
        return 1.0;
    }
    (now.saturating_sub(start).as_secs_f32() / dur.as_secs_f32()).min(1.0)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Ease {
    from: f32,
    pub to: f32,
    start: Duration,
    dur: Duration,
}

impl Ease {
    pub fn at(v: f32) -> Self {
        Ease {
            from: v,
            to: v,
            ..Default::default()
        }
    }
    pub fn get(&self, now: Duration) -> f32 {
        self.from + (self.to - self.from) * out_cubic(progress(now, self.start, self.dur))
    }
    /// Head for `to` from wherever it is now. Returns whether that is any change.
    pub fn go(&mut self, to: f32, now: Duration, dur: Duration) -> bool {
        if (to - self.to).abs() < 1e-4 {
            return false;
        }
        *self = Ease {
            from: self.get(now),
            to,
            start: now,
            dur,
        };
        true
    }
}

/// Steady noise in 0..1 for a cell, so a dissolve does not flicker between frames.
pub fn noise(x: u16, y: u16) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA77);
    h = (h ^ (h >> 15)).wrapping_mul(0xC2B2_AE3D);
    ((h ^ (h >> 13)) & 0xffff) as f32 / 65535.0
}
