//! Burst frame confirmation of an audio or embedding match.
//!
//! Audio positions a match to about a tenth of a second, which is not enough to
//! compare a single frame: the corresponding frame may sit several frames away.
//! The confirmer therefore searches a short burst around the expected position and
//! accepts the pair when the best frame in the burst is a good enough match at
//! enough check points. Flat and static frames are skipped because they prove
//! nothing about content.

use std::path::Path;

use cs_core::types::{Gray32, PdqHash};
use cs_core::{CancelToken, MatchConfig};
use cs_fingerprint::{pdq_from_gray32, snap_to_frame};
use cs_media::{Frame, MediaError, MediaTools, SampleKind};
use tracing::debug;

use crate::error::MatchError;

/// Outcome of one confirmation run.
#[derive(Clone, Debug, PartialEq)]
pub struct VisualVerdict {
    /// Number of check points that produced usable frames on both sides.
    pub checks: u32,
    /// Mean best similarity across the usable check points.
    pub mean_similarity: f32,
    /// Best similarity seen at any check point.
    pub best_similarity: f32,
    /// True when the pair is confirmed.
    pub confirmed: bool,
}

impl VisualVerdict {
    /// Verdict used when frames could not be read; the caller keeps the audio
    /// decision rather than losing the match to a decode problem.
    #[must_use]
    pub fn undecided() -> Self {
        Self {
            checks: 0,
            mean_similarity: 0.0,
            best_similarity: 0.0,
            confirmed: false,
        }
    }
}

/// Confirms a pair by comparing burst frames at several check points.
///
/// The check points are fractions of the shared region, expressed as offsets into
/// each file. A check passes when the best frame match inside the burst window is
/// at least the configured similarity. The pair is confirmed when at least
/// min_checks points pass and their mean similarity clears the threshold.
///
/// Unlike cancellation, a failure to open or decode either file is not fatal to the
/// comparison: this returns [VisualVerdict::undecided] so a missing or damaged file
/// keeps its audio/AI evidence instead of aborting confirmation for every other pair.
pub fn verify_pair(
    tools: &MediaTools,
    a: &Path,
    b: &Path,
    checks: &[(u64, u64)],
    fps_a: Option<f64>,
    fps_b: Option<f64>,
    cfg: &MatchConfig,
    cancel: &CancelToken,
) -> Result<VisualVerdict, MatchError> {
    if checks.is_empty() {
        return Ok(VisualVerdict::undecided());
    }
    let lead = cfg.burst_lead_ms;
    let count = cfg.burst_count.max(1);

    let mut pass = 0u32;
    let mut usable = 0u32;
    let mut sum = 0.0f32;
    let mut best = 0.0f32;

    for (ts_a, ts_b) in checks {
        cancel.check().map_err(|_| MatchError::Cancelled)?;
        let center_a =
            cs_core::time::secs_to_ms(snap_to_frame(cs_core::time::ms_to_secs(*ts_a), fps_a));
        let center_b =
            cs_core::time::secs_to_ms(snap_to_frame(cs_core::time::ms_to_secs(*ts_b), fps_b));

        // One process per side. The burst is a contiguous run starting slightly
        // before the expected position, so a single seek covers every frame. One
        // process per frame instead made confirmation the slowest stage by far: a
        // fifteen pair comparison launched well over two thousand processes.
        let start_a = center_a.saturating_sub(lead);
        let start_b = center_b.saturating_sub(lead);
        let Some(frames_a) = available_burst(
            tools.extract_burst(a, start_a, count as usize, SampleKind::Gray32, cancel),
            a,
        )?
        else {
            return Ok(VisualVerdict::undecided());
        };
        let Some(frames_b) = available_burst(
            tools.extract_burst(b, start_b, count as usize, SampleKind::Gray32, cancel),
            b,
        )?
        else {
            return Ok(VisualVerdict::undecided());
        };

        let hashes_a = hash_frame_list(&frames_a, cfg);
        let hashes_b = hash_frame_list(&frames_b, cfg);
        if hashes_a.is_empty() || hashes_b.is_empty() {
            debug!(ts_a, ts_b, "burst produced no usable frames");
            continue;
        }
        usable += 1;
        let sim = best_pair_similarity(&hashes_a, &hashes_b);
        sum += sim;
        best = best.max(sim);
        if sim >= cfg.confirm_similarity {
            pass += 1;
        }
    }

    let mean = if usable == 0 {
        0.0
    } else {
        sum / usable as f32
    };
    Ok(VisualVerdict {
        checks: usable,
        mean_similarity: mean,
        best_similarity: best,
        confirmed: pass >= cfg.min_checks && mean >= cfg.confirm_similarity,
    })
}

/// Keeps an unavailable burst from turning the whole comparison into an error.
///
/// Cancellation is the one condition that must still stop the caller's run. Any
/// other media error (an unopenable Windows path, a file removed since scanning,
/// or damaged frames) leaves visual corroboration unavailable for this pair.
fn available_burst(
    result: Result<Vec<Frame>, MediaError>,
    path: &Path,
) -> Result<Option<Vec<Frame>>, MatchError> {
    match result {
        Ok(frames) => Ok(Some(frames)),
        Err(MediaError::Cancelled) => Err(MatchError::Cancelled),
        Err(error) => {
            debug!(path = %path.display(), error = %error, "burst extraction failed; visual confirmation undecided");
            Ok(None)
        }
    }
}

/// Builds the burst timestamps around a centre point.
#[must_use]
pub fn burst_times(center_ms: u64, lead_ms: u64, step_ms: u64, count: u32) -> Vec<u64> {
    let step = step_ms.max(1);
    let half = i64::try_from(u64::from(count) / 2).unwrap_or(0);
    let start = center_ms.saturating_sub(lead_ms);
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..i64::from(count) {
        // Negative offsets move backwards from the start of the burst, positive ones
        // forwards. The previous form took the absolute value, which folded every early
        // timestamp onto the same few positions and produced overlapping duplicates.
        let delta = (i - half) * i64::try_from(step).unwrap_or(i64::from(u32::MAX));
        let ts = i64::try_from(start).unwrap_or(i64::MAX) + delta;
        out.push(ts.max(0).unsigned_abs());
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Hashes a burst that was already decoded.
fn hash_frame_list(frames: &[Frame], cfg: &MatchConfig) -> Vec<PdqHash> {
    let mut out: Vec<PdqHash> = Vec::with_capacity(frames.len());
    let mut previous: Option<PdqHash> = None;
    for frame in frames {
        let Frame::Gray32(gray) = frame else { continue };
        if is_dark(gray, cfg.skip_dark_ratio) {
            continue;
        }
        let (hash, quality) = pdq_from_gray32(gray);
        if quality < 20 {
            continue;
        }
        if let Some(prev) = previous {
            if prev.distance(&hash) < cfg.still_max_distance {
                continue;
            }
        }
        previous = Some(hash);
        out.push(hash);
        // Rotation views let a portrait crop corroborate a landscape recording
        // without relaxing the PDQ distance threshold.
        out.push(pdq_from_gray32(&gray.rotated90()).0);
        out.push(pdq_from_gray32(&gray.rotated270()).0);
    }
    out
}

/// True when the configured share of pixels is at or below 0x20 luma.
#[must_use]
pub fn is_dark(frame: &Gray32, dark_ratio: f32) -> bool {
    let dark = frame.as_slice().iter().filter(|&&v| v <= 0x20).count();
    #[allow(clippy::cast_precision_loss)]
    let share = dark as f32 / 1024.0;
    share >= dark_ratio
}

fn best_pair_similarity(a: &[PdqHash], b: &[PdqHash]) -> f32 {
    let mut best = 0.0f32;
    for ha in a {
        for hb in b {
            best = best.max(ha.similarity(hb));
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gray(pattern: u8) -> Gray32 {
        let mut buf = [0u8; 1024];
        for (i, v) in buf.iter_mut().enumerate() {
            *v = pattern.wrapping_add((i % 7) as u8 * 20);
        }
        Gray32(Box::new(buf))
    }

    #[test]
    fn a_black_frame_is_detected() {
        let dark = Gray32(Box::new([0u8; 1024]));
        assert!(is_dark(&dark, 0.8));
        assert!(!is_dark(&gray(100), 0.8));
    }

    #[test]
    fn burst_is_centred_and_sorted() {
        let times = burst_times(10_000, 400, 33, 25);
        assert_eq!(times.len(), 25, "a centred burst keeps every slot");
        assert!(times.windows(2).all(|w| w[0] < w[1]), "strictly increasing");
        // The window starts twelve steps before the centre and ends twelve after, so it
        // spans the lead on both sides of the expected position.
        let half = 12 * 33;
        assert_eq!(times[0], 9_600 - half);
        assert_eq!(times[24], 9_600 + half);
    }

    #[test]
    fn burst_never_goes_negative() {
        // Timestamps are unsigned, so clamping at zero is proven by the type; the
        // test asserts the smallest value is still zero rather than negative.
        let times = burst_times(100, 400, 33, 25);
        assert!(times.contains(&0) || times.iter().min().copied() == Some(0));
    }

    #[test]
    fn dark_frames_are_dropped_from_the_hash_set() {
        let cfg = MatchConfig::default();
        let frames = vec![Frame::Gray32(Gray32(Box::new([0u8; 1024])))];
        assert!(hash_frame_list(&frames, &cfg).is_empty());
    }

    #[test]
    fn identical_frames_give_full_similarity() {
        let cfg = MatchConfig::default();
        let frames = vec![Frame::Gray32(gray(40))];
        let a = hash_frame_list(&frames, &cfg);
        let b = hash_frame_list(&frames, &cfg);
        assert_eq!(a.len(), 3, "normal, 90 and 270 degree views");
        assert!((best_pair_similarity(&a, &b) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn undecided_verdict_is_not_confirmed() {
        assert!(!VisualVerdict::undecided().confirmed);
    }

    #[test]
    fn an_unreadable_burst_keeps_confirmation_undecided() {
        let error = MediaError::Exit {
            program: "ffmpeg".into(),
            code: Some(-42),
            stderr: "[in#0 @ 000001] Error opening input: Illegal byte sequence".into(),
        };
        let burst = available_burst(Err(error), Path::new("missing-\u{FFFD}.mp4"))
            .expect("decode failure is not a comparison error");
        assert!(burst.is_none());
    }

    #[test]
    fn cancellation_is_not_swallowed_as_an_unreadable_burst() {
        let error = available_burst(Err(MediaError::Cancelled), Path::new("clip.mp4"))
            .expect_err("cancellation must still propagate");
        assert!(matches!(error, MatchError::Cancelled));
    }
}
