//! Audio segment matching: window voting, refinement, merging, echo removal.
//!
//! The pipeline follows VideoCull's sound search, which is the cheapest way to
//! recall shared audio: build an inverted index, slide a ten second window over
//! every track, vote each hit onto an offset, keep offsets with enough votes, then
//! refine and merge the surviving windows into segments.

use cs_core::types::{AudioWord, FileId, TimeRange};
use cs_core::AudioConfig;
use cs_index::AudioIndex;

/// One shared segment between two tracks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    /// Start of the shared region inside the first track, in words.
    pub start_a: u32,
    /// Start of the shared region inside the second track, in words.
    pub start_b: u32,
    /// Length of the shared region in words.
    pub len: u32,
    /// Bit agreement of the two regions, in 0..=1.
    pub sim: f32,
}

impl Segment {
    /// End of the segment inside the first track, in words.
    #[must_use]
    pub fn end_a(&self) -> u32 {
        self.start_a.saturating_add(self.len)
    }

    /// End of the segment inside the second track, in words.
    #[must_use]
    pub fn end_b(&self) -> u32 {
        self.start_b.saturating_add(self.len)
    }
}

/// A track plus its word sequence, as consumed by the matcher.
#[derive(Clone, Copy, Debug)]
pub struct Track<'a> {
    /// Identity of the file.
    pub id: FileId,
    /// Chroma words of the file.
    pub words: &'a [AudioWord],
}

/// Result of comparing two tracks.
#[derive(Clone, Debug, PartialEq)]
pub struct TrackMatch {
    /// First track.
    pub a: FileId,
    /// Second track.
    pub b: FileId,
    /// Shared segments, sorted by position in track a.
    pub segments: Vec<Segment>,
    /// Total shared words after merging.
    pub shared_words: u32,
}

impl TrackMatch {
    /// Share of the shorter track that is shared, in 0..=1.
    #[must_use]
    pub fn share_of_shorter(&self, len_a: usize, len_b: usize) -> f32 {
        let shorter = len_a.min(len_b);
        if shorter == 0 {
            return 0.0;
        }
        #[allow(clippy::cast_precision_loss)]
        {
            self.shared_words as f32 / shorter as f32
        }
    }
}

/// Compares every pair of tracks and returns the ones with shared audio.
///
/// Every window votes on the offset of a possible partner; windows whose winning
/// offset accumulates enough votes become candidates, and their agreement is then
/// measured directly so that a lucky offset cannot pass on votes alone.
#[must_use]
pub fn find_shared_audio(tracks: &[Track<'_>], cfg: &AudioConfig) -> Vec<TrackMatch> {
    if tracks.len() < 2 || cfg.window_words == 0 || cfg.window_step == 0 {
        return Vec::new();
    }
    let words: Vec<(FileId, &[AudioWord])> = tracks.iter().map(|t| (t.id, t.words)).collect();
    let index = AudioIndex::build(
        &words,
        cfg.index_step,
        cfg.common_word_share,
        cfg.common_limit,
    );
    if index.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    for (i, a) in tracks.iter().enumerate() {
        for b in tracks.iter().skip(i + 1) {
            // Both directions are searched. Window voting walks one track and looks
            // the other up, so the recall boundary depends on which side is walked:
            // a clip that starts mid window is only found from one direction.
            // Preference goes to the direction with the higher mean block
            // agreement; raw length only breaks a tie, because a walk that grows
            // past the real end produces a longer segment that is also wrong.
            let forward = compare_pair(a, b, &index, cfg);
            let backward = compare_pair(b, a, &index, cfg);
            let forward_len: u32 = forward.iter().map(|s| s.len).sum();
            let backward_len: u32 = backward.iter().map(|s| s.len).sum();
            let forward_quality = mean_bit_quality(&forward, a.words, b.words);
            let backward_quality = mean_bit_quality(&backward, b.words, a.words);
            let tie = (backward_quality - forward_quality).abs() <= 1e-4;
            let prefer_backward =
                backward_quality > forward_quality || (tie && backward_len > forward_len);
            let segments = if prefer_backward {
                backward
                    .into_iter()
                    .map(|s| Segment {
                        start_a: s.start_b,
                        start_b: s.start_a,
                        len: s.len,
                        sim: s.sim,
                    })
                    .collect()
            } else {
                forward
            };
            if segments.is_empty() {
                continue;
            }
            let shared: u32 = segments.iter().map(|s| s.len).sum();
            if !passes_share_filter(shared, a.words.len(), b.words.len(), cfg) {
                continue;
            }
            out.push(TrackMatch {
                a: a.id,
                b: b.id,
                segments,
                shared_words: shared,
            });
        }
    }
    out
}

/// Mean bit agreement of a segment list, used to choose between walk directions.
fn mean_bit_quality(segments: &[Segment], first: &[AudioWord], second: &[AudioWord]) -> f32 {
    if segments.is_empty() {
        return 0.0;
    }
    let mut total = 0.0f32;
    let mut weight = 0u32;
    for s in segments {
        let a0 = usize::try_from(s.start_a).unwrap_or(0);
        let b0 = usize::try_from(s.start_b).unwrap_or(0);
        let n = usize::try_from(s.len).unwrap_or(0);
        if a0 + n > first.len() || b0 + n > second.len() || n == 0 {
            continue;
        }
        total += bit_similarity(&first[a0..a0 + n], &second[b0..b0 + n]) * s.len as f32;
        weight += s.len;
    }
    if weight == 0 {
        0.0
    } else {
        total / weight as f32
    }
}

/// Applies the share filter, with the long-shared escape hatch.
///
/// A five minute stretch of shared audio is convincing on its own, so it is kept
/// even when it covers a small fraction of a long recording.
#[must_use]
pub fn passes_share_filter(
    shared_words: u32,
    len_a: usize,
    len_b: usize,
    cfg: &AudioConfig,
) -> bool {
    let shorter = len_a.min(len_b);
    if shorter == 0 {
        return false;
    }
    #[allow(clippy::cast_precision_loss)]
    let share = shared_words as f32 / shorter as f32;
    if share >= cfg.min_share {
        return true;
    }
    #[allow(clippy::cast_precision_loss)]
    let shared_secs = shared_words as f32 / cfg.words_per_sec().max(0.01);
    shared_secs >= cfg.long_shared_secs as f32
}

fn compare_pair(
    a: &Track<'_>,
    b: &Track<'_>,
    index: &AudioIndex,
    cfg: &AudioConfig,
) -> Vec<Segment> {
    let window = cfg.window_words as usize;
    let step = cfg.window_step as usize;
    if a.words.len() < window || b.words.len() < window {
        return Vec::new();
    }

    let mut raw: Vec<Segment> = Vec::new();
    let mut start = 0usize;
    while start + window <= a.words.len() {
        let slice = &a.words[start..start + window];
        if let Some(offset) = vote_window(slice, index, b.id, cfg) {
            #[allow(clippy::cast_possible_truncation)]
            let start_a = start as u32;
            if let Some(seg) = refine(slice, start_a, b.words, offset, cfg) {
                raw.push(seg);
            }
        }
        start += step;
    }

    let merged = merge_segments(raw, cfg);
    // Window granularity limits how precisely a boundary can be placed: the first
    // window that clears the threshold may start one whole step late, which on a
    // five second grid already exceeds the offset budget. The edges are therefore
    // walked outwards in small blocks while the agreement still holds.
    // The shorter track bounds how much of the longer one can be shared: a thirty
    // second excerpt cannot legitimately cover fifty seconds of its source. Without
    // this cap the forward walk keeps accepting blocks past the real end whenever
    // the following audio happens to be similar enough.
    let max_len = a.words.len().min(b.words.len());
    let refined: Vec<Segment> = merged
        .into_iter()
        .map(|s| refine_edges(a.words, b.words, s, max_len, cfg))
        .collect();
    suppress_echoes(dedup_overlaps(refined))
}

fn vote_window(
    slice: &[AudioWord],
    index: &AudioIndex,
    b_id: FileId,
    cfg: &AudioConfig,
) -> Option<i64> {
    let spread = i64::from(cfg.vote_spread.max(1));
    let mut votes: std::collections::HashMap<i64, u32> = std::collections::HashMap::new();
    for (pos, &w) in slice.iter().enumerate() {
        #[allow(clippy::cast_possible_truncation)]
        let pos_i64 = pos as i64;
        index.lookup(w, |track, other_pos| {
            if track != b_id {
                return;
            }
            // The offset is signed: the clip may start anywhere inside the source,
            // so a window that sits early in the source carries a negative offset.
            let offset = i64::from(other_pos) - pos_i64;
            let bucket = offset.div_euclid(spread);
            *votes.entry(bucket).or_insert(0) += 1;
        });
    }
    // Ties are broken by the smallest bucket, not by hash order. Relying on the
    // iterator order of a HashMap made the winning offset vary between runs of the
    // same comparison, which showed up as a twenty second swing in the reported
    // sub-clip offset for identical inputs.
    let (&best_bucket, &count) = votes
        .iter()
        .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))?;
    if count < cfg.min_votes {
        return None;
    }
    Some(best_bucket * spread)
}

fn refine(
    slice: &[AudioWord],
    start_a: u32,
    other: &[AudioWord],
    offset: i64,
    cfg: &AudioConfig,
) -> Option<Segment> {
    let spread = i64::from(cfg.refine_words.max(1));
    let mut best: Option<Segment> = None;
    for delta in -spread..=spread {
        // The vote offset is already the absolute start of the shared region in
        // the other track: b[start_b + i] == a[start_a + i] means
        // start_b = other_pos - i, independent of where the window sits.
        let candidate = offset + delta;
        if candidate < 0 {
            continue;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let start_b = candidate as usize;
        if start_b >= other.len() {
            continue;
        }
        let n = slice.len().min(other.len() - start_b);
        if n == 0 {
            continue;
        }
        let sim = bit_similarity(slice, &other[start_b..start_b + n]);
        if sim < cfg.match_similarity {
            continue;
        }
        let better = match best {
            Some(s) => sim > s.sim,
            None => true,
        };
        if better {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let start_b32 = candidate as u32;
            #[allow(clippy::cast_possible_truncation)]
            let len = n as u32;
            best = Some(Segment {
                start_a,
                start_b: start_b32,
                len,
                sim,
            });
        }
    }
    best
}

fn merge_segments(mut segments: Vec<Segment>, cfg: &AudioConfig) -> Vec<Segment> {
    if segments.len() < 2 {
        return segments;
    }
    segments.sort_by_key(|s| (s.start_a, s.start_b));
    let tolerance = i64::from(cfg.merge_offset_words.max(1));
    let mut out: Vec<Segment> = Vec::with_capacity(segments.len());
    for seg in segments {
        match out.last_mut() {
            Some(last) => {
                let offset_last = i64::from(last.start_b) - i64::from(last.start_a);
                let offset_new = i64::from(seg.start_b) - i64::from(seg.start_a);
                // Adjacency is required on both timelines: a segment that agrees on
                // the offset but jumps ahead in the first track is a second, separate
                // run. Merging those without the position check stretched a ninety
                // second clip into a hundred and thirty seconds of shared audio.
                let contiguous = i64::from(seg.start_a) <= i64::from(last.end_a()) + tolerance
                    && i64::from(seg.start_b) <= i64::from(last.end_b()) + tolerance;
                if (offset_last - offset_new).abs() <= tolerance && contiguous {
                    let end = last.end_a().max(seg.end_a());
                    last.len = end.saturating_sub(last.start_a);
                    last.sim = (last.sim + seg.sim) / 2.0;
                    continue;
                }
                out.push(seg);
            }
            None => out.push(seg),
        }
    }
    out
}

/// Drops segments that a longer segment already covers on both timelines.
///
/// A repeated chorus yields the same audio at several offsets; only the longest
/// aligned region carries information about where the two files overlap.
fn suppress_echoes(segments: Vec<Segment>) -> Vec<Segment> {
    let mut out: Vec<Segment> = Vec::with_capacity(segments.len());
    for seg in segments {
        let covered = out.iter().any(|other| {
            other.len > seg.len
                && other.start_a <= seg.start_a
                && other.end_a() >= seg.end_a()
                && other.start_b <= seg.start_b
                && other.end_b() >= seg.end_b()
        });
        if !covered {
            out.push(seg);
        }
    }
    out
}

/// Drops segments whose source range lies inside another segment of the same pair.
///
/// Two overlapping windows can both clear the threshold and then grow to different
/// lengths; keeping both would report the same audio twice and make the shared
/// length exceed the clip it was measured from.
fn dedup_overlaps(segments: Vec<Segment>) -> Vec<Segment> {
    let mut out: Vec<Segment> = Vec::with_capacity(segments.len());
    for seg in segments {
        let covered = out.iter().any(|other| {
            other.start_a <= seg.start_a && other.end_a() >= seg.end_a() && other.len >= seg.len
        });
        if covered {
            continue;
        }
        out.retain(|other| {
            !(seg.start_a <= other.start_a && seg.end_a() >= other.end_a() && seg.len >= other.len)
        });
        out.push(seg);
    }
    out
}

/// Smallest edge block worth comparing, in words.
///
/// A shorter slice carries too few comparisons for the agreement rate to mean
/// anything, so the walk stops rather than judging a handful of words.
const MIN_EDGE_BLOCK: usize = 4;

/// Extends a segment backwards and forwards while short blocks still agree.
///
/// Each side is grown independently so that a clip whose match starts mid window
/// still reports its true first millisecond. The block size and the required
/// agreement both come from the configuration, so the tolerance is tunable without
/// touching this code.
fn refine_edges(
    a: &[AudioWord],
    b: &[AudioWord],
    seg: Segment,
    max_len: usize,
    cfg: &AudioConfig,
) -> Segment {
    let block = cfg.edge_block_words.max(1) as usize;
    let threshold = cfg.edge_similarity;
    let mut start_a = usize::try_from(seg.start_a).unwrap_or(0);
    let mut start_b = usize::try_from(seg.start_b).unwrap_or(0);

    // Walk backwards one block at a time. Both timelines step together, so the
    // walk stops as soon as either one runs out of audio. The final step is
    // shortened to whatever room is left: a full block only fits while both
    // cursors are at least that far from their starts, and stopping there threw
    // away up to fifteen words of a genuine match at the edge of an excerpt.
    let min_block = MIN_EDGE_BLOCK.min(block);
    while start_a > 0 && start_b > 0 {
        let step = block.min(start_a).min(start_b);
        if step < min_block {
            break;
        }
        let from_a = start_a - step;
        let from_b = start_b - step;
        let sim = bit_similarity(&a[from_a..from_a + step], &b[from_b..from_b + step]);
        if sim < threshold {
            break;
        }
        start_a = from_a;
        start_b = from_b;
    }

    // Walk forwards one block at a time. The two cursors advance together and
    // each is checked against its own track: the second cursor is *not* the
    // first one. Reading the first track's position on both timelines sent the
    // forward walk past the end of a ninety second excerpt on its very first
    // block, so every excerpt reported only the part found by window voting.
    let mut end_a = usize::try_from(seg.end_a()).unwrap_or(a.len()).min(a.len());
    let mut end_b = usize::try_from(seg.start_b)
        .unwrap_or(0)
        .saturating_add(end_a.saturating_sub(usize::try_from(seg.start_a).unwrap_or(0)))
        .min(b.len());
    while end_a < a.len() && end_b < b.len() && end_a - start_a < max_len {
        let step = block
            .min(a.len() - end_a)
            .min(b.len() - end_b)
            .min(max_len - (end_a - start_a));
        if step < min_block {
            break;
        }
        let sim = bit_similarity(&a[end_a..end_a + step], &b[end_b..end_b + step]);
        if sim < threshold {
            break;
        }
        end_a += step;
        end_b += step;
    }

    #[allow(clippy::cast_possible_truncation)]
    {
        Segment {
            start_a: start_a as u32,
            start_b: start_b as u32,
            len: (end_a.saturating_sub(start_a)).min(end_b.saturating_sub(start_b)) as u32,
            sim: seg.sim,
        }
    }
}

/// Bit agreement of two equally long word slices, in 0..=1.
///
/// Words are compared bit by bit rather than by equality. A chroma word is 32 band
/// comparisons, so a re-encode that shifts the analysis grid by a fraction of a hop
/// flips a few of those comparisons without changing the underlying audio; whole
/// word equality then collapses to near zero even for a genuine copy. On a measured
/// 30 s excerpt of a noise-bedded source, whole word agreement was 0.52 while bit
/// agreement was 0.97, and for a 90 s excerpt 0.15 against 0.92.
pub fn bit_similarity(a: &[AudioWord], b: &[AudioWord]) -> f32 {
    let n = a.len().min(b.len());
    if n == 0 {
        return 0.0;
    }
    let mut agree = 0u64;
    for i in 0..n {
        agree += u64::from(32 - (a[i] ^ b[i]).count_ones());
    }
    #[allow(clippy::cast_precision_loss)]
    {
        agree as f32 / (32.0 * n as f32)
    }
}

/// Converts segments to millisecond ranges on both timelines.
#[must_use]
pub fn segments_to_ranges(
    segments: &[Segment],
    words_per_sec: f32,
) -> (Vec<TimeRange>, Vec<TimeRange>) {
    let to_ms = |words: u32| -> u64 {
        if words_per_sec <= 0.0 {
            return 0;
        }
        #[allow(clippy::cast_precision_loss)]
        let ms = (f64::from(words) / f64::from(words_per_sec) * 1000.0).round();
        if ms <= 0.0 {
            return 0;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            ms as u64
        }
    };
    let a: Vec<TimeRange> = segments
        .iter()
        .map(|s| TimeRange::new(to_ms(s.start_a), to_ms(s.end_a())))
        .collect();
    let b: Vec<TimeRange> = segments
        .iter()
        .map(|s| TimeRange::new(to_ms(s.start_b), to_ms(s.end_b())))
        .collect();
    (a, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: u64, words: &[AudioWord]) -> Track<'_> {
        Track {
            id: FileId(id),
            words,
        }
    }

    fn sequence(seed: u32, len: usize) -> Vec<AudioWord> {
        (0..len)
            .map(|i| seed.wrapping_mul(2_654_435_761).wrapping_add(i as u32) | 0x2000_0000)
            .collect()
    }

    #[test]
    fn a_contained_region_is_found() {
        let cfg = AudioConfig::default();
        let source = sequence(1, 400);
        let clip: Vec<AudioWord> = source[120..260].to_vec();
        let found = find_shared_audio(&[track(1, &source), track(2, &clip)], &cfg);
        assert_eq!(found.len(), 1);
        let m = &found[0];
        assert!(!m.segments.is_empty());
        let first = m.segments[0];
        // Track a is the full source, so the shared region starts near word 120
        // of a; the clip's own start is near word 0.
        assert!(
            first.start_a.abs_diff(120) <= 4,
            "expected the shared region near word 120 of the source, got {}",
            first.start_a
        );
        assert!(
            first.start_b <= 4,
            "the clip start should be near word 0, got {}",
            first.start_b
        );
        assert!(first.len >= 100, "shared length was {}", first.len);
        assert!(m.share_of_shorter(source.len(), clip.len()) > 0.4);
    }

    #[test]
    fn unrelated_sequences_do_not_match() {
        let cfg = AudioConfig::default();
        let a = sequence(7, 300);
        let b = sequence(9_999, 300);
        assert!(find_shared_audio(&[track(1, &a), track(2, &b)], &cfg).is_empty());
    }

    #[test]
    fn a_short_track_is_below_the_window() {
        let cfg = AudioConfig::default();
        let a = sequence(1, 300);
        let b = sequence(1, 10);
        assert!(find_shared_audio(&[track(1, &a), track(2, &b)], &cfg).is_empty());
    }

    #[test]
    fn share_filter_uses_an_absolute_escape() {
        let cfg = AudioConfig::default();
        assert!(passes_share_filter(3_000, 100_000, 4_000, &cfg));
        assert!(!passes_share_filter(300, 100_000, 40_000, &cfg));
    }

    #[test]
    fn segments_convert_to_ranges() {
        let segs = vec![Segment {
            start_a: 0,
            start_b: 808,
            len: 808,
            sim: 0.9,
        }];
        let (a, b) = segments_to_ranges(&segs, 8.077);
        assert_eq!(a[0].start_ms, 0);
        assert!((a[0].end_ms as i64 - 100_000).abs() < 200);
        assert!((b[0].start_ms as i64 - 100_000).abs() < 200);
    }

    #[test]
    fn merging_joins_contiguous_segments_with_the_same_offset() {
        let cfg = AudioConfig::default();
        let segs = vec![
            Segment {
                start_a: 0,
                start_b: 100,
                len: 40,
                sim: 0.9,
            },
            Segment {
                start_a: 40,
                start_b: 140,
                len: 40,
                sim: 0.9,
            },
        ];
        let merged = merge_segments(segs, &cfg);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].len, 80);
    }

    #[test]
    fn echoes_are_suppressed() {
        let segs = vec![
            Segment {
                start_a: 0,
                start_b: 0,
                len: 200,
                sim: 0.95,
            },
            Segment {
                start_a: 50,
                start_b: 50,
                len: 20,
                sim: 0.9,
            },
        ];
        let out = suppress_echoes(segs);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].len, 200);
    }

    #[test]
    fn an_excerpt_keeps_its_full_length_after_edge_refinement() {
        // Edge refinement has to walk the second timeline with its own cursor. The
        // first version advanced both cursors with the first track's position, ran
        // past the end of the excerpt on the first block and reported only what
        // window voting had already found.
        let cfg = AudioConfig::default();
        let source = sequence(3, 1200);
        let clip: Vec<AudioWord> = source[400..600].to_vec();
        let found = find_shared_audio(&[track(1, &source), track(2, &clip)], &cfg);
        assert_eq!(found.len(), 1);
        let total: u32 = found[0].segments.iter().map(|s| s.len).sum();
        assert!(
            total >= 190,
            "the excerpt is 200 words but only {total} were reported"
        );
    }

    #[test]
    fn edge_refinement_recovers_a_partial_trailing_block() {
        // A block walk that only accepts whole blocks leaves up to block-1 words
        // of a real match unreported at each edge.
        let cfg = AudioConfig::default();
        let source = sequence(5, 900);
        let clip: Vec<AudioWord> = source[123..456].to_vec();
        let found = find_shared_audio(&[track(1, &source), track(2, &clip)], &cfg);
        assert_eq!(found.len(), 1);
        let total: u32 = found[0].segments.iter().map(|s| s.len).sum();
        assert!(
            total >= 328,
            "the excerpt is 333 words but only {total} were reported"
        );
    }
}
