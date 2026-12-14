//! Time conversion helpers shared by every crate.

use std::time::Duration;

/// Milliseconds in a second, as an integer constant.
pub const MS_PER_SEC: u64 = 1000;

/// Converts a duration to whole milliseconds, saturating at u64::MAX.
#[must_use]
pub fn to_ms(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// Converts whole milliseconds to a duration.
#[must_use]
pub fn from_ms(v: u64) -> Duration {
    Duration::from_millis(v)
}

/// Converts fractional seconds to whole milliseconds, rounding to nearest.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
#[must_use]
pub fn secs_to_ms(v: f64) -> u64 {
    if !v.is_finite() || v <= 0.0 {
        return 0;
    }
    let scaled = v * 1000.0;
    if scaled >= 1.8e19 {
        return u64::MAX;
    }
    scaled.round() as u64
}

/// Converts whole milliseconds to fractional seconds.
#[allow(clippy::cast_precision_loss)]
#[must_use]
pub fn ms_to_secs(v: u64) -> f64 {
    v as f64 / 1000.0
}

/// Formats milliseconds as HH:MM:SS.mmm for logs and CLI output.
#[must_use]
pub fn fmt_ms(v: u64) -> String {
    let total_s = v / 1000;
    let milli = v % 1000;
    let s = total_s % 60;
    let m = (total_s / 60) % 60;
    let h = total_s / 3600;
    format!("{h:02}:{m:02}:{s:02}.{milli:03}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_ms() {
        assert_eq!(to_ms(Duration::from_millis(1234)), 1234);
        assert_eq!(from_ms(1234), Duration::from_millis(1234));
    }

    #[test]
    fn secs_rounding() {
        assert_eq!(secs_to_ms(1.5), 1500);
        assert_eq!(secs_to_ms(0.0004), 0);
        assert_eq!(secs_to_ms(-1.0), 0);
        assert!((ms_to_secs(1500) - 1.5).abs() < 1e-9);
    }

    #[test]
    fn formatting() {
        assert_eq!(fmt_ms(0), "00:00:00.000");
        assert_eq!(fmt_ms(3_723_456), "01:02:03.456");
    }
}
