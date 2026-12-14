//! Frame alignment and sampling grid construction.

/// Snap a target timestamp onto the nearest frame boundary.
///
/// NTSC style rates are first replaced by N*1000/1001 so that 23.976 becomes
/// 24000/1001 exactly. The result is pulled a quarter frame earlier than the
/// rounded boundary, which keeps the seek on the frame that actually contains
/// the requested instant: a seek that lands exactly on a boundary may pick the
/// following frame depending on the container time base.
#[must_use]
pub fn snap_to_frame(ts: f64, fps: Option<f64>) -> f64 {
    let Some(rate) = fps.filter(|r| *r > 0.0).map(normalize_rate) else {
        return ts.max(0.0);
    };
    let snapped = (ts * rate).round() / rate;
    let adjusted = snapped - 0.25 / rate;
    if adjusted < 0.0 {
        0.0
    } else {
        adjusted
    }
}

/// Replaces NTSC rate spellings with the exact rational value.
#[must_use]
pub fn normalize_rate(fps: f64) -> f64 {
    let candidates = [
        (23.976, 24_000.0 / 1001.0),
        (23.97, 24_000.0 / 1001.0),
        (29.97, 30_000.0 / 1001.0),
        (59.94, 60_000.0 / 1001.0),
        (119.88, 120_000.0 / 1001.0),
    ];
    for (approx, exact) in candidates {
        if (fps - approx).abs() < 0.02 {
            return exact;
        }
    }
    fps
}

/// Builds the list of sample timestamps for one file.
///
/// Samples are spread over the configured window, which by default skips the
/// first and last five percent so that title cards and end credits do not decide
/// the comparison. A single sample lands in the middle.
#[must_use]
pub fn sample_times(
    duration_ms: u64,
    count: usize,
    window_start: f64,
    window_end: f64,
    max_secs: u32,
) -> Vec<u64> {
    if count == 0 || duration_ms == 0 {
        return Vec::new();
    }
    let mut limit = duration_ms;
    if max_secs > 0 {
        limit = limit.min(u64::from(max_secs) * 1000);
    }
    let start = (limit as f64 * window_start.clamp(0.0, 1.0)) as u64;
    let end = (limit as f64 * window_end.clamp(0.0, 1.0)) as u64;
    let end = end.max(start);
    if count == 1 {
        return vec![start
            .saturating_add(end)
            .saturating_div(2)
            .min(limit.saturating_sub(1))];
    }
    let span = end.saturating_sub(start);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let offset = span * i as u64 / (count as u64 - 1);
        out.push((start + offset).min(limit.saturating_sub(1)));
    }
    out
}

/// Linearly maps a frame index to a timestamp for the dense AI grid.
///
/// The grid is anchored at zero so that two files sampled with the same interval
/// share grid positions, which is what makes offset voting exact.
#[must_use]
pub fn dense_timestamps(interval_ms: u64, count: usize) -> Vec<u64> {
    if interval_ms == 0 {
        return Vec::new();
    }
    (0..count).map(|i| i as u64 * interval_ms).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapping_pulls_back_a_quarter_frame() {
        let rate = 30.0;
        let s = snap_to_frame(1.0, Some(rate));
        assert!((s - (1.0 - 0.25 / rate)).abs() < 1e-9);
    }

    #[test]
    fn ntsc_rates_use_the_exact_rational() {
        assert!((normalize_rate(23.976) - 24_000.0 / 1001.0).abs() < 1e-9);
        assert!((normalize_rate(29.97) - 30_000.0 / 1001.0).abs() < 1e-9);
        assert!((normalize_rate(25.0) - 25.0).abs() < 1e-9);
    }

    #[test]
    fn snapping_without_fps_is_identity() {
        assert!((snap_to_frame(1.2345, None) - 1.2345).abs() < 1e-9);
        assert!((snap_to_frame(1.2345, Some(0.0)) - 1.2345).abs() < 1e-9);
    }

    #[test]
    fn snapping_clamps_at_zero() {
        assert!((snap_to_frame(0.0, Some(30.0))).abs() < 1e-9);
    }

    #[test]
    fn samples_avoid_head_and_tail() {
        let times = sample_times(100_000, 5, 0.05, 0.95, 0);
        assert_eq!(times.len(), 5);
        assert_eq!(times[0], 5_000);
        assert_eq!(times[4], 95_000);
        assert!(times.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn single_sample_sits_in_the_middle() {
        let times = sample_times(100_000, 1, 0.05, 0.95, 0);
        assert_eq!(times, vec![50_000]);
    }

    #[test]
    fn max_sampling_duration_truncates() {
        let times = sample_times(3_600_000, 2, 0.05, 0.95, 60);
        assert_eq!(times, vec![3_000, 57_000]);
    }

    #[test]
    fn degenerate_durations_yield_nothing() {
        assert!(sample_times(0, 5, 0.05, 0.95, 0).is_empty());
        assert!(sample_times(1000, 0, 0.05, 0.95, 0).is_empty());
    }

    #[test]
    fn dense_grid_is_anchored_at_zero() {
        let ts = dense_timestamps(10_000, 3);
        assert_eq!(ts, vec![0, 10_000, 20_000]);
        assert!(dense_timestamps(0, 3).is_empty());
    }
}
