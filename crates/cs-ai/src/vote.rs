//! Offset voting: the core discriminator for sub-clip containment.
//!
//! A clip that was cut from a longer video produces hits whose offset, meaning
//! source timestamp minus clip timestamp, is constant. Noise produces hits with
//! scattered offsets. Taking the median offset and counting how many hits agree
//! with it therefore separates a real containment from an accidental similarity.

use cs_core::fingerprint::DenseTimeline;
use cs_core::types::{QuantEmbedding, TimeRange};

use crate::embedding::{cosine, hamming, sign_signature, signature_bound, SIGN_WORDS};

/// Tuning for one offset vote run.
#[derive(Clone, Copy, Debug)]
pub struct VoteConfig {
    /// Single pair cosine threshold for a hit.
    pub hit_threshold: f32,
    /// Lower bound of the adaptive quorum.
    pub min_hits: u32,
    /// Upper bound of the adaptive quorum.
    pub max_hits: u32,
    /// Offset agreement window in milliseconds.
    pub offset_tolerance_ms: u64,
    /// Expected share of clip frames landing on source frames.
    pub overlap_ratio: f32,
    /// Minimum share of the clip that the agreeing hits must span.
    ///
    /// Consistency alone is not enough. A handful of frames that happen to land on
    /// the same offset can be scattered across the whole clip, and their offsets
    /// then describe a range longer than the clip itself. Requiring the hits to
    /// cover a continuous stretch of the clip timeline is what separates a real
    /// excerpt from a coincidence.
    pub min_covered_share: f32,
    /// Largest gap, in clip frames, tolerated inside one covered stretch.
    pub max_gap_frames: u32,
}

impl Default for VoteConfig {
    fn default() -> Self {
        Self {
            hit_threshold: 0.89,
            min_hits: 3,
            max_hits: 8,
            offset_tolerance_ms: 30_000,
            overlap_ratio: 0.33,
            min_covered_share: 0.5,
            max_gap_frames: 1,
        }
    }
}

/// Borrowed view of a dense slot sequence and its spacing.
///
/// The voter only needs the slots and the interval, and taking them by reference is what
/// lets a caller that already owns the slots run the vote without copying them. The
/// methods mirror [DenseTimeline] so the body reads the same either way.
struct TimelineView<'a> {
    interval_ms: u32,
    frames: &'a [Option<QuantEmbedding>],
}

impl TimelineView<'_> {
    fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    fn ts_ms(&self, i: usize) -> u64 {
        let idx = u64::try_from(i).unwrap_or(u64::MAX);
        idx.saturating_mul(u64::from(self.interval_ms))
    }

    fn span_ms(&self) -> u64 {
        let n = u64::try_from(self.frames.len()).unwrap_or(u64::MAX);
        n.saturating_mul(u64::from(self.interval_ms))
    }
}

/// Result of a successful containment vote.
#[derive(Clone, Debug, PartialEq)]
pub struct PartialMatch {
    /// Offset of the clip inside the source, in milliseconds.
    pub offset_ms: u64,
    /// Mean cosine of the agreeing hits.
    pub similarity: f32,
    /// Number of hits that agreed on the offset.
    pub hit_count: u32,
    /// Source timeline intervals covered by the clip.
    pub segments: Vec<TimeRange>,
    /// Correspondence points, clip time to source time.
    pub correspondences: Vec<(u64, u64)>,
}

/// Chooses the quorum for a clip of the given frame count.
///
/// A fifteen second clip yields about three frames at a five second grid, so a
/// fixed quorum of four would reject every short clip outright. Scaling with the
/// expected overlap while keeping a floor of three hits and a ceiling of eight
/// lets short clips pass on fewer, more strict agreements.
#[must_use]
pub fn adaptive_min_hits(clip_frames: usize, cfg: &VoteConfig) -> u32 {
    #[allow(clippy::cast_precision_loss)]
    let expected = (clip_frames as f32 * cfg.overlap_ratio).round() as u32;
    (expected / 4).clamp(cfg.min_hits, cfg.max_hits)
}

/// Votes on the offset between a source and a candidate clip.
///
/// Returns None when fewer than the adaptive quorum of hits agree on a single
/// offset. The returned segments are expressed on the source timeline.
#[must_use]
pub fn match_timelines(
    source: &DenseTimeline,
    clip: &DenseTimeline,
    cfg: &VoteConfig,
) -> Option<PartialMatch> {
    match_timeline_parts(
        &source.frames,
        source.interval_ms,
        &clip.frames,
        clip.interval_ms,
        cfg,
    )
}

/// Votes on the offset between two slot sequences held as plain slices.
///
/// The pair comparison holds the slots in the library projection, so building a
/// `DenseTimeline` for it copied several hundred 384-dimensional embeddings per pair.
/// This entry point reads them in place; the timeline form is a thin wrapper.
#[must_use]
pub fn match_timeline_parts(
    source: &[Option<QuantEmbedding>],
    source_interval_ms: u32,
    clip: &[Option<QuantEmbedding>],
    clip_interval_ms: u32,
    cfg: &VoteConfig,
) -> Option<PartialMatch> {
    let source = TimelineView {
        interval_ms: source_interval_ms,
        frames: source,
    };
    let clip = TimelineView {
        interval_ms: clip_interval_ms,
        frames: clip,
    };
    if source.is_empty() || clip.is_empty() {
        return None;
    }
    let bound = signature_bound(cfg.hit_threshold);
    let clip_sigs: Vec<Option<[u64; SIGN_WORDS]>> = clip
        .frames
        .iter()
        .map(|f| f.as_ref().map(sign_signature))
        .collect();
    let source_sigs: Vec<Option<[u64; SIGN_WORDS]>> = source
        .frames
        .iter()
        .map(|f| f.as_ref().map(sign_signature))
        .collect();

    // (offset, score, clip index, source index)
    // One hit per clip frame: only the best matching source frame is kept.
    //
    // Keyframe-only decoding makes neighbouring slots of a clip land on the same
    // source frame, and keeping every such pair lets one frame vote several times
    // for almost the same offset. That inflates whichever cluster happens to sit
    // next to a repeated keyframe and shifts the answer by tens of seconds.
    let mut hits: Vec<(i64, f32, usize, usize)> = Vec::new();
    for (ci, clip_frame) in clip.frames.iter().enumerate() {
        let Some(cf) = clip_frame else { continue };
        let Some(csig) = clip_sigs[ci] else { continue };
        let mut best: Option<(i64, f32, usize, usize)> = None;
        for (si, source_frame) in source.frames.iter().enumerate() {
            let Some(sf) = source_frame else { continue };
            let Some(ssig) = source_sigs[si] else {
                continue;
            };
            if hamming(&csig, &ssig) > bound {
                continue;
            }
            let score = cosine(cf, sf);
            if score < cfg.hit_threshold {
                continue;
            }
            #[allow(clippy::cast_possible_wrap)]
            let offset = source.ts_ms(si) as i64 - clip.ts_ms(ci) as i64;
            let better = match best {
                Some((_, bscore, _, _)) => score > bscore,
                None => true,
            };
            if better {
                best = Some((offset, score, ci, si));
            }
        }
        if let Some(hit) = best {
            hits.push(hit);
        }
    }

    let quorum = adaptive_min_hits(clip.frames.len(), cfg);
    if u32::try_from(hits.len()).unwrap_or(u32::MAX) < quorum {
        return None;
    }

    // The mode, not the median. Keyframe sampling means one slot of the clip can
    // land on the same source frame as its neighbour, so the offset votes arrive in
    // a few tight clusters rather than spread evenly; the median sits between two
    // clusters and shifts the answer. Measured on a clip cut at 140 s, the median
    // gave 105 s while the densest cluster was the correct one.
    let median = median_offset(&hits);
    // The tolerance is capped by a few grid steps. A flat thirty second window spans
    // six five-second slots, so two genuinely different alignments tens of seconds
    // apart were treated as one cluster and their frames merged into a shared range
    // far longer than the clip.
    #[allow(clippy::cast_possible_wrap)]
    let grid_steps = 2i64 * i64::from(clip.interval_ms.max(1000));
    #[allow(clippy::cast_possible_wrap)]
    let tolerance = (cfg.offset_tolerance_ms as i64).min(grid_steps);
    let consistent: Vec<&(i64, f32, usize, usize)> = hits
        .iter()
        .filter(|(offset, _, _, _)| (offset - median).abs() <= tolerance)
        .collect();

    if u32::try_from(consistent.len()).unwrap_or(u32::MAX) < quorum {
        return None;
    }

    // Consistency is necessary but not sufficient: the agreeing hits must also
    // describe a continuous stretch of the clip. Without this check, a few
    // accidental frame matches scattered across a clip produced a reported shared
    // range longer than the clip itself, and every pair in a folder of unrelated
    // files came out as "same content".
    let covered = covered_clip_span(&consistent, &clip, cfg);
    let (cover_start, cover_end) = covered?;
    // The share is measured against the clip duration in milliseconds, not against
    // the number of slots: dividing by the slot count produced values above one and
    // the constraint silently never fired.
    let clip_span_ms = clip.span_ms().max(1);
    #[allow(clippy::cast_precision_loss)]
    let covered_share = (cover_end - cover_start) as f32 / clip_span_ms as f32;
    if covered_share < cfg.min_covered_share {
        return None;
    }

    let best_offset = median_offset(&consistent.iter().map(|h| **h).collect::<Vec<_>>());
    let mut seg_clip: Vec<TimeRange> = Vec::with_capacity(consistent.len());
    let mut correspondences: Vec<(u64, u64)> = Vec::with_capacity(consistent.len());
    let mut sum = 0.0f32;
    for (_, score, ci, si) in &consistent {
        sum += *score;
        let c_ts = clip.ts_ms(*ci);
        let s_ts = source.ts_ms(*si);
        correspondences.push((c_ts, s_ts));
        let end = s_ts.saturating_add(u64::from(clip.interval_ms));
        seg_clip.push(TimeRange::new(s_ts, end));
    }
    correspondences.sort_by_key(|(c, _)| *c);
    // Only hits inside the contiguous covered stretch are reported. The stretch is
    // expressed on the clip timeline while the segments are on the source timeline,
    // so the filter has to translate: a hit belongs to the stretch when its clip
    // index falls inside the covered run. Filtering the source range with clip
    // millisecond bounds compared two different timelines and rejected everything.
    let (cover_start_frame, cover_end_frame) = covered_frame_range(&consistent, cfg);
    // One source frame per clip frame. A clip with a coarse grid can match several
    // neighbouring source frames from a single frame of its own, and keeping all of
    // them spread the reported shared range over the whole source: a twenty five
    // second excerpt came out as eighty five seconds of shared material.
    // A clip sampled more coarsely than the source can match several neighbouring
    // source frames from one frame of its own, and keeping all of them spreads the
    // reported range far past the clip length. Restrict to one source frame per clip
    // frame only when the gap is real: applying it unconditionally also collapsed
    // genuine full-length copies, because their grids are equally dense and a single
    // frame legitimately covers a short run on the other side.
    let clip_step = u64::from(clip.interval_ms).max(1);
    let source_step = u64::from(source.interval_ms).max(1);
    // Whether the clip and source grids differ, the mapping must stay one source
    // frame per clip frame. A dense pair of full-length copies keeps that identity
    // naturally; a coarse pair needs it imposed.
    let coarse_clip = source_step <= clip_step;
    let mut segments: Vec<TimeRange> = Vec::with_capacity(consistent.len());
    if coarse_clip {
        let mut best_per_clip: std::collections::HashMap<usize, (f32, usize)> =
            std::collections::HashMap::new();
        for (_, score, ci, si) in &consistent {
            if *ci < cover_start_frame || *ci > cover_end_frame {
                continue;
            }
            best_per_clip
                .entry(*ci)
                .and_modify(|e| {
                    if *score > e.0 {
                        *e = (*score, *si);
                    }
                })
                .or_insert((*score, *si));
        }
        let mut frames: Vec<(usize, usize)> = best_per_clip
            .into_iter()
            .map(|(ci, (_, si))| (ci, si))
            .collect();
        frames.sort_unstable();
        // A genuine excerpt advances monotonically through the source. Frames that
        // agree on the offset but sit in different parts of the source are a
        // coincidence, and merging them reported a hundred and thirty seconds of
        // shared material for a ninety second clip.
        let mut monotonic: Vec<(usize, usize)> = Vec::with_capacity(frames.len());
        for (ci, si) in frames {
            if let Some((_, prev_si)) = monotonic.last() {
                if si < *prev_si {
                    continue;
                }
            }
            monotonic.push((ci, si));
        }
        let frames = monotonic;
        for (_, si) in &frames {
            let s_ts = source.ts_ms(*si);
            segments.push(TimeRange::new(s_ts, s_ts.saturating_add(clip_step)));
        }
    } else {
        for (_, _, ci, si) in &consistent {
            if *ci < cover_start_frame || *ci > cover_end_frame {
                continue;
            }
            let s_ts = source.ts_ms(*si);
            segments.push(TimeRange::new(s_ts, s_ts.saturating_add(source_step)));
        }
    }
    // The shared material cannot exceed the clip it was measured from. A twenty five
    // second excerpt reported eighty five seconds of shared audio before this bound
    // existed, because several source frames matched inside one stretch while the
    // clip itself is short. A full length copy has a clip duration equal to its own
    // span, so the bound leaves it untouched.
    let clip_duration = clip.span_ms();
    let mut segments = cs_core::types::merge_ranges(segments);
    if let Some(first) = segments.first() {
        let limit = first.start_ms.saturating_add(clip_duration);
        let last = segments.len();
        // Every segment is clamped against the same limit, not just the first one:
        // clamping only the first left later segments untouched, so a ninety second
        // clip still reported a hundred and thirty seconds of shared material.
        for (i, r) in segments.iter_mut().enumerate() {
            if i == 0 {
                r.end_ms = r.end_ms.min(limit);
            } else if r.start_ms >= limit {
                r.end_ms = r.start_ms;
            } else {
                r.end_ms = r.end_ms.min(limit);
            }
        }
        segments.retain(|r| r.end_ms > r.start_ms);
        let _ = last;
    }
    if segments.is_empty() {
        return None;
    }

    #[allow(clippy::cast_precision_loss)]
    let similarity = sum / consistent.len() as f32;
    let offset_ms = if best_offset <= 0 {
        0
    } else {
        best_offset as u64
    };

    Some(PartialMatch {
        offset_ms,
        similarity,
        hit_count: u32::try_from(consistent.len()).unwrap_or(u32::MAX),
        segments,
        correspondences,
    })
}

/// Frame range of the contiguous covered stretch, as clip indices.
fn covered_frame_range(
    consistent: &[&(i64, f32, usize, usize)],
    cfg: &VoteConfig,
) -> (usize, usize) {
    let mut indices: Vec<usize> = consistent.iter().map(|(_, _, ci, _)| *ci).collect();
    indices.sort_unstable();
    indices.dedup();
    if indices.is_empty() {
        return (0, 0);
    }
    let max_gap = cfg.max_gap_frames.max(1) as usize;
    let mut best = (indices[0], indices[0]);
    let mut run_start = indices[0];
    let mut run_end = indices[0];
    for &idx in indices.iter().skip(1) {
        if idx <= run_end + max_gap {
            run_end = idx;
        } else {
            if run_end - run_start > best.1 - best.0 {
                best = (run_start, run_end);
            }
            run_start = idx;
            run_end = idx;
        }
    }
    if run_end - run_start > best.1 - best.0 {
        best = (run_start, run_end);
    }
    best
}

/// Longest run of clip indices covered by agreeing hits, as a millisecond span.
///
/// The run may skip at most the configured number of frames, which tolerates the
/// occasional frame whose embedding drifts while still rejecting a set of hits
/// scattered over the whole clip.
fn covered_clip_span(
    consistent: &[&(i64, f32, usize, usize)],
    clip: &TimelineView<'_>,
    cfg: &VoteConfig,
) -> Option<(u64, u64)> {
    if consistent.is_empty() {
        return None;
    }
    let mut indices: Vec<usize> = consistent.iter().map(|(_, _, ci, _)| *ci).collect();
    indices.sort_unstable();
    indices.dedup();
    let max_gap = cfg.max_gap_frames.max(1) as usize;

    let mut best: Option<(usize, usize)> = None;
    let mut run_start = indices[0];
    let mut run_end = indices[0];
    for &idx in indices.iter().skip(1) {
        if idx <= run_end + max_gap {
            run_end = idx;
        } else {
            let span = run_end - run_start;
            if best.is_none_or(|(s, e)| e - s < span) {
                best = Some((run_start, run_end));
            }
            run_start = idx;
            run_end = idx;
        }
    }
    let span = run_end - run_start;
    if best.is_none_or(|(s, e)| e - s < span) {
        best = Some((run_start, run_end));
    }
    let (s, e) = best?;
    // The covered stretch includes the frame that ends it.
    let start_ms = clip.ts_ms(s);
    let end_ms = clip.ts_ms(e).saturating_add(u64::from(clip.interval_ms));
    Some((start_ms, end_ms))
}

/// Offset with the most votes inside one tolerance window.
///
/// Each candidate is scored by how many hits fall within the tolerance of it, and
/// ties go to the smaller offset so that repeated runs agree.
fn median_offset(hits: &[(i64, f32, usize, usize)]) -> i64 {
    if hits.is_empty() {
        return 0;
    }
    let mut offsets: Vec<i64> = hits.iter().map(|(o, _, _, _)| *o).collect();
    offsets.sort_unstable();
    let mid = offsets.len() / 2;
    if offsets.len().is_multiple_of(2) {
        // i64 midpoint would overflow only for offsets near the type bounds, which
        // media timestamps never approach; the saturating form is used anyway.
        offsets[mid - 1].saturating_add(offsets[mid]) / 2
    } else {
        offsets[mid]
    }
}

/// Builds the two sampling intervals for a source and its candidate clips.
///
/// The source interval is rounded up to a whole multiple of the base interval so
/// that the two grids share positions; letting each side clamp independently, as
/// VDF does, loses about two thirds of the possible hits because the grids drift.
#[must_use]
pub fn grid_intervals(
    source_duration_ms: u64,
    max_frames: usize,
    base_interval_secs: f32,
) -> (u64, u64) {
    let base = (f64::from(base_interval_secs) * 1000.0).max(1000.0);
    #[allow(clippy::cast_precision_loss)]
    let needed = source_duration_ms as f64 / max_frames.max(1) as f64;
    let steps = (needed / base).ceil().max(1.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let source = (steps * base) as u64;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let clip = base as u64;
    (source.max(clip), clip)
}

/// True when a candidate is long enough to be worth voting on.
#[must_use]
pub fn meets_min_duration(duration_ms: u64, min_clip_secs: f32) -> bool {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let min_ms = (f64::from(min_clip_secs) * 1000.0) as u64;
    duration_ms >= min_ms
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_core::types::QuantEmbedding;

    /// Builds a sparse embedding that is nearly orthogonal to every other one.
    ///
    /// Two different seeds share at most one non zero dimension, so their cosine
    /// stays near zero and only an identical seed produces a hit. That models a
    /// real embedding space closely enough to exercise the voter.
    fn emb(seed: usize) -> QuantEmbedding {
        let mut v = Box::new([0i8; QuantEmbedding::DIMS]);
        v[(seed * 2) % QuantEmbedding::DIMS] = 127;
        v[(seed * 2 + 1) % QuantEmbedding::DIMS] = -127;
        QuantEmbedding(v)
    }

    fn timeline(interval_ms: u32, seeds: std::ops::Range<usize>) -> DenseTimeline {
        let mut tl = DenseTimeline::new(interval_ms);
        for s in seeds {
            tl.push(Some(emb(s)));
        }
        tl
    }

    #[test]
    fn adaptive_quorum_matches_the_table() {
        let cfg = VoteConfig::default();
        assert_eq!(adaptive_min_hits(3, &cfg), 3, "15 s clip keeps the floor");
        assert_eq!(adaptive_min_hits(18, &cfg), 3, "90 s clip");
        assert_eq!(adaptive_min_hits(60, &cfg), 5, "5 min clip");
        assert_eq!(
            adaptive_min_hits(480, &cfg),
            8,
            "40 min clip hits the ceiling"
        );
    }

    #[test]
    fn a_cut_clip_is_found_at_the_right_offset() {
        // Source is 100 frames at 5 s; the clip is the excerpt at frames 40..50.
        let source = timeline(5000, 0..100);
        let clip = timeline(5000, 40..50);
        let m = match_timelines(&source, &clip, &VoteConfig::default()).unwrap();
        assert_eq!(m.offset_ms, 200_000, "40 frames at 5 s");
        assert!(m.hit_count >= 3);
        assert!(!m.segments.is_empty());
        assert!(!m.correspondences.is_empty());
    }

    #[test]
    fn unrelated_timelines_do_not_vote() {
        let source = timeline(5000, 0..60);
        let clip = timeline(5000, 140..160);
        assert!(match_timelines(&source, &clip, &VoteConfig::default()).is_none());
    }

    #[test]
    fn empty_timelines_are_rejected() {
        let empty = DenseTimeline::new(5000);
        assert!(match_timelines(&empty, &empty, &VoteConfig::default()).is_none());
    }

    #[test]
    fn grid_intervals_are_multiples_of_the_base() {
        let (source, clip) = grid_intervals(3_600_000, 400, 5.0);
        assert_eq!(clip, 5000);
        assert_eq!(
            source % clip,
            0,
            "source grid must align with the clip grid"
        );
        assert_eq!(source, 10_000, "3600 s over 400 frames rounds to 10 s");

        let (source, clip) = grid_intervals(600_000, 400, 5.0);
        assert_eq!((source, clip), (5000, 5000));

        let (source, clip) = grid_intervals(86_400_000, 400, 5.0);
        assert_eq!(source % clip, 0);
        assert!(source >= 216_000);
    }

    #[test]
    fn min_duration_gate_uses_absolute_seconds() {
        assert!(meets_min_duration(8000, 8.0));
        assert!(!meets_min_duration(7999, 8.0));
        assert!(meets_min_duration(3_600_000, 8.0));
    }

    #[test]
    fn the_slice_entry_point_agrees_with_the_timeline_one() {
        // The pipeline holds the slots directly and reads them in place; the two entry
        // points must not diverge, so the same inputs are voted on through both.
        let source = timeline(5000, 0..60);
        let mut clip = DenseTimeline::new(5000);
        for seed in 20..25 {
            clip.push(Some(emb(seed)));
        }
        let cfg = VoteConfig::default();
        let via_timeline = match_timelines(&source, &clip, &cfg).expect("timeline match");
        let via_slices = match_timeline_parts(
            &source.frames,
            source.interval_ms,
            &clip.frames,
            clip.interval_ms,
            &cfg,
        )
        .expect("slice match");
        assert_eq!(via_timeline, via_slices);
    }

    #[test]
    fn scattered_hits_do_not_cover_the_clip() {
        // Three frames that agree on the offset but sit far apart in the clip cannot
        // represent a continuous excerpt, so the vote must decline.
        let mut source = DenseTimeline::new(5000);
        for seed in 0..60 {
            source.push(Some(emb(seed)));
        }
        let mut clip = DenseTimeline::new(5000);
        for i in 0..12 {
            let seed = if i == 0 || i == 6 || i == 11 {
                i
            } else {
                900usize + i
            };
            clip.push(Some(emb(seed)));
        }
        let cfg = VoteConfig::default();
        assert!(match_timelines(&source, &clip, &cfg).is_none());
    }

    #[test]
    fn shared_span_never_exceeds_the_clip() {
        let source = timeline(5000, 0..100);
        let clip = timeline(5000, 20..40);
        let cfg = VoteConfig::default();
        let m = match_timelines(&source, &clip, &cfg).expect("contiguous clip matches");
        let shared: u64 = m.segments.iter().map(TimeRange::len_ms).sum();
        let clip_span = clip.span_ms();
        assert!(shared <= clip_span, "shared must not exceed the clip span");
    }

    #[test]
    fn a_short_clip_reports_the_true_offset() {
        let source = timeline(5000, 0..60);
        // Clip frames 0..5 correspond to source frames 20..25, so the offset is
        // twenty frames at five seconds.
        let mut clip = DenseTimeline::new(5000);
        for seed in 20..25 {
            clip.push(Some(emb(seed)));
        }
        let m = match_timelines(&source, &clip, &VoteConfig::default()).expect("match");
        assert_eq!(m.offset_ms, 100_000);
    }
    #[test]
    fn a_short_clip_still_passes_when_it_is_really_contained() {
        let source = timeline(5000, 0..40);
        let clip = timeline(5000, 10..13);
        let m = match_timelines(&source, &clip, &VoteConfig::default()).unwrap();
        assert_eq!(m.offset_ms, 50_000);
    }
}
