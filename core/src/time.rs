use std::fmt;
use std::ops::{Add, AddAssign, Sub, SubAssign};

/// A point or span on the timeline, stored as integer microseconds to avoid
/// floating point drift when clips are moved around repeatedly.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Time(pub i64);

impl Time {
    pub const ZERO: Time = Time(0);
    pub const MAX: Time = Time(i64::MAX / 4);

    pub const fn from_micros(us: i64) -> Self {
        Time(us)
    }

    pub const fn from_millis(ms: i64) -> Self {
        Time(ms * 1_000)
    }

    pub const fn from_secs(s: i64) -> Self {
        Time(s * 1_000_000)
    }

    pub fn from_secs_f64(s: f64) -> Self {
        if !s.is_finite() {
            return Time::ZERO;
        }
        Time((s * 1_000_000.0).round() as i64)
    }

    pub const fn micros(self) -> i64 {
        self.0
    }

    pub fn as_secs_f64(self) -> f64 {
        self.0 as f64 / 1_000_000.0
    }

    pub fn clamp_min(self, min: Time) -> Time {
        if self < min { min } else { self }
    }

    pub fn abs_diff(self, other: Time) -> Time {
        Time((self.0 - other.0).abs())
    }

    /// Number of whole sample frames at `rate` Hz that fit before this time.
    pub fn to_samples(self, rate: u32) -> i64 {
        ((self.0 as i128 * rate as i128) / 1_000_000) as i64
    }

    pub fn from_samples(samples: i64, rate: u32) -> Self {
        Time(((samples as i128 * 1_000_000) / rate as i128) as i64)
    }

    /// Seconds with microsecond precision, suitable for ffmpeg arguments.
    pub fn ffmpeg_arg(self) -> String {
        let neg = self.0 < 0;
        let us = self.0.unsigned_abs();
        format!("{}{}.{:06}", if neg { "-" } else { "" }, us / 1_000_000, us % 1_000_000)
    }

    /// `HH:MM:SS.cc` (hours omitted when zero).
    pub fn timecode(self) -> String {
        let total_cs = self.0.max(0) / 10_000;
        let cs = total_cs % 100;
        let s = (total_cs / 100) % 60;
        let m = (total_cs / 6_000) % 60;
        let h = total_cs / 360_000;
        if h > 0 {
            format!("{h:02}:{m:02}:{s:02}.{cs:02}")
        } else {
            format!("{m:02}:{s:02}.{cs:02}")
        }
    }

    /// Short human readable duration, e.g. `1:05` or `1:02:03`.
    pub fn short(self) -> String {
        let total = self.0.max(0) / 1_000_000;
        let (h, m, s) = (total / 3600, (total / 60) % 60, total % 60);
        if h > 0 {
            format!("{h}:{m:02}:{s:02}")
        } else {
            format!("{m}:{s:02}")
        }
    }
}

impl Add for Time {
    type Output = Time;
    fn add(self, rhs: Time) -> Time {
        Time(self.0 + rhs.0)
    }
}

impl Sub for Time {
    type Output = Time;
    fn sub(self, rhs: Time) -> Time {
        Time(self.0 - rhs.0)
    }
}

impl AddAssign for Time {
    fn add_assign(&mut self, rhs: Time) {
        self.0 += rhs.0;
    }
}

impl SubAssign for Time {
    fn sub_assign(&mut self, rhs: Time) {
        self.0 -= rhs.0;
    }
}

impl fmt::Display for Time {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.timecode())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting() {
        assert_eq!(Time::from_millis(12_340).timecode(), "00:12.34");
        assert_eq!(Time::from_secs(3723).timecode(), "01:02:03.00");
        assert_eq!(Time::from_millis(1_500).ffmpeg_arg(), "1.500000");
        assert_eq!(Time::from_millis(-250).ffmpeg_arg(), "-0.250000");
        assert_eq!(Time::from_secs(65).short(), "1:05");
    }

    #[test]
    fn samples_roundtrip() {
        let t = Time::from_millis(1_000);
        assert_eq!(t.to_samples(48_000), 48_000);
        assert_eq!(Time::from_samples(24_000, 48_000), Time::from_millis(500));
    }
}
