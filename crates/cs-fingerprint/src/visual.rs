//! Assembles a full visual fingerprint for one file.

use cs_core::fingerprint::{Border, DenseVisualSample, VisualSample};
use cs_core::types::{Gray32, Gray64, Rgb224};
use cs_core::VisualConfig;

use crate::align::sample_times;
use crate::border::BorderDetector;
use crate::pdq::{pdq_from_gray32, SIDE};

/// Builds the sample list, hashes everything and computes the mirror and crop
/// variants once so that comparisons never need to recompute them.
#[must_use]
pub fn build_samples(
    times_ms: &[u64],
    frames: &[Option<Gray32>],
    analysis: &[Gray64],
    cfg: &VisualConfig,
) -> Vec<VisualSample> {
    build_samples_with_aspect(times_ms, frames, analysis, cfg, None)
}

/// Builds the sample list with the source dimensions used to derive the
/// centered-square view. Older callers that do not know the aspect keep that
/// view absent; rotation views need no source dimensions.
#[must_use]
pub fn build_samples_with_aspect(
    times_ms: &[u64],
    frames: &[Option<Gray32>],
    analysis: &[Gray64],
    cfg: &VisualConfig,
    aspect: Option<(u32, u32)>,
) -> Vec<VisualSample> {
    let detector = if cfg.match_black_bars {
        Some(BorderDetector::from_config(cfg))
    } else {
        None
    };
    let border = detector.as_ref().and_then(|d| d.detect(analysis));

    let mut out = Vec::with_capacity(times_ms.len());
    for (idx, ts) in times_ms.iter().enumerate() {
        let Some(frame) = frames.get(idx).and_then(Option::as_ref) else {
            continue;
        };
        let (phash, quality) = pdq_from_gray32(frame);
        // The mirrored hash is only useful when the comparison looks at it; computing it
        // for every sample of every file costs a second hash per frame for nothing when
        // mirror detection is turned off. The stored value is the plain hash in that case,
        // which is what a comparison that ignores it expects.
        let phash_flipped = if cfg.compare_flipped {
            pdq_from_gray32(&frame.flipped()).0
        } else {
            phash
        };
        let (phash_cropped, border_value) = match (detector.as_ref(), border) {
            (Some(_), Some(b)) => match crop_to_gray32_from_gray32(frame, &b) {
                Some(cropped) => {
                    let (h, _) = pdq_from_gray32(&cropped);
                    (Some(h), Some(b))
                }
                None => (None, None),
            },
            _ => (None, None),
        };
        let (rot90, _) = pdq_from_gray32(&frame.rotated90());
        let (rot270, _) = pdq_from_gray32(&frame.rotated270());
        let square = aspect
            .filter(|(w, h)| *w > 0 && *h > 0)
            .and_then(|(w, h)| center_square_gray32(frame, w, h))
            .map(|cropped| pdq_from_gray32(&cropped).0);
        out.push(VisualSample {
            ts_ms: *ts,
            phash,
            phash_flipped,
            phash_cropped,
            phash_rot90: Some(rot90),
            phash_rot270: Some(rot270),
            phash_square: square,
            border: border_value,
            quality,
        });
    }
    out
}

/// Resamples the centered square of a frame whose original aspect ratio is known.
///
/// The incoming 32x32 frame has already been stretched to a square. Mapping the
/// desired source-space square back through that stretch preserves the original
/// proportions instead of cropping a square out of the distorted grid.
fn center_square_gray32(frame: &Gray32, width: u32, height: u32) -> Option<Gray32> {
    if width == 0 || height == 0 {
        return None;
    }
    let w = f64::from(width);
    let h = f64::from(height);
    let side = w.min(h);
    let x0 = (w - side) * 0.5;
    let y0 = (h - side) * 0.5;
    let mut out = Box::new([0u8; 1024]);
    for oy in 0..SIDE {
        for ox in 0..SIDE {
            let src_x = x0 + (ox as f64 + 0.5) * side / SIDE as f64;
            let src_y = y0 + (oy as f64 + 0.5) * side / SIDE as f64;
            // Coordinates on the stretched 32x32 grid, pixel centers at 0..31.
            let sx = (src_x * SIDE as f64 / w - 0.5).clamp(0.0, 31.0);
            let sy = (src_y * SIDE as f64 / h - 0.5).clamp(0.0, 31.0);
            let x_lo = sx.floor() as usize;
            let y_lo = sy.floor() as usize;
            let x_hi = (x_lo + 1).min(SIDE - 1);
            let y_hi = (y_lo + 1).min(SIDE - 1);
            let fx = sx - x_lo as f64;
            let fy = sy - y_lo as f64;
            let top =
                f64::from(frame.at(x_lo, y_lo)) * (1.0 - fx) + f64::from(frame.at(x_hi, y_lo)) * fx;
            let bottom =
                f64::from(frame.at(x_lo, y_hi)) * (1.0 - fx) + f64::from(frame.at(x_hi, y_hi)) * fx;
            let value = top * (1.0 - fy) + bottom * fy;
            out[oy * SIDE + ox] = value.round().clamp(0.0, 255.0) as u8;
        }
    }
    Some(Gray32(out))
}

/// Crops a 32x32 frame that was already downsampled from a bordered source.
///
/// The bar geometry is expressed on the 64x64 analysis grid, so the crop is
/// applied by mapping those margins proportionally onto the 32x32 grid.
#[must_use]
pub fn crop_to_gray32_from_gray32(frame: &Gray32, border: &Border) -> Option<Gray32> {
    let left = usize::from(border.left).min(31) / 2;
    let right = usize::from(border.right).min(31) / 2;
    let top = usize::from(border.top).min(31) / 2;
    let bottom = usize::from(border.bottom).min(31) / 2;
    let w = SIDE.checked_sub(left + right)?;
    let h = SIDE.checked_sub(top + bottom)?;
    if w == 0 || h == 0 {
        return None;
    }
    let mut out = Box::new([0u8; 1024]);
    for oy in 0..SIDE {
        for ox in 0..SIDE {
            let xr0 = ox * w / SIDE;
            let xr1 = ((ox + 1) * w / SIDE).max(xr0 + 1);
            let yr0 = oy * h / SIDE;
            let yr1 = ((oy + 1) * h / SIDE).max(yr0 + 1);
            let x0 = left + xr0;
            let x1 = (left + xr1).min(SIDE);
            let y0 = top + yr0;
            let y1 = (top + yr1).min(SIDE);
            let mut sum = 0u32;
            let mut n = 0u32;
            for y in y0..y1 {
                #[allow(clippy::needless_range_loop)]
                for x in x0..x1 {
                    sum += u32::from(frame.at(x, y));
                    n += 1;
                }
            }
            out[oy * SIDE + ox] = u8::try_from(sum.checked_div(n).unwrap_or(0)).unwrap_or(0);
        }
    }
    Some(Gray32(out))
}

/// Computes the timestamps a file should be sampled at.
#[must_use]
pub fn plan_sample_times(duration_ms: u64, cfg: &VisualConfig) -> Vec<u64> {
    sample_times(
        duration_ms,
        cfg.sample_count,
        cfg.sampling_window_start,
        cfg.sampling_window_end,
        cfg.max_sampling_duration_s,
    )
}

/// Computes the dense-frame PDQ views from an already decoded RGB224 frame.
#[must_use]
pub fn dense_visual_from_rgb224(frame: &Rgb224) -> DenseVisualSample {
    let gray = Gray32::from_rgb224(frame);
    let (phash, quality) = pdq_from_gray32(&gray);
    let (rot90, _) = pdq_from_gray32(&gray.rotated90());
    let (rot270, _) = pdq_from_gray32(&gray.rotated270());
    DenseVisualSample {
        phash,
        phash_rot90: Some(rot90),
        phash_rot270: Some(rot270),
        quality,
    }
}

/// Counts how many usable samples agree between two lists.
///
/// A pair matches when the hash distance is within the tolerance on the normal,
/// mirrored or cropped variant. Returns the number of agreed samples and the
/// best relation that was observed.
#[must_use]
pub fn count_matches(
    a: &[VisualSample],
    b: &[VisualSample],
    min_quality: u8,
    max_distance: u32,
    compare_flip: bool,
    match_crop: bool,
) -> MatchCounts {
    let mut normal = 0usize;
    let mut flipped = 0usize;
    let mut cropped = 0usize;
    let mut rot90_b = 0usize;
    let mut rot270_b = 0usize;
    let mut rot90_a = 0usize;
    let mut rot270_a = 0usize;
    let mut square = 0usize;
    let mut usable = 0usize;
    // Samples are paired by timestamp, not by index. The sampling grid is a fraction of
    // each file's own duration, so a copy that lost a few seconds of head or tail lands
    // its samples at different fractions: index pairing then compared frame one of one
    // file with frame two of the other and the pair scored as unrelated.
    let tolerance = pair_tolerance_ms(a, b);
    for sa in a {
        if !sa.is_usable(min_quality) {
            continue;
        }
        let Some(sb) = nearest_sample(b, sa.ts_ms, tolerance, min_quality) else {
            continue;
        };
        usable += 1;
        if sa.phash.distance(&sb.phash) <= max_distance {
            normal += 1;
        }
        if compare_flip
            && (sa.phash_flipped.distance(&sb.phash) <= max_distance
                || sa.phash.distance(&sb.phash_flipped) <= max_distance)
        {
            flipped += 1;
        }
        if match_crop {
            let both = sa
                .phash_cropped
                .zip(sb.phash_cropped)
                .is_some_and(|(ca, cb)| ca.distance(&cb) <= max_distance);
            let a_cropped = sa
                .phash_cropped
                .is_some_and(|ca| ca.distance(&sb.phash) <= max_distance);
            let b_cropped = sb
                .phash_cropped
                .is_some_and(|cb| sa.phash.distance(&cb) <= max_distance);
            if both || a_cropped || b_cropped {
                cropped += 1;
            }
        }
        // Rotation is only counted when one direction agrees across the pair.
        // Taking the best view independently for every sample would multiply the
        // collision chances without describing a real orientation.
        if let Some(br) = sb.phash_rot90 {
            if sa.phash.distance(&br) <= max_distance {
                rot90_b += 1;
            }
        }
        if let Some(br) = sb.phash_rot270 {
            if sa.phash.distance(&br) <= max_distance {
                rot270_b += 1;
            }
        }
        if let Some(ar) = sa.phash_rot90 {
            if ar.distance(&sb.phash) <= max_distance {
                rot90_a += 1;
            }
        }
        if let Some(ar) = sa.phash_rot270 {
            if ar.distance(&sb.phash) <= max_distance {
                rot270_a += 1;
            }
        }
        if let (Some(sa_sq), Some(sb_sq)) = (sa.phash_square, sb.phash_square) {
            if sa_sq.distance(&sb_sq) <= max_distance {
                square += 1;
            }
        }
    }
    MatchCounts {
        usable,
        normal,
        flipped,
        cropped,
        rotated: rot90_b.max(rot270_b).max(rot90_a).max(rot270_a),
        square,
    }
}

/// Timestamp window a partner sample may sit in, given the two sampling grids.
///
/// The grid is spread over a fraction of each file's own duration, so the spacing between
/// samples differs between two files of different length even when they show the same
/// content. The window is half the larger spacing, which admits the true partner and
/// excludes the neighbouring sample.
fn pair_tolerance_ms(a: &[VisualSample], b: &[VisualSample]) -> u64 {
    // A single sample side has no grid of its own, so the known spacing from the other
    // side is used; only when both sides are single samples is the comparison permissive,
    // because nothing describes the grid at all.
    let spacing = |samples: &[VisualSample]| -> Option<u64> {
        if samples.len() < 2 {
            return None;
        }
        // The grid is uniform, so the first gap is representative.
        let gap = samples[1].ts_ms.saturating_sub(samples[0].ts_ms);
        Some(gap.max(1))
    };
    let known = [spacing(a), spacing(b)].into_iter().flatten().max();
    match known {
        Some(gap) => gap / 2 + 1,
        None => u64::MAX / 4,
    }
}

/// Nearest usable sample to a timestamp, within the tolerance.
fn nearest_sample(
    samples: &[VisualSample],
    ts_ms: u64,
    tolerance_ms: u64,
    min_quality: u8,
) -> Option<&VisualSample> {
    let mut best: Option<(&VisualSample, u64)> = None;
    for s in samples {
        if !s.is_usable(min_quality) {
            continue;
        }
        let delta = s.ts_ms.abs_diff(ts_ms);
        if delta > tolerance_ms {
            continue;
        }
        if best.is_none_or(|(_, d)| delta < d) {
            best = Some((s, delta));
        }
    }
    best.map(|(s, _)| s)
}

/// Agreement counts between two visual sample lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MatchCounts {
    /// Samples usable on both sides.
    pub usable: usize,
    /// Samples agreeing on the plain hash.
    pub normal: usize,
    /// Samples agreeing after mirroring one side.
    pub flipped: usize,
    /// Samples agreeing after cropping both sides.
    pub cropped: usize,
    /// Samples agreeing after a 90/270 degree rotation.
    pub rotated: usize,
    /// Samples agreeing on the centered-square view.
    pub square: usize,
}

impl MatchCounts {
    /// Best agreement count across the three variants.
    #[must_use]
    pub fn best(self) -> usize {
        self.normal
            .max(self.flipped)
            .max(self.cropped)
            .max(self.rotated)
            .max(self.square)
    }

    /// Share of usable samples that agreed, in 0..=1.
    #[must_use]
    pub fn share(self) -> f32 {
        if self.usable == 0 {
            return 0.0;
        }
        #[allow(clippy::cast_precision_loss)]
        {
            self.best() as f32 / self.usable as f32
        }
    }

    /// True when the pair should be reported as a duplicate.
    #[must_use]
    pub fn passes(self, min_share: f32) -> bool {
        self.usable > 0 && self.share() >= min_share
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdq::pdq_from_gray32;

    fn gray(f: impl Fn(usize, usize) -> u8) -> Gray32 {
        let mut buf = [0u8; 1024];
        for y in 0..SIDE {
            for x in 0..SIDE {
                buf[y * SIDE + x] = f(x, y);
            }
        }
        Gray32(Box::new(buf))
    }

    fn analysis(f: impl Fn(usize, usize) -> u8) -> Gray64 {
        let mut buf = [0u8; 4096];
        for y in 0..64 {
            for x in 0..64 {
                buf[y * 64 + x] = f(x, y);
            }
        }
        Gray64(Box::new(buf))
    }

    #[test]
    fn identical_frames_match_fully() {
        let f = gray(|x, y| u8::try_from((x * 8 + y * 3) % 256).unwrap());
        let (h, q) = pdq_from_gray32(&f);
        let s = VisualSample {
            ts_ms: 0,
            phash: h,
            phash_flipped: h,
            phash_cropped: None,
            phash_rot90: None,
            phash_rot270: None,
            phash_square: None,
            border: None,
            quality: q,
        };
        let c = count_matches(&[s.clone()], &[s], 0, 6, true, true);
        assert_eq!(c.usable, 1);
        assert_eq!(c.best(), 1);
        assert!((c.share() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn samples_are_paired_by_timestamp_not_by_index() {
        // A copy that lost a few seconds at the start has its sample grid shifted: the
        // same frames land at slightly different fractions of the duration. Index pairing
        // compared different frames and scored the pair as unrelated.
        let cfg = VisualConfig::default();
        let f = gray(|x, y| u8::try_from((x * 8 + y * 3) % 256).unwrap());
        let (h, q) = pdq_from_gray32(&f);
        let sample = |ts: u64| VisualSample {
            ts_ms: ts,
            phash: h,
            phash_flipped: h,
            phash_cropped: None,
            phash_rot90: None,
            phash_rot270: None,
            phash_square: None,
            border: None,
            quality: q,
        };
        let a: Vec<VisualSample> = vec![sample(5_000), sample(25_000), sample(45_000)];
        let b: Vec<VisualSample> = vec![sample(7_000), sample(27_000), sample(47_000)];
        let counts = count_matches(&a, &b, cfg.pdq_min_quality, 24, true, true);
        assert_eq!(
            counts.usable, 3,
            "every sample must find its shifted partner"
        );
        assert_eq!(counts.best(), 3);
        assert!(counts.passes(0.6));
    }

    #[test]
    fn a_sample_far_from_any_partner_is_not_counted() {
        let f = gray(|x, y| u8::try_from((x * 8 + y * 3) % 256).unwrap());
        let (h, q) = pdq_from_gray32(&f);
        let sample = |ts: u64| VisualSample {
            ts_ms: ts,
            phash: h,
            phash_flipped: h,
            phash_cropped: None,
            phash_rot90: None,
            phash_rot270: None,
            phash_square: None,
            border: None,
            quality: q,
        };
        let a = vec![sample(1_000), sample(90_000)];
        let b = vec![sample(1_000)];
        let counts = count_matches(&a, &b, 0, 24, false, false);
        assert_eq!(counts.usable, 1, "the distant sample has no partner");
    }

    #[test]
    fn low_quality_samples_are_ignored() {
        let f = gray(|_, _| 128);
        let (h, _) = pdq_from_gray32(&f);
        let s = VisualSample {
            ts_ms: 0,
            phash: h,
            phash_flipped: h,
            phash_cropped: None,
            phash_rot90: None,
            phash_rot270: None,
            phash_square: None,
            border: None,
            quality: 0,
        };
        let c = count_matches(&[s.clone()], &[s], 50, 6, true, true);
        assert_eq!(c.usable, 0);
        assert!(!c.passes(0.6));
    }

    #[test]
    fn mirrored_pair_is_recognised() {
        let f = gray(|x, y| u8::try_from((x * 8 + y * 3) % 256).unwrap());
        let (h, q) = pdq_from_gray32(&f);
        let (hf, _) = pdq_from_gray32(&f.flipped());
        let a = VisualSample {
            ts_ms: 0,
            phash: h,
            phash_flipped: hf,
            phash_cropped: None,
            phash_rot90: None,
            phash_rot270: None,
            phash_square: None,
            border: None,
            quality: q,
        };
        let b = VisualSample {
            ts_ms: 0,
            phash: hf,
            phash_flipped: h,
            phash_cropped: None,
            phash_rot90: None,
            phash_rot270: None,
            phash_square: None,
            border: None,
            quality: q,
        };
        let c = count_matches(&[a], &[b], 0, 6, true, true);
        assert!(c.flipped >= 1 || c.normal >= 1);
        assert!(c.passes(0.6));
    }

    #[test]
    fn build_samples_produces_all_variants() {
        let cfg = VisualConfig::default();
        let f = gray(|x, y| u8::try_from((x * 9 + y * 5) % 256).unwrap());
        let a = analysis(|_, y| if (8..56).contains(&y) { 200 } else { 0 });
        let samples = build_samples(&[0, 1000], &[Some(f.clone()), Some(f)], &[a], &cfg);
        assert_eq!(samples.len(), 2);
        // A single analysis frame cannot reach a majority, so the vote returns
        // no bars and no cropped hash is stored for this file.
        assert!(samples.iter().all(|s| s.phash_cropped.is_none()));
        assert!(samples.iter().all(|s| s.border.is_none()));
    }

    #[test]
    fn missing_frame_is_skipped() {
        let cfg = VisualConfig::default();
        let samples = build_samples(&[0, 1000], &[None, None], &[], &cfg);
        assert!(samples.is_empty());
    }

    #[test]
    fn plan_uses_the_configured_window() {
        let cfg = VisualConfig::default();
        let t = plan_sample_times(10_000, &cfg);
        assert_eq!(t.len(), 5);
        assert_eq!(t[0], 500);
    }

    #[test]
    fn geometric_views_are_built_and_rotated_copy_matches() {
        let cfg = VisualConfig::default();
        let f = gray(|x, y| u8::try_from((x * 11 + y * 5 + (x * y) % 17) % 256).unwrap());
        let analysis = analysis(|_, _| 128);
        let analysis = std::slice::from_ref(&analysis);
        let a =
            build_samples_with_aspect(&[0], &[Some(f.clone())], analysis, &cfg, Some((1920, 1080)));
        let rotated = f.rotated90();
        let b =
            build_samples_with_aspect(&[0], &[Some(rotated)], analysis, &cfg, Some((1080, 1920)));
        assert!(a[0].phash_rot90.is_some());
        assert!(a[0].phash_rot270.is_some());
        assert!(a[0].phash_square.is_some());
        assert_ne!(a[0].phash, a[0].phash_rot90.unwrap());
        let counts = count_matches(&a, &b, 0, 24, true, true);
        assert_eq!(counts.usable, 1);
        assert!(counts.rotated >= 1, "rotated view must agree: {counts:?}");
        assert!(counts.best() >= 1);
    }

    #[test]
    fn centered_square_view_requires_the_source_aspect() {
        let cfg = VisualConfig::default();
        let f = gray(|x, y| u8::try_from((x * 7 + y * 13 + (x * y) % 19) % 256).unwrap());
        let without = build_samples(&[0], &[Some(f.clone())], &[], &cfg);
        let with = build_samples_with_aspect(&[0], &[Some(f)], &[], &cfg, Some((1920, 1080)));
        assert!(without[0].phash_square.is_none());
        assert!(with[0].phash_square.is_some());
        assert!(without[0].phash_rot90.is_some());
    }
}
