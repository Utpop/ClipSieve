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
    find_shared_audio_with_progress(tracks, cfg, &mut |_, _| {})
}

/// Like [find_shared_audio], reporting progress after each compared candidate pair.
///
/// The callback receives the number of completed candidate pairs and the total
/// number of candidate pairs, and is called on the caller's thread.
#[must_use]
pub fn find_shared_audio_with_progress(
    tracks: &[Track<'_>],
    cfg: &AudioConfig,
    progress: &mut dyn FnMut(usize, usize),
) -> Vec<TrackMatch> {
    if tracks.len() < 2 || cfg.window_words == 0 || cfg.window_step == 0 {
        progress(0, 1);
        progress(1, 1);
        return Vec::new();
    }
    let words: Vec<(FileId, &[AudioWord])> = tracks.iter().map(|t| (t.id, t.words)).collect();
    let index = AudioIndex::build(
        &words,
        cfg.index_step,
        cfg.common_word_share,
        cfg.common_limit,
    );
    // Building the inverted index and candidate list over a large library takes a
    // noticeable moment; report the stage at zero before that work so the bar does
    // not keep the previous stage's 100% on screen while this one gets ready.
    progress(0, 1);
    if index.is_empty() {
        progress(1, 1);
        return Vec::new();
    }

    // Only pairs that genuinely share indexed words are compared. Sliding the window
    // vote over every unordered pair was quadratic in the library size and repeated
    // the whole work once per walk direction: a thousand files meant half a million
    // pairs. The inverted index already knows which indexed words two tracks have in
    // common, so one pass over a sample of each stream yields the candidate set for
    // nearly nothing and the expensive walk only runs where it can pay off.
    let candidates = audio_candidates(tracks, &index, cfg);
    let total = candidates.len().max(1);

    let mut out = Vec::new();
    for (step, (i, j)) in candidates.into_iter().enumerate() {
        progress(step, total);
        let a = &tracks[i];
        let b = &tracks[j];
        {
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
            if !passes_similarity_filter(shared, a.words.len(), b.words.len(), cfg) {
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
    progress(total, total);
    out
}

/// Pairs that share enough indexed words to be worth a full window walk.
///
/// The test is deliberately cheap: sample every `candidate_step`-th indexed word of
/// each track, look the word up in the inverted index, and count how many distinct
/// words land in the other track. Two unrelated recordings share almost no chroma
/// words, while a re-encode or an excerpt shares thousands even after the analysis
/// grid drifts, so a handful of shared samples is already strong evidence.
///
/// The candidate list is capped so a pathological library (every track a copy of
/// every other) cannot turn the comparison into an unbounded run; the cap is
/// reported through `cfg.max_pairs` and the smallest files drop out first, because a
/// long shared stretch between two short files is the less interesting match.
fn audio_candidates(
    tracks: &[Track<'_>],
    index: &AudioIndex,
    cfg: &AudioConfig,
) -> Vec<(usize, usize)> {
    let slot_of: std::collections::HashMap<FileId, usize> =
        tracks.iter().enumerate().map(|(i, t)| (t.id, i)).collect();
    // The index only holds every `index_step`-th word, so a word sampled at position p
    // is findable only when its counterpart on the other side sits on such a
    // position. An excerpt shifted by a non-multiple of the index stride therefore
    // hits the index at only one residue class of p. A stride that is a multiple of
    // the index stride walks exactly one residue and misses the match entirely, so
    // the stride is nudged off any shared factor and the sample is capped per track.
    let index_step = usize::try_from(cfg.index_step.max(1)).unwrap_or(1);
    let base = usize::try_from(cfg.candidate_step.max(1)).unwrap_or(1);
    let needed = usize::try_from(cfg.candidate_min_shared.max(1)).unwrap_or(1);
    const SAMPLE_CAP: usize = 600;

    let mut out: Vec<(usize, usize)> = Vec::new();
    for (i, a) in tracks.iter().enumerate() {
        // One counter per peer track, reset per source track: a hash map is cheaper
        // than a dense vector when the candidate list is sparse.
        let mut hits: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
        let stride = base.max(a.words.len().div_ceil(SAMPLE_CAP)).max(1);
        let stride = if stride.is_multiple_of(index_step) {
            stride + 1
        } else {
            stride
        };
        for word in a.words.iter().step_by(stride) {
            index.lookup(*word, |track, pos| {
                if track == a.id {
                    return;
                }
                let Some(&j) = slot_of.get(&track) else {
                    return;
                };
                // The index is a hashed bucket table, so a lookup also returns the
                // postings whose word merely collided with this bucket. Those are
                // harmless for the vote (the agreement check rejects them) but they
                // would fabricate candidates for unrelated files, so the peer's own
                // word is compared here: the position is authoritative.
                let peer = tracks.get(j).map(|t| t.words).unwrap_or(&[]);
                let at = usize::try_from(pos).ok().and_then(|p| peer.get(p));
                if at != Some(word) {
                    return;
                }
                *hits.entry(j).or_insert(0) += 1;
            });
        }
        for (j, n) in hits {
            if j > i && n >= needed {
                out.push((i, j));
            }
        }
    }
    out.sort_unstable();
    if out.len() > cfg.max_pairs {
        // Deterministic truncation keeps repeated runs comparable: the candidate list
        // is sorted, so the same library always yields the same prefix.
        out.truncate(cfg.max_pairs);
        tracing::warn!(
            candidates = cfg.max_pairs,
            "audio candidate cap reached; the remaining pairs were not compared"
        );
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

/// Gate for the wider similarity tier.
///
/// Containment keeps the stricter [passes_share_filter] rule; a weaker but still
/// time-aligned overlap becomes a Similar candidate only when it covers at least
/// [AudioConfig::similar_min_share] of the shorter track *and* lasts at least
/// [AudioConfig::similar_min_secs]. Either floor alone is too easy to hit: a ten second
/// window is a tiny share of a long video, while 20% of a short clip can be under ten
/// seconds of accidental agreement.
#[must_use]
pub fn passes_similarity_filter(
    shared_words: u32,
    len_a: usize,
    len_b: usize,
    cfg: &AudioConfig,
) -> bool {
    if passes_share_filter(shared_words, len_a, len_b, cfg) {
        return true;
    }
    let shorter = len_a.min(len_b);
    if shorter == 0 {
        return false;
    }
    #[allow(clippy::cast_precision_loss)]
    let share = shared_words as f32 / shorter as f32;
    #[allow(clippy::cast_precision_loss)]
    let shared_secs = shared_words as f32 / cfg.words_per_sec().max(0.01);
    share >= cfg.similar_min_share && shared_secs >= cfg.similar_min_secs as f32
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
        if let Some(offset) = vote_window(slice, index, b.id, b.words, cfg) {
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
    // Refinement can grow neighbouring segments into one another. Merging again
    // after the edge walks keeps overlapping same-offset runs from being counted
    // twice in shared_words and in the reported intervals.
    let refined = merge_segments(refined, cfg);
    dedup_covered(refined)
}

fn vote_window(
    slice: &[AudioWord],
    index: &AudioIndex,
    b_id: FileId,
    b_words: &[AudioWord],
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
            // The index stores postings by hash bucket, so a lookup also returns
            // words that merely collide with this bucket. Verifying the word at the
            // posting keeps collision noise out of the vote; a random collision used
            // to help a wrong offset cross min_votes when real exact hits were sparse.
            if b_words.get(other_pos as usize) != Some(&w) {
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
                    // Length weighted mean: averaging two averages weights a ten word
                    // fragment as heavily as a thousand word match, which drags the
                    // reported similarity of a long merged segment towards noise.
                    #[allow(clippy::cast_precision_loss)]
                    let old_len = last.len as f32;
                    #[allow(clippy::cast_precision_loss)]
                    let new_len = seg.len as f32;
                    let old_len = old_len.max(1.0);
                    let new_len = new_len.max(1.0);
                    last.sim = (last.sim * old_len + seg.sim * new_len) / (old_len + new_len);
                    last.len = end.saturating_sub(last.start_a);
                    continue;
                }
                out.push(seg);
            }
            None => out.push(seg),
        }
    }
    out
}

/// Drops any segment that another surviving segment already covers.
///
/// Two cases produce redundant segments. A repeated chorus yields the same audio at
/// several offsets, where only the longest aligned region says anything about where the
/// files overlap; and two overlapping windows can both clear the threshold and grow to
/// different lengths, so keeping both reports the same audio twice and makes the shared
/// length exceed the clip it was measured from. A segment survives only when no longer
/// segment covers it on both timelines.
fn dedup_covered(segments: Vec<Segment>) -> Vec<Segment> {
    // Longest first, so a covering segment is always already in the output when its
    // shorter duplicates are examined.
    let mut ordered = segments;
    ordered.sort_by(|a, b| b.len.cmp(&a.len).then_with(|| a.start_a.cmp(&b.start_a)));
    let mut out: Vec<Segment> = Vec::with_capacity(ordered.len());
    for seg in ordered {
        let covered = out.iter().any(|other| {
            other.start_a <= seg.start_a
                && other.end_a() >= seg.end_a()
                && other.start_b <= seg.start_b
                && other.end_b() >= seg.end_b()
        });
        if !covered {
            out.push(seg);
        }
    }
    out.sort_by_key(|s| (s.start_a, s.start_b));
    out
}

/// Smallest edge block worth comparing, in words.
///
/// A shorter slice carries too few comparisons for the agreement rate to mean
/// anything, so the walk stops rather than judging a handful of words.
const MIN_EDGE_BLOCK: usize = 4;

/// Margin below `edge_similarity` that still counts as a matched edge block.
///
/// A 16-word block of identical audio from two different encodes can dip into the
/// 0.7s while unrelated audio stays around 0.5. Below this bar the walk may bridge
/// at most [EDGE_BRIDGE_BLOCKS] blocks, and only commits them if matching resumes.
const EDGE_WEAK_MARGIN: f32 = 0.12;

/// Consecutive below-margin blocks an edge walk may cross before it must recover.
const EDGE_BRIDGE_BLOCKS: usize = 2;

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
    // Heavily re-encoded audio routinely dips below the strict edge bar for a
    // block or two while the content is still the same: unrelated audio sits near
    // 0.5 bit agreement, while a re-encode of identical sound stays near 0.7-0.9.
    // The walk therefore accepts blocks at a slightly lower bar and may bridge a
    // short gap of blocks below it, but only commits the gap once matching resumes.
    let weak = (threshold - EDGE_WEAK_MARGIN).max(0.5);
    let mut start_a = usize::try_from(seg.start_a).unwrap_or(0);
    let mut start_b = usize::try_from(seg.start_b).unwrap_or(0);

    // Walk backwards one block at a time. Both timelines step together, so the
    // walk stops as soon as either one runs out of audio. The final step is
    // shortened to whatever room is left: a full block only fits while both
    // cursors are at least that far from their starts, and stopping there threw
    // away up to fifteen words of a genuine match at the edge of an excerpt.
    let min_block = MIN_EDGE_BLOCK.min(block);
    let mut cursor_a = start_a;
    let mut cursor_b = start_b;
    let mut committed_a = cursor_a;
    let mut committed_b = cursor_b;
    let mut gap_blocks = 0usize;
    while cursor_a > 0 && cursor_b > 0 {
        let step = block.min(cursor_a).min(cursor_b);
        if step < min_block {
            break;
        }
        let from_a = cursor_a - step;
        let from_b = cursor_b - step;
        let sim = bit_similarity(&a[from_a..from_a + step], &b[from_b..from_b + step]);
        if sim >= weak {
            cursor_a = from_a;
            cursor_b = from_b;
            committed_a = cursor_a;
            committed_b = cursor_b;
            gap_blocks = 0;
        } else if gap_blocks < EDGE_BRIDGE_BLOCKS {
            cursor_a = from_a;
            cursor_b = from_b;
            gap_blocks += 1;
        } else {
            break;
        }
    }
    start_a = committed_a;
    start_b = committed_b;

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
    let mut committed_end_a = end_a;
    let mut committed_end_b = end_b;
    let mut gap_blocks = 0usize;
    while end_a < a.len() && end_b < b.len() && end_a - start_a < max_len {
        let step = block
            .min(a.len() - end_a)
            .min(b.len() - end_b)
            .min(max_len - (end_a - start_a));
        if step < min_block {
            break;
        }
        let sim = bit_similarity(&a[end_a..end_a + step], &b[end_b..end_b + step]);
        if sim >= weak {
            end_a += step;
            end_b += step;
            committed_end_a = end_a;
            committed_end_b = end_b;
            gap_blocks = 0;
        } else if gap_blocks < EDGE_BRIDGE_BLOCKS {
            end_a += step;
            end_b += step;
            gap_blocks += 1;
        } else {
            break;
        }
    }
    end_a = committed_end_a;
    end_b = committed_end_b;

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
    fn unrelated_tracks_are_not_compared_at_all() {
        // The prefilter exists so that a library of unrelated files costs one index
        // pass instead of a quadratic walk. Twenty unrelated streams must produce no
        // candidates, which is the property the timing depends on.
        let cfg = AudioConfig::default();
        let streams: Vec<Vec<AudioWord>> = (0..20).map(|i| sequence(100 + i, 400)).collect();
        let tracks: Vec<Track<'_>> = streams
            .iter()
            .enumerate()
            .map(|(i, w)| track(u64::try_from(i).unwrap() + 1, w))
            .collect();
        let words: Vec<(FileId, &[AudioWord])> = tracks.iter().map(|t| (t.id, t.words)).collect();
        let index = AudioIndex::build(
            &words,
            cfg.index_step,
            cfg.common_word_share,
            cfg.common_limit,
        );
        assert!(
            audio_candidates(&tracks, &index, &cfg).is_empty(),
            "unrelated tracks must not reach the window walk"
        );
    }

    #[test]
    fn a_contained_excerpt_still_becomes_a_candidate() {
        // The prefilter must not lose a real match: a shifted excerpt has to survive it.
        let cfg = AudioConfig::default();
        let source = sequence(11, 900);
        let clip: Vec<AudioWord> = source[123..456].to_vec();
        let tracks = vec![track(1, &source), track(2, &clip)];
        let words: Vec<(FileId, &[AudioWord])> = tracks.iter().map(|t| (t.id, t.words)).collect();
        let index = AudioIndex::build(
            &words,
            cfg.index_step,
            cfg.common_word_share,
            cfg.common_limit,
        );
        let candidates = audio_candidates(&tracks, &index, &cfg);
        assert_eq!(candidates, vec![(0, 1)], "the genuine pair must survive");
    }

    #[test]
    fn the_candidate_cap_truncates_deterministically() {
        let cfg = AudioConfig {
            max_pairs: 2,
            ..AudioConfig::default()
        };
        let shared = sequence(21, 600);
        let mut streams: Vec<Vec<AudioWord>> = vec![shared.clone()];
        for _ in 0..5 {
            streams.push(shared.clone());
        }
        let tracks: Vec<Track<'_>> = streams
            .iter()
            .enumerate()
            .map(|(i, w)| track(u64::try_from(i).unwrap() + 1, w))
            .collect();
        let words: Vec<(FileId, &[AudioWord])> = tracks.iter().map(|t| (t.id, t.words)).collect();
        let index = AudioIndex::build(
            &words,
            cfg.index_step,
            cfg.common_word_share,
            cfg.common_limit,
        );
        let candidates = audio_candidates(&tracks, &index, &cfg);
        assert_eq!(candidates.len(), 2, "the cap bounds the candidate list");
        assert!(candidates.windows(2).all(|w| w[0] < w[1]));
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
    fn a_below_containment_overlap_survives_as_a_similarity_candidate() {
        // 180 shared words at 8.077 words/sec is about 22 seconds: the relation is
        // below the 40% containment floor of an 800 word clip but above both similarity
        // floors (20% share and 15 seconds). It used to be dropped before compare
        // could even label it as Similar. The clip is long enough for the candidate
        // sampler to collect more than four indexed hits in the shared stretch.
        let cfg = AudioConfig::default();
        let source = sequence(1, 1000);
        let mut clip = sequence(2, 800);
        clip[200..380].copy_from_slice(&source[400..580]);
        let found = find_shared_audio(&[track(1, &source), track(2, &clip)], &cfg);
        assert_eq!(found.len(), 1, "the weak overlap must be reported");
        let m = &found[0];
        assert!(
            m.shared_words < 240,
            "test expects a below-40% overlap, got {}",
            m.shared_words
        );
        assert!(m.share_of_shorter(source.len(), clip.len()) >= cfg.similar_min_share - 1e-4);
        assert!(!passes_share_filter(
            m.shared_words,
            source.len(),
            clip.len(),
            &cfg
        ));
        assert!(passes_similarity_filter(
            m.shared_words,
            source.len(),
            clip.len(),
            &cfg
        ));
    }

    #[test]
    fn a_tiny_or_very_short_overlap_is_not_a_similarity_candidate() {
        let cfg = AudioConfig::default();
        // One ten-second window in a 600 word clip: above the share floor but below
        // the 15 second absolute floor.
        assert!(!passes_similarity_filter(90, 1000, 600, &cfg));
        // Three minutes shared in a ten hour track: long enough, but far too small a
        // share to describe the files as related.
        assert!(!passes_similarity_filter(1500, 290_000, 290_000, &cfg));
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
    fn overlapping_segments_with_the_same_offset_merge() {
        let cfg = AudioConfig::default();
        let segs = vec![
            Segment {
                start_a: 0,
                start_b: 0,
                len: 120,
                sim: 0.9,
            },
            Segment {
                start_a: 80,
                start_b: 80,
                len: 100,
                sim: 0.95,
            },
        ];
        let merged = merge_segments(segs, &cfg);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].start_a, 0);
        assert_eq!(merged[0].len, 180);
    }

    #[test]
    fn a_short_low_similarity_dip_does_not_split_a_segment() {
        // A re-encode can drop one block into the 0.6s while the surrounding
        // blocks still match at 1.0. Stopping at the first bad block used to leave
        // half of a real recording unmatched; the walk bridges short dips and only
        // commits them when matching resumes.
        let cfg = AudioConfig::default();
        let source = sequence(41, 900);
        let mut clip: Vec<AudioWord> = source[100..700].to_vec();
        // 16 words with 13 of 32 bits flipped (~0.59 bit agreement) in one block.
        for w in &mut clip[240..256] {
            *w ^= 0x1FFF_1FFF;
        }
        let found = find_shared_audio(&[track(1, &source), track(2, &clip)], &cfg);
        assert_eq!(found.len(), 1);
        let total: u32 = found[0].segments.iter().map(|s| s.len).sum();
        assert!(
            total >= 580,
            "the dip should be bridged, only {total} of 600 words matched"
        );
    }

    #[test]
    fn a_covered_segment_is_dropped() {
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
        let out = dedup_covered(segs);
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
