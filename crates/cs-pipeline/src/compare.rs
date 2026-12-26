//! Compare stage: turn stored fingerprints into groups.
//!
//! The stage is deliberately split into cheap recall and expensive confirmation.
//! Duration buckets find re-encodes, the audio index finds shared sound, and only
//! the survivors are confirmed visually. Sub-clip containment uses the dense
//! embedding timeline, which is the only pass that finds a short excerpt of a
//! long recording without any shared audio.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use cs_core::fingerprint::DenseTimeline;
use cs_core::types::{FileId, TimeRange};
use cs_core::AudioConfig;
use cs_core::{
    AlgorithmFlags, CancelToken, Config, MatchEvidence, PairMatch, RelationKind, Side, Stage,
};
use cs_index::{duration_pairs, PairCandidate, TimedFile};
use cs_match::{ClusterConfig, FileFacts, Track};
use tracing::{debug, info};

/// Hamming distance below which two PDQ hashes describe the same frame.
///
/// A quarter of the 256 bit hash is the tolerance the perceptual hash literature uses for
/// re-encodes; above it, unrelated frames begin to collide.
const PDQ_MATCH_DISTANCE: u32 = 24;

/// Below this many usable visual samples a visual agreement is not enough evidence
/// to call two videos related on its own. Two matching frames can come from a shared
/// title card or a low-information scene; audio and AI passes still cover such files.
const MIN_VISUAL_EVIDENCE_SAMPLES: usize = 3;

/// Percentage of a timeline that must match for a full-duplicate verdict.
const FULL_DUPLICATE_COVERAGE_PCT: u128 = 95;
/// Shorter/longer duration percentage below which the pair is a clip, not a full copy.
const FULL_DUPLICATE_DURATION_PCT: u128 = 95;

/// Total length of ranges after clipping them to the given limit and merging overlaps.
fn covered_within(ranges: &[TimeRange], limit: u64) -> u64 {
    let clipped: Vec<TimeRange> = ranges
        .iter()
        .filter_map(|r| {
            let end = r.end_ms.min(limit);
            (end > r.start_ms).then(|| TimeRange::new(r.start_ms, end))
        })
        .collect();
    cs_core::types::merge_ranges(clipped)
        .iter()
        .map(TimeRange::len_ms)
        .sum()
}

fn covers_almost_all(covered: u64, total: u64) -> bool {
    total > 0 && u128::from(covered) * 100 >= u128::from(total) * FULL_DUPLICATE_COVERAGE_PCT
}

fn comparable_durations(shorter: u64, longer: u64) -> bool {
    shorter > 0 && u128::from(shorter) * 100 >= u128::from(longer) * FULL_DUPLICATE_DURATION_PCT
}

/// Classifies an aligned overlap from both coverage numbers.
///
/// * Full duplicate: both timelines are at least 95% covered and the files are of
///   comparable length. Checking only the longer timeline said a contained excerpt
///   was a full copy; checking only the shorter one let a same-length pair with 60%
///   overlap claim to be a copy.
/// * Contained clip: the shorter file is materially shorter and its matching share
///   clears the containment floor. Anything from a perfect excerpt down to a partial
///   one stays here for the existing manual-review split.
/// * Similar: everything else that has enough time-aligned agreement to surface. This
///   includes overlapping excerpts of similar length and weak below-threshold overlaps
///   that used to be discarded outright.
fn classify_overlap(
    clip_covered: u64,
    clip_ms: u64,
    source_covered: u64,
    source_ms: u64,
    containment_evidence: bool,
) -> RelationKind {
    let full_duplicate = covers_almost_all(clip_covered, clip_ms)
        && covers_almost_all(source_covered, source_ms)
        && comparable_durations(clip_ms, source_ms);
    if full_duplicate {
        return RelationKind::SameContent;
    }
    if containment_evidence && !comparable_durations(clip_ms, source_ms) {
        return RelationKind::SubClip;
    }
    RelationKind::Similar
}

use crate::error::PipelineError;

/// One file as the comparison stage sees it.
#[derive(Clone, Debug)]
pub struct CompareInput {
    /// Database identity.
    pub id: FileId,
    /// Absolute path, needed for visual confirmation.
    pub path: PathBuf,
    /// Duration in milliseconds.
    pub duration_ms: u64,
    /// Size in bytes.
    pub size: u64,
    /// Frame rate, used for frame alignment.
    pub fps: Option<f64>,
    /// Visual samples.
    pub samples: Vec<cs_core::VisualSample>,
    /// Audio words, empty when the file has no usable audio.
    pub words: Vec<u32>,
    /// Audio words per second.
    pub words_per_sec: f32,
    /// True when the audio fingerprint may take part in matching.
    pub audio_usable: bool,
    /// Dense embedding slots, empty when the AI pass did not run.
    ///
    /// Shared rather than owned so that reading it for a pair does not copy the whole
    /// 384-dimensional sequence: a long file holds hundreds of entries and every
    /// comparison used to clone both sides before looking at them.
    pub dense: std::sync::Arc<Vec<Option<cs_core::QuantEmbedding>>>,
    /// Dense grid spacing in milliseconds.
    pub dense_interval_ms: u32,
    /// Real timestamp per dense slot; None falls back to the nominal grid.
    pub dense_timestamps: Option<std::sync::Arc<Vec<u64>>>,
    /// Dense perceptual-hash sequence on the keyframe grid.
    pub dense_visual: std::sync::Arc<Vec<Option<cs_core::fingerprint::DenseVisualSample>>>,
    /// Real timestamp per dense visual slot.
    pub dense_visual_timestamps: Option<std::sync::Arc<Vec<u64>>>,
}

impl CompareInput {
    /// Builds the facts the clusterer needs.
    #[must_use]
    pub fn facts(&self) -> FileFacts {
        FileFacts {
            id: self.id,
            duration_ms: self.duration_ms,
            size: self.size,
        }
    }

    /// Builds a dense timeline view for the voter.
    #[must_use]
    pub fn timeline(&self) -> DenseTimeline {
        DenseTimeline {
            interval_ms: self.dense_interval_ms,
            frames: self.dense.as_ref().clone(),
        }
    }
}

/// Everything the compare stage produces.
#[derive(Clone, Debug, Default)]
pub struct CompareOutput {
    /// Confirmed pairs.
    pub pairs: Vec<PairMatch>,
    /// Groups derived from the pairs.
    pub groups: Vec<cs_core::Group>,
}

/// Runs the whole comparison over the supplied files.
pub fn compare(
    files: &[CompareInput],
    cfg: &Config,
    cancel: &CancelToken,
) -> Result<CompareOutput, PipelineError> {
    compare_with_confirm(files, cfg, None, cancel, None)
}

/// Runs the comparison and optionally confirms each candidate with burst frames.
///
/// Confirmation costs one decode per check point on both files, so it is reserved
/// for pairs whose evidence is weak enough that a false positive is plausible.
/// When the verdict cannot be reached because frames fail to decode, the original
/// evidence is kept rather than dropping a match to a decode problem.
pub fn compare_with_confirm(
    files: &[CompareInput],
    cfg: &Config,
    tools: Option<&cs_media::MediaTools>,
    cancel: &CancelToken,
    on_stage: Option<&dyn Fn(Stage)>,
) -> Result<CompareOutput, PipelineError> {
    compare_with_progress(files, cfg, tools, cancel, on_stage, None)
}

/// Like [compare_with_confirm], also reporting work progress inside each stage.
///
/// The callback receives (stage, done, total) where done and total count the units
/// of that stage: candidate pairs for visual/audio/embedding matching, pairs for
/// burst confirmation and one step for grouping. Every stage starts its own count
/// from zero instead of inheriting the file count from the loading stage.
pub fn compare_with_progress(
    files: &[CompareInput],
    cfg: &Config,
    tools: Option<&cs_media::MediaTools>,
    cancel: &CancelToken,
    on_stage: Option<&dyn Fn(Stage)>,
    on_progress: Option<&dyn Fn(Stage, u64, u64)>,
) -> Result<CompareOutput, PipelineError> {
    if files.len() < 2 {
        return Ok(CompareOutput::default());
    }
    let mut pairs: Vec<PairMatch> = Vec::new();

    // Stage one: re-encodes and full copies, gated by duration similarity.
    let timed: Vec<TimedFile> = files
        .iter()
        .map(|f| TimedFile {
            id: f.id,
            duration_ms: f.duration_ms,
        })
        .collect();
    let by_id: HashMap<FileId, &CompareInput> = files.iter().map(|f| (f.id, f)).collect();

    let visual_candidates = duration_pairs(&timed, cfg.visual.duration_tolerance_pct);
    if !visual_candidates.is_empty() {
        if let Some(sink) = on_stage {
            sink(Stage::VisualMatch);
        }
        let visual_total = u64::try_from(visual_candidates.len()).unwrap_or(0).max(1);
        let mut last_bucket = u64::MAX;
        for (step, cand) in visual_candidates.into_iter().enumerate() {
            if let Some(sink) = on_progress {
                let done = u64::try_from(step).unwrap_or(0);
                let bucket = done * 100 / visual_total;
                if bucket != last_bucket {
                    last_bucket = bucket;
                    sink(Stage::VisualMatch, done, visual_total);
                }
            }
            cancel.check().map_err(|_| PipelineError::Cancelled)?;
            let (Some(a), Some(b)) = (by_id.get(&cand.short), by_id.get(&cand.long)) else {
                continue;
            };
            // PDQ distances below a quarter of the bit count are the usual tolerance for a
            // re-encode; above it, unrelated frames start to collide.
            let counts = cs_fingerprint::count_matches(
                &a.samples,
                &b.samples,
                cfg.visual.pdq_min_quality,
                PDQ_MATCH_DISTANCE,
                cfg.visual.compare_flipped,
                cfg.visual.match_black_bars,
            );
            if counts.usable < MIN_VISUAL_EVIDENCE_SAMPLES {
                continue;
            }
            let share = counts.share();
            if share < cfg.visual.min_matching_samples {
                continue;
            }
            // Weak visual agreement (three of five frames at the default floor) is a
            // review-worthy similarity, not proof of a full duplicate. Only strong
            // agreement reaches Identical/SameContent/Flipped/Cropped; the rest goes
            // to the Similar page instead of being silently accepted or dropped.
            let duplicate_floor = cfg
                .visual
                .min_matching_samples
                .max(cfg.visual.duplicate_min_matching_samples);
            let is_duplicate = share >= duplicate_floor;
            let kind = if !is_duplicate {
                RelationKind::Similar
            } else if counts.flipped > counts.normal && counts.flipped >= counts.cropped {
                RelationKind::Flipped
            } else if counts.cropped > counts.normal {
                RelationKind::Cropped
            } else if a.duration_ms == b.duration_ms {
                RelationKind::Identical
            } else {
                RelationKind::SameContent
            };
            let mut flags = AlgorithmFlags::PDQ;
            if kind == RelationKind::Flipped {
                flags = flags.with(AlgorithmFlags::GRAY);
            }
            // PairMatch stores the smaller file id first. Visual candidates arrive in
            // short/long duration order, so the order had to be canonicalised here as
            // it already was in the audio and AI passes.
            let clip_is = if a.id < b.id { Side::A } else { Side::B };
            let shared = TimeRange::new(0, b.duration_ms.min(a.duration_ms));
            pairs.push(PairMatch {
                a: a.id.min(b.id),
                b: a.id.max(b.id),
                kind,
                clip_is,
                offset_ms: 0,
                segments: vec![shared],
                // Visual pairs always start both files at zero, so the clip timeline is
                // the same interval as the source timeline.
                clip_segments: vec![shared],
                evidence: MatchEvidence {
                    visual_score: share,
                    audio_score: None,
                    ai_score: None,
                    algorithms: flags,
                },
            });
        }
        if let Some(sink) = on_progress {
            sink(Stage::VisualMatch, visual_total, visual_total);
        }
    }

    // Stage two: shared audio, which also catches re-edits the visual pass misses.
    if let Some(sink) = on_stage {
        sink(Stage::AudioMatch);
    }
    pairs.extend(audio_pairs(files, cfg, cancel, on_progress)?);

    // Stage three: dense embeddings, the only pass that finds a short excerpt of a
    // long recording that has been re-encoded or stripped of its audio.
    if let Some(sink) = on_stage {
        sink(Stage::AiMatch);
    }
    pairs.extend(ai_pairs(files, cfg, cancel, on_progress)?);
    pairs.extend(dense_visual_pairs(files, cfg, cancel, on_progress)?);

    pairs = dedup_pairs(pairs);
    if let Some(tools) = tools {
        if let Some(sink) = on_stage {
            sink(Stage::VisualVerify);
        }
        confirm_pairs(tools, files, &mut pairs, cfg, cancel, on_progress)?;
    }
    info!(pairs = pairs.len(), "comparison finished");

    let facts: Vec<FileFacts> = files.iter().map(CompareInput::facts).collect();
    let cluster_cfg = ClusterConfig {
        similarity: cfg.match_cfg.cluster_similarity,
        min_support: cfg.match_cfg.chain_min_support,
        similar_min_score: cfg.visual.min_matching_samples,
    };
    if let Some(sink) = on_stage {
        sink(Stage::Grouping);
    }
    if let Some(sink) = on_progress {
        sink(Stage::Grouping, 0, 1);
    }
    let groups = cs_match::cluster(&pairs, &facts, &cluster_cfg);
    if let Some(sink) = on_progress {
        sink(Stage::Grouping, 1, 1);
    }
    Ok(CompareOutput { pairs, groups })
}

fn audio_pairs(
    files: &[CompareInput],
    cfg: &Config,
    cancel: &CancelToken,
    on_progress: Option<&dyn Fn(Stage, u64, u64)>,
) -> Result<Vec<PairMatch>, PipelineError> {
    let usable: Vec<&CompareInput> = files.iter().filter(|f| f.audio_usable).collect();
    if usable.len() < 2 {
        if let Some(sink) = on_progress {
            sink(Stage::AudioMatch, 0, 1);
            sink(Stage::AudioMatch, 1, 1);
        }
        return Ok(Vec::new());
    }
    let tracks: Vec<Track<'_>> = usable
        .iter()
        .map(|f| Track {
            id: f.id,
            words: f.words.as_slice(),
        })
        .collect();
    let audio_cfg: AudioConfig = cfg.audio.clone();
    let mut last_bucket = u64::MAX;
    let mut report = |done: usize, total: usize| {
        if let Some(sink) = on_progress {
            let total64 = u64::try_from(total.max(1)).unwrap_or(1);
            let done64 = u64::try_from(done).unwrap_or(0).min(total64);
            let bucket = done64 * 100 / total64;
            if bucket != last_bucket || done64 == total64 {
                last_bucket = bucket;
                sink(Stage::AudioMatch, done64, total64);
            }
        }
    };
    let matches = cs_match::find_shared_audio_with_progress(&tracks, &audio_cfg, &mut report);
    let by_id: HashMap<FileId, &CompareInput> = files.iter().map(|f| (f.id, f)).collect();
    let mut out = Vec::with_capacity(matches.len());
    for m in matches {
        cancel.check().map_err(|_| PipelineError::Cancelled)?;
        let (Some(a), Some(b)) = (by_id.get(&m.a), by_id.get(&m.b)) else {
            continue;
        };
        let (ra, rb) = cs_match::segments_to_ranges(&m.segments, cfg.audio.words_per_sec());
        // The matcher reports segments on both timelines. The offset of the clip
        // inside the source is the source start minus the clip start: the two
        // timelines have different origins, so the source position alone is not the
        // offset. Using the source position reported the absolute location instead,
        // which is why a clip cut at ninety seconds was reported at ninety four.
        let a_is_short = a.duration_ms <= b.duration_ms;
        let (clip, source, src_ranges, clip_ranges) = if a_is_short {
            (a, b, rb, ra)
        } else {
            (b, a, ra, rb)
        };
        // PairMatch always stores the smaller id first, so the short side has to be
        // re-expressed against that ordering.
        let clip_is = if a.id < b.id {
            if a_is_short {
                Side::A
            } else {
                Side::B
            }
        } else if a_is_short {
            Side::B
        } else {
            Side::A
        };
        // The offsets are taken from the longest shared interval: a short spurious
        // match positioned earlier would otherwise decide them for the whole pair.
        let pick = src_ranges
            .iter()
            .zip(clip_ranges.iter())
            .max_by_key(|(s, _)| s.len_ms());
        // Source start minus clip start: the two timelines have different origins, so the
        // source position on its own is not the offset. A clip cut at ninety seconds was
        // reported at ninety four for exactly that reason.
        let offset = match pick {
            Some((s, c)) => s.start_ms.saturating_sub(c.start_ms),
            None => 0,
        };
        // Each vector is merged on its own: a pair can match through several
        // different offsets when one file has an insertion, so source and clip
        // intervals are kept as separate unions rather than derived from the one
        // reported offset.
        let segments = cs_core::types::merge_ranges(src_ranges);
        let clip_segments = cs_core::types::merge_ranges(clip_ranges);
        // Both timelines decide the verdict. The old test only compared the source
        // side with 95%, and the AI pass only compared the shorter side; either way a
        // same-length pair with a large unmatched half could be called a full copy.
        let longer_shared = covered_within(&segments, source.duration_ms);
        let clip_covered = covered_within(&clip_segments, clip.duration_ms);
        let containment_evidence =
            cs_match::passes_share_filter(m.shared_words, a.words.len(), b.words.len(), &cfg.audio);
        let kind = classify_overlap(
            clip_covered,
            clip.duration_ms,
            longer_shared,
            source.duration_ms,
            containment_evidence,
        );
        debug!(
            clip = %clip.id,
            source = %source.id,
            offset_ms = offset,
            shared_ms = longer_shared,
            clip_covered_ms = clip_covered,
            ?kind,
            "audio match"
        );
        out.push(PairMatch {
            a: a.id.min(b.id),
            b: a.id.max(b.id),
            kind,
            clip_is,
            offset_ms: offset,
            segments,
            clip_segments,
            evidence: MatchEvidence {
                visual_score: 0.0,
                audio_score: Some(mean_similarity(&m.segments)),
                ai_score: None,
                algorithms: AlgorithmFlags::AUDIO,
            },
        });
    }
    Ok(out)
}

fn ai_pairs(
    files: &[CompareInput],
    cfg: &Config,
    cancel: &CancelToken,
    on_progress: Option<&dyn Fn(Stage, u64, u64)>,
) -> Result<Vec<PairMatch>, PipelineError> {
    if !cfg.ai.enabled {
        if let Some(sink) = on_progress {
            sink(Stage::AiMatch, 0, 1);
            sink(Stage::AiMatch, 1, 1);
        }
        return Ok(Vec::new());
    }
    let with_dense: Vec<&CompareInput> = files.iter().filter(|f| !f.dense.is_empty()).collect();
    if with_dense.len() < 2 {
        if let Some(sink) = on_progress {
            sink(Stage::AiMatch, 0, 1);
            sink(Stage::AiMatch, 1, 1);
        }
        return Ok(Vec::new());
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let min_clip_ms = (f64::from(cfg.ai.min_clip_secs) * 1000.0) as u64;
    let candidates = ai_candidate_pairs(
        &with_dense,
        min_clip_ms,
        cfg.ai.min_consistent_hits,
        cfg.ai.max_pairs,
    );
    if candidates.len() >= cfg.ai.max_pairs {
        tracing::warn!(
            pairs = candidates.len(),
            limit = cfg.ai.max_pairs,
            "embedding candidate cap reached; some pairs were not voted on"
        );
    }
    let vote_cfg = cs_ai::VoteConfig {
        hit_threshold: cfg.ai.hit_percent,
        min_hits: cfg.ai.min_consistent_hits,
        max_hits: cfg.ai.max_consistent_hits,
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        offset_tolerance_ms: (f64::from(cfg.ai.offset_tolerance_secs) * 1000.0) as u64,
        overlap_ratio: cfg.ai.overlap_ratio,
        min_covered_share: cfg.ai.min_covered_share,
        max_gap_frames: cfg.ai.max_gap_frames,
        tolerance_grid_steps: cfg.ai.tolerance_grid_steps,
    };
    let by_id: HashMap<FileId, &CompareInput> = with_dense.iter().map(|f| (f.id, *f)).collect();
    let total = u64::try_from(candidates.len()).unwrap_or(0).max(1);
    let mut last_bucket = u64::MAX;
    let mut out = Vec::new();
    for (step, cand) in candidates.into_iter().enumerate() {
        if let Some(sink) = on_progress {
            let done = u64::try_from(step).unwrap_or(0).min(total);
            let bucket = done * 100 / total;
            if bucket != last_bucket {
                last_bucket = bucket;
                sink(Stage::AiMatch, done, total);
            }
        }
        cancel.check().map_err(|_| PipelineError::Cancelled)?;
        let (Some(short), Some(long)) = (by_id.get(&cand.short), by_id.get(&cand.long)) else {
            continue;
        };
        // The slots are read in place: building a timeline view per pair copied the whole
        // embedding sequence of both files on every candidate.
        let Some(m) = cs_ai::match_timeline_parts_timed(
            long.dense.as_slice(),
            long.dense_timestamps.as_ref().map(|v| v.as_slice()),
            long.dense_interval_ms,
            short.dense.as_slice(),
            short.dense_timestamps.as_ref().map(|v| v.as_slice()),
            short.dense_interval_ms,
            &vote_cfg,
        ) else {
            continue;
        };
        let segments = m.segments.clone();
        // Dense matching reports source ranges relative to one recovered offset;
        // rebasing and clamping gives the clip-side view used by the timeline.
        let clip_segments = cs_core::types::merge_ranges(
            segments
                .iter()
                .filter_map(|r| {
                    let start = r.start_ms.max(m.offset_ms);
                    let end = r.end_ms.min(m.offset_ms.saturating_add(short.duration_ms));
                    (end > start).then(|| TimeRange::new(start - m.offset_ms, end - m.offset_ms))
                })
                .collect(),
        );
        // The old ratio divided source-side shared intervals by the shorter duration.
        // A ten-minute excerpt of an hour-long recording covered its own duration
        // completely, so it was mislabelled SameContent and never appeared as a clip.
        // AI matching is a containment vote, so its evidence is always a candidate for
        // SubClip; only both-side near-complete coverage makes it a full duplicate.
        let source_covered = covered_within(&segments, long.duration_ms);
        let clip_covered = covered_within(&clip_segments, short.duration_ms);
        let kind = classify_overlap(
            clip_covered,
            short.duration_ms,
            source_covered,
            long.duration_ms,
            true,
        );
        let ratio = if short.duration_ms == 0 {
            0.0
        } else {
            clip_covered as f64 / short.duration_ms as f64
        };
        // A trace rather than a debug print: the vote detail is useful when a specific pair
        // misbehaves, and it belongs in the log the user can filter, not on a console a
        // release build does not have.
        tracing::trace!(
            clip = %short.id,
            source = %long.id,
            offset_ms = m.offset_ms,
            clip_covered_ms = clip_covered,
            source_covered_ms = source_covered,
            ratio,
            ?kind,
            "ai pair"
        );
        out.push(PairMatch {
            a: short.id.min(long.id),
            b: short.id.max(long.id),
            kind,
            clip_is: if short.id <= long.id {
                Side::A
            } else {
                Side::B
            },
            offset_ms: m.offset_ms,
            clip_segments,
            segments,
            evidence: MatchEvidence {
                visual_score: 0.0,
                audio_score: None,
                ai_score: Some(m.similarity),
                algorithms: AlgorithmFlags::AI,
            },
        });
    }
    if let Some(sink) = on_progress {
        sink(Stage::AiMatch, total, total);
    }
    Ok(out)
}

/// Generates AI candidates from a global Sign-LSH band index instead of pairing
/// every short file with every longer one.
///
/// Each 384-bit signature is split into twelve 32-bit bands. A real near-copy
/// shares several bands on several distinct frames, while unrelated frames land
/// in the same bucket only by collision. Candidates are ranked by the number of
/// distinct clip frames that hit the other file and capped deterministically.
fn ai_candidate_pairs(
    files: &[&CompareInput],
    min_clip_ms: u64,
    min_hits: u32,
    max_pairs: usize,
) -> Vec<PairCandidate> {
    let eligible: Vec<usize> = files
        .iter()
        .enumerate()
        .filter(|(_, f)| f.duration_ms >= min_clip_ms && !f.dense.is_empty())
        .map(|(i, _)| i)
        .collect();
    if eligible.len() < 2 || max_pairs == 0 {
        return Vec::new();
    }
    let mut index: HashMap<(u8, u32), Vec<(usize, usize)>> = HashMap::new();
    for &fi in &eligible {
        for (frame_idx, frame) in files[fi].dense.iter().enumerate() {
            let Some(embedding) = frame else { continue };
            let sig = cs_ai::sign_signature(embedding);
            for (word_idx, word) in sig.iter().enumerate() {
                let low = *word as u32;
                let high = (*word >> 32) as u32;
                index
                    .entry(((word_idx * 2) as u8, low))
                    .or_default()
                    .push((fi, frame_idx));
                index
                    .entry(((word_idx * 2 + 1) as u8, high))
                    .or_default()
                    .push((fi, frame_idx));
            }
        }
    }
    // (short_idx, long_idx) -> number of distinct short frames that hit.
    let mut counts: HashMap<(usize, usize), u32> = HashMap::new();
    for &ci in &eligible {
        let clip = files[ci];
        for frame in clip.dense.iter().flatten() {
            let sig = cs_ai::sign_signature(frame);
            let mut hit_files: Vec<usize> = Vec::new();
            for (word_idx, word) in sig.iter().enumerate() {
                let low = *word as u32;
                let high = (*word >> 32) as u32;
                for (band, value) in [
                    ((word_idx * 2) as u8, low),
                    ((word_idx * 2 + 1) as u8, high),
                ] {
                    if let Some(postings) = index.get(&(band, value)) {
                        for &(other, _) in postings {
                            if other == ci {
                                continue;
                            }
                            let long = files[other];
                            let oriented = long.duration_ms > clip.duration_ms
                                || (long.duration_ms == clip.duration_ms && long.id > clip.id);
                            if oriented && !hit_files.contains(&other) {
                                hit_files.push(other);
                            }
                        }
                    }
                }
            }
            for other in hit_files {
                *counts.entry((ci, other)).or_insert(0) += 1;
            }
        }
    }
    let need = min_hits.max(1);
    let mut ranked: Vec<((usize, usize), u32)> =
        counts.into_iter().filter(|(_, n)| *n >= need).collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked.truncate(max_pairs);
    ranked
        .into_iter()
        .map(|((ci, li), _)| {
            let clip = files[ci];
            let long = files[li];
            PairCandidate {
                short: clip.id,
                long: long.id,
                short_ms: clip.duration_ms,
                long_ms: long.duration_ms,
            }
        })
        .collect()
}

/// Confirms candidate pairs with burst frames at the aligned positions.
///
/// Pure perceptual-hash pairs are kept only when confirmed. Audio/AI-backed pairs
/// are also checked: a passing verdict contributes a real visual similarity score
/// to the stored evidence (so credibility is no longer capped at the single-channel
/// ceiling when the picture agrees); a strong audio/AI match is never vetoed, while
/// a weak `Similar` pair with no visual corroboration is dropped. Burst hashes now
/// include 90/270 degree views so a portrait crop can corroborate a landscape
/// recording without relaxing the PDQ distance threshold.
fn confirm_pairs(
    tools: &cs_media::MediaTools,
    files: &[CompareInput],
    pairs: &mut Vec<PairMatch>,
    cfg: &Config,
    cancel: &CancelToken,
    on_progress: Option<&dyn Fn(Stage, u64, u64)>,
) -> Result<(), PipelineError> {
    let by_id: HashMap<FileId, &CompareInput> = files.iter().map(|f| (f.id, f)).collect();
    let total = u64::try_from(pairs.len()).unwrap_or(0).max(1);
    let mut last_bucket = u64::MAX;
    let mut kept: Vec<PairMatch> = Vec::with_capacity(pairs.len());
    for (step, mut p) in pairs.drain(..).enumerate() {
        if let Some(sink) = on_progress {
            let done = u64::try_from(step).unwrap_or(0).min(total);
            let bucket = done * 100 / total;
            if bucket != last_bucket {
                last_bucket = bucket;
                sink(Stage::VisualVerify, done, total);
            }
        }
        let audio_backed = p.evidence.algorithms.contains(AlgorithmFlags::AUDIO)
            || p.evidence.algorithms.contains(AlgorithmFlags::AI);
        if p.evidence.algorithms.contains(AlgorithmFlags::GRAY) {
            kept.push(p);
            continue;
        }
        let (Some(clip), Some(source)) = (by_id.get(&p.clip_id()), by_id.get(&p.source_id()))
        else {
            kept.push(p);
            continue;
        };
        // Three evenly spaced check points inside the shared region, mapped onto
        // both timelines: the clip timestamp is the source timestamp minus the
        // reported offset.
        let lead = p.segments.iter().max_by_key(|s| s.len_ms());
        let Some(lead) = lead else {
            kept.push(p);
            continue;
        };
        let checks: Vec<(u64, u64)> = [1u64, 2, 3]
            .iter()
            .map(|k| {
                let s = lead.start_ms + lead.len_ms() * k / 4;
                let c = s.saturating_sub(p.offset_ms);
                (c, s)
            })
            .collect();
        // A cancelled confirmation is the run stopping, not a matching failure: the
        // caller asked to stop and must see its own cancellation error, which
        // `run_compare` turns into "cancelled" rather than an invalid parameter.
        let verdict = cs_match::verify_pair(
            tools,
            &clip.path,
            &source.path,
            &checks,
            clip.fps,
            source.fps,
            &cfg.match_cfg,
            cancel,
        )
        .map_err(|e| match e {
            cs_match::MatchError::Cancelled => PipelineError::Cancelled,
            other => PipelineError::Match(other),
        })?;
        if verdict.checks == 0 {
            kept.push(p);
        } else if verdict.confirmed {
            if audio_backed {
                p.evidence.visual_score = p.evidence.visual_score.max(verdict.mean_similarity);
                p.evidence.algorithms = p.evidence.algorithms.with(AlgorithmFlags::PDQ);
            }
            kept.push(p);
        } else if audio_backed && p.kind == RelationKind::Similar {
            debug!(
                a = %p.a, b = %p.b, mean = verdict.mean_similarity, best = verdict.best_similarity,
                "weak audio/AI-only similar pair rejected by visual confirmation"
            );
        } else {
            debug!(
                a = %p.a, b = %p.b, mean = verdict.mean_similarity, best = verdict.best_similarity,
                "pair rejected by visual confirmation"
            );
        }
    }
    *pairs = kept;
    if let Some(sink) = on_progress {
        sink(Stage::VisualVerify, total, total);
    }
    Ok(())
}

fn pdq_view(
    sample: &cs_core::fingerprint::DenseVisualSample,
    view: u8,
) -> Option<cs_core::PdqHash> {
    match view {
        0 => Some(sample.phash),
        1 => sample.phash_rot90,
        2 => sample.phash_rot270,
        _ => None,
    }
}

fn visual_ts(input: &CompareInput, idx: usize) -> u64 {
    input
        .dense_visual_timestamps
        .as_ref()
        .and_then(|times| times.get(idx).copied())
        .unwrap_or_else(|| (idx as u64).saturating_mul(u64::from(input.dense_interval_ms.max(1))))
}

/// Third sub-clip channel: dense PDQ sequences indexed by multi-index hashing.
fn dense_visual_pairs(
    files: &[CompareInput],
    cfg: &Config,
    cancel: &CancelToken,
    on_progress: Option<&dyn Fn(Stage, u64, u64)>,
) -> Result<Vec<PairMatch>, PipelineError> {
    let eligible: Vec<usize> = files
        .iter()
        .enumerate()
        .filter(|(_, f)| !f.dense_visual.is_empty())
        .map(|(i, _)| i)
        .collect();
    if eligible.len() < 2 {
        return Ok(Vec::new());
    }
    let mut index: HashMap<(u8, u8, u32), Vec<(usize, usize)>> = HashMap::new();
    for &fi in &eligible {
        for (frame_idx, sample) in files[fi].dense_visual.iter().enumerate() {
            let Some(sample) = sample else { continue };
            for view in 0..3u8 {
                let Some(hash) = pdq_view(sample, view) else {
                    continue;
                };
                for (band_idx, band) in hash.0.iter().enumerate() {
                    for half in 0..2 {
                        let value = if half == 0 {
                            *band as u32
                        } else {
                            (*band >> 32) as u32
                        };
                        index
                            .entry(((band_idx * 2 + half) as u8, view, value))
                            .or_default()
                            .push((fi, frame_idx));
                    }
                }
            }
        }
    }
    let mut counts: HashMap<(usize, usize, u8), u32> = HashMap::new();
    for &ci in &eligible {
        let clip = &files[ci];
        if clip.duration_ms < (cfg.ai.min_clip_secs * 1000.0) as u64 {
            continue;
        }
        for sample in clip.dense_visual.iter().flatten() {
            let mut frame_hits: Vec<(usize, u8)> = Vec::new();
            for view in 0..3u8 {
                let Some(hash) = pdq_view(sample, view) else {
                    continue;
                };
                for (band_idx, band) in hash.0.iter().enumerate() {
                    for half in 0..2 {
                        let value = if half == 0 {
                            *band as u32
                        } else {
                            (*band >> 32) as u32
                        };
                        if let Some(postings) =
                            index.get(&((band_idx * 2 + half) as u8, view, value))
                        {
                            for &(other, _) in postings {
                                if other == ci {
                                    continue;
                                }
                                let long = &files[other];
                                let oriented = long.duration_ms > clip.duration_ms
                                    || (long.duration_ms == clip.duration_ms && long.id > clip.id);
                                if oriented && !frame_hits.contains(&(other, view)) {
                                    frame_hits.push((other, view));
                                }
                            }
                        }
                    }
                }
            }
            for (other, view) in frame_hits {
                *counts.entry((ci, other, view)).or_insert(0) += 1;
            }
        }
    }
    let need = cfg.ai.min_consistent_hits.max(1);
    let mut ranked: Vec<((usize, usize, u8), u32)> =
        counts.into_iter().filter(|(_, n)| *n >= need).collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked.truncate(cfg.ai.max_pairs);
    let total = ranked.len() as u64;
    let mut out = Vec::new();
    let mut seen_pairs: HashSet<(usize, usize)> = HashSet::new();
    for (step, ((ci, li, view), _)) in ranked.into_iter().enumerate() {
        cancel.check().map_err(|_| PipelineError::Cancelled)?;
        if let Some(sink) = on_progress {
            sink(Stage::VisualMatch, step as u64, total.max(1));
        }
        if !seen_pairs.insert((ci, li)) {
            continue;
        }
        let clip = &files[ci];
        let source = &files[li];
        let mut hits: Vec<(i64, f32, usize, usize)> = Vec::new();
        for (i, sample) in clip.dense_visual.iter().enumerate() {
            let Some(sample) = sample else { continue };
            let Some(ch) = pdq_view(sample, view) else {
                continue;
            };
            let mut best: Option<(u32, usize)> = None;
            for (j, src) in source.dense_visual.iter().enumerate() {
                let Some(src) = src else { continue };
                let Some(sh) = pdq_view(src, view) else {
                    continue;
                };
                let dist = ch.distance(&sh);
                if dist <= PDQ_MATCH_DISTANCE && best.is_none_or(|(d, _)| dist < d) {
                    best = Some((dist, j));
                }
            }
            if let Some((dist, j)) = best {
                let offset = visual_ts(source, j) as i64 - visual_ts(clip, i) as i64;
                let score = 1.0 - dist as f32 / 256.0;
                hits.push((offset, score, i, j));
            }
        }
        if hits.len() < need as usize {
            continue;
        }
        let mut offsets: Vec<i64> = hits.iter().map(|h| h.0).collect();
        offsets.sort_unstable();
        let median = offsets[offsets.len() / 2];
        let tolerance = (cfg.ai.offset_tolerance_secs * 1000.0) as i64;
        let consistent: Vec<_> = hits
            .into_iter()
            .filter(|h| (h.0 - median).abs() <= tolerance)
            .collect();
        if consistent.len() < need as usize {
            continue;
        }
        let mut clip_indices: Vec<usize> = consistent.iter().map(|h| h.2).collect();
        clip_indices.sort_unstable();
        let first = *clip_indices.first().unwrap_or(&0);
        let last = *clip_indices.last().unwrap_or(&0);
        let start = visual_ts(clip, first);
        let end = visual_ts(clip, last).saturating_add(u64::from(clip.dense_interval_ms));
        if clip.duration_ms == 0
            || (end - start) as f32 / (clip.duration_ms as f32) < cfg.ai.min_covered_share
        {
            continue;
        }
        let mut segments = Vec::new();
        let mut clip_segments = Vec::new();
        let mut score_sum = 0.0f32;
        for (_, score, i, j) in &consistent {
            score_sum += *score;
            let st = visual_ts(source, *j);
            let ct = visual_ts(clip, *i);
            segments.push(TimeRange::new(
                st,
                st.saturating_add(u64::from(source.dense_interval_ms))
                    .min(source.duration_ms),
            ));
            clip_segments.push(TimeRange::new(
                ct,
                ct.saturating_add(u64::from(clip.dense_interval_ms))
                    .min(clip.duration_ms),
            ));
        }
        let segments = cs_core::types::merge_ranges(segments);
        let clip_segments = cs_core::types::merge_ranges(clip_segments);
        let source_cov = covered_within(&segments, source.duration_ms);
        let clip_cov = covered_within(&clip_segments, clip.duration_ms);
        let kind = classify_overlap(
            clip_cov,
            clip.duration_ms,
            source_cov,
            source.duration_ms,
            true,
        );
        let score = score_sum / consistent.len() as f32;
        out.push(PairMatch {
            a: clip.id.min(source.id),
            b: clip.id.max(source.id),
            kind,
            clip_is: if clip.id <= source.id {
                Side::A
            } else {
                Side::B
            },
            offset_ms: u64::try_from(median).unwrap_or(0),
            segments,
            clip_segments,
            evidence: MatchEvidence {
                visual_score: score,
                audio_score: None,
                ai_score: None,
                algorithms: AlgorithmFlags::PDQ,
            },
        });
    }
    Ok(out)
}

fn mean_similarity(segments: &[cs_match::Segment]) -> f32 {
    if segments.is_empty() {
        return 0.0;
    }
    let sum: f32 = segments.iter().map(|s| s.sim).sum();
    sum / segments.len() as f32
}

/// Keeps the strongest evidence per pair, merging algorithm flags.
///
/// The same pair usually arrives from more than one pass; a sub-clip confirmed by
/// both audio and embeddings should report both, and the containment relation
/// should win over a mere re-encode claim.
/// Ranks relation claims when several passes report the same pair.
///
/// Similar is the weakest claim and never overwrites stronger evidence. SubClip
/// outranks the generic full-copy kinds because it carries the clip side, offset and
/// multi-offset intervals needed by the clip page; the specialised full-copy labels
/// outrank SameContent so an exact, mirrored or cropped duplicate keeps its name.
fn relation_strength(kind: RelationKind) -> u8 {
    match kind {
        RelationKind::Similar => 0,
        RelationKind::SameContent => 1,
        RelationKind::Identical | RelationKind::Flipped | RelationKind::Cropped => 2,
        RelationKind::SubClip => 3,
    }
}

fn dedup_pairs(pairs: Vec<PairMatch>) -> Vec<PairMatch> {
    let mut merged: HashMap<(FileId, FileId), PairMatch> = HashMap::new();
    for p in pairs {
        let key = (p.a.min(p.b), p.a.max(p.b));
        let Some(existing) = merged.get_mut(&key) else {
            merged.insert(key, p);
            continue;
        };
        let old_rank = relation_strength(existing.kind);
        let new_rank = relation_strength(p.kind);
        if new_rank < old_rank {
            // A weak similarity claim must not inflate the scores, flags or geometry
            // of an already established duplicate or containment.
            continue;
        }
        let aligned = |e: &MatchEvidence| {
            e.algorithms.contains(AlgorithmFlags::AUDIO)
                || e.algorithms.contains(AlgorithmFlags::AI)
        };
        let replace_payload = new_rank > old_rank
            || (new_rank == old_rank
                && new_rank == 0
                && aligned(&p.evidence)
                && !aligned(&existing.evidence));
        let evidence = MatchEvidence {
            visual_score: existing.evidence.visual_score.max(p.evidence.visual_score),
            audio_score: p.evidence.audio_score.or(existing.evidence.audio_score),
            ai_score: p.evidence.ai_score.or(existing.evidence.ai_score),
            algorithms: existing.evidence.algorithms | p.evidence.algorithms,
        };
        if replace_payload {
            let mut replacement = p;
            replacement.a = key.0;
            replacement.b = key.1;
            replacement.evidence = evidence;
            *existing = replacement;
            continue;
        }
        existing.evidence = evidence;
        // A later pass with richer clip-side intervals wins when the existing relation
        // only had visual intervals.
        if existing.clip_segments.is_empty() && !p.clip_segments.is_empty() {
            existing.clip_segments.clone_from(&p.clip_segments);
            existing.segments.clone_from(&p.segments);
            existing.offset_ms = p.offset_ms;
        }
    }
    let mut out: Vec<PairMatch> = merged.into_values().collect();
    out.sort_by_key(|p| (p.a, p.b));
    out
}
#[cfg(test)]
mod tests {
    use super::*;
    use cs_core::types::PdqHash;

    fn sample(ts: u64, bits: u64, quality: u8) -> cs_core::VisualSample {
        let hash = PdqHash([bits, bits, bits, bits]);
        cs_core::VisualSample {
            ts_ms: ts,
            phash: hash,
            phash_flipped: hash,
            phash_cropped: None,
            phash_rot90: None,
            phash_rot270: None,
            phash_square: None,
            border: None,
            quality,
        }
    }

    fn input(id: u64, duration_ms: u64, bits: u64) -> CompareInput {
        CompareInput {
            id: FileId(id),
            path: PathBuf::from(format!("f{id}.mp4")),
            duration_ms,
            size: duration_ms * 1000,
            fps: Some(25.0),
            samples: (0..5).map(|i| sample(i * 1000, bits, 90)).collect(),
            words: Vec::new(),
            words_per_sec: 8.077,
            audio_usable: false,
            dense: std::sync::Arc::new(Vec::new()),
            dense_interval_ms: 5000,
            dense_timestamps: None,
            dense_visual: std::sync::Arc::new(Vec::new()),
            dense_visual_timestamps: None,
        }
    }

    #[test]
    fn identical_samples_pair_up() {
        let files = vec![input(1, 60_000, 0xAAAA), input(2, 60_000, 0xAAAA)];
        let out = compare(&files, &Config::default(), &CancelToken::new()).unwrap();
        assert_eq!(out.pairs.len(), 1);
        assert_eq!(out.pairs[0].kind, RelationKind::Identical);
        assert!(!out.groups.is_empty());
    }

    #[test]
    fn different_samples_do_not_pair() {
        let files = vec![
            input(1, 60_000, 0xAAAA),
            input(2, 60_000, 0x5555_5555_5555_5555),
        ];
        let out = compare(&files, &Config::default(), &CancelToken::new()).unwrap();
        assert!(out.pairs.is_empty());
    }

    #[test]
    fn a_single_file_yields_nothing() {
        let files = vec![input(1, 60_000, 1)];
        let out = compare(&files, &Config::default(), &CancelToken::new()).unwrap();
        assert!(out.pairs.is_empty());
        assert!(out.groups.is_empty());
    }

    #[test]
    fn audio_pairs_store_clip_side_intervals() {
        let source_words: Vec<u32> = (0..1000)
            .map(|i| (i as u32).wrapping_mul(2_654_435_761) | 0x2000_0000)
            .collect();
        let clip_words = source_words[200..500].to_vec();
        let mk = |id: u64, words: Vec<u32>| CompareInput {
            id: FileId(id),
            path: PathBuf::from(format!("f{id}.mp4")),
            duration_ms: u64::try_from(words.len()).unwrap_or(0) * 1000 / 8,
            size: 1000,
            fps: Some(25.0),
            samples: Vec::new(),
            words,
            words_per_sec: 8.0,
            audio_usable: true,
            dense: std::sync::Arc::new(Vec::new()),
            dense_interval_ms: 5000,
            dense_timestamps: None,
            dense_visual: std::sync::Arc::new(Vec::new()),
            dense_visual_timestamps: None,
        };
        let files = vec![mk(1, source_words), mk(2, clip_words)];
        let out = audio_pairs(&files, &Config::default(), &CancelToken::new(), None).unwrap();
        assert_eq!(out.len(), 1, "the excerpt should be found: {out:?}");
        let p = &out[0];
        assert_eq!(p.kind, RelationKind::SubClip);
        assert!(
            !p.clip_segments.is_empty(),
            "clip-side intervals must be stored"
        );
        let clip_shared: u64 = p.clip_segments.iter().map(TimeRange::len_ms).sum();
        let source_shared: u64 = p.segments.iter().map(TimeRange::len_ms).sum();
        assert!((clip_shared as i64 - source_shared as i64).abs() <= 1_000);
    }

    #[test]
    fn unreadable_bursts_do_not_abort_comparison() {
        let Ok(tools) = cs_media::MediaTools::discover(&cs_core::MediaConfig::default()) else {
            return;
        };
        let source_words: Vec<u32> = (0..1000)
            .map(|i| (i as u32).wrapping_mul(2_654_435_761) | 0x2000_0000)
            .collect();
        let clip_words = source_words[200..500].to_vec();
        let mk = |id: u64, name: &str, words: Vec<u32>| CompareInput {
            id: FileId(id),
            // U+FFFD is what a lossy Windows path conversion leaves behind for an
            // unpaired surrogate. FFmpeg exits with -42/EILSEQ for such a missing path;
            // on other platforms the missing file still cannot be opened.
            path: PathBuf::from(format!("missing-\u{FFFD}-{name}.mp4")),
            duration_ms: u64::try_from(words.len()).unwrap_or(0) * 1000 / 8,
            size: 1000,
            fps: Some(25.0),
            samples: Vec::new(),
            words,
            words_per_sec: 8.0,
            audio_usable: true,
            dense: std::sync::Arc::new(Vec::new()),
            dense_interval_ms: 5000,
            dense_timestamps: None,
            dense_visual: std::sync::Arc::new(Vec::new()),
            dense_visual_timestamps: None,
        };
        let files = vec![mk(1, "source", source_words), mk(2, "clip", clip_words)];

        let out = compare_with_progress(
            &files,
            &Config::default(),
            Some(&tools),
            &CancelToken::new(),
            None,
            None,
        )
        .expect("an unreadable burst must leave the audio evidence intact");

        assert_eq!(out.pairs.len(), 1);
        let pair = &out.pairs[0];
        assert!(pair.evidence.algorithms.contains(AlgorithmFlags::AUDIO));
        assert!(!pair.evidence.algorithms.contains(AlgorithmFlags::PDQ));
        assert!(pair.evidence.visual_score.abs() < f32::EPSILON);
    }

    #[test]
    fn dedup_merges_flags_for_the_same_pair() {
        let mk = |kind: RelationKind, flags: AlgorithmFlags| PairMatch {
            a: FileId(1),
            b: FileId(2),
            kind,
            clip_is: Side::B,
            offset_ms: 0,
            segments: vec![TimeRange::new(0, 1000)],
            clip_segments: vec![TimeRange::new(0, 1000)],
            evidence: MatchEvidence {
                visual_score: 0.9,
                audio_score: None,
                ai_score: None,
                algorithms: flags,
            },
        };
        let out = dedup_pairs(vec![
            mk(RelationKind::SameContent, AlgorithmFlags::PDQ),
            mk(RelationKind::SubClip, AlgorithmFlags::AI),
        ]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, RelationKind::SubClip);
        assert!(out[0].evidence.algorithms.contains(AlgorithmFlags::PDQ));
        assert!(out[0].evidence.algorithms.contains(AlgorithmFlags::AI));
    }

    fn visual_input(id: u64, duration_ms: u64, hashes: &[u64]) -> CompareInput {
        CompareInput {
            id: FileId(id),
            path: PathBuf::from(format!("f{id}.mp4")),
            duration_ms,
            size: duration_ms * 1000,
            fps: Some(25.0),
            samples: hashes
                .iter()
                .enumerate()
                .map(|(i, bits)| sample(i as u64 * 1000, *bits, 90))
                .collect(),
            words: Vec::new(),
            words_per_sec: 8.077,
            audio_usable: false,
            dense: std::sync::Arc::new(Vec::new()),
            dense_interval_ms: 5000,
            dense_timestamps: None,
            dense_visual: std::sync::Arc::new(Vec::new()),
            dense_visual_timestamps: None,
        }
    }

    #[test]
    fn overlap_classification_distinguishes_copy_clip_and_similarity() {
        // Both timelines almost fully covered and comparable length: full copy.
        assert_eq!(
            classify_overlap(99_000, 100_000, 99_000, 100_000, true),
            RelationKind::SameContent
        );
        // The shorter file is almost entirely covered but the source is not: a clip.
        assert_eq!(
            classify_overlap(30_000, 30_000, 30_000, 240_000, true),
            RelationKind::SubClip
        );
        // A partial contained clip stays a clip for manual review; weak overlap without
        // containment evidence is only a similarity.
        assert_eq!(
            classify_overlap(18_000, 30_000, 18_000, 240_000, true),
            RelationKind::SubClip
        );
        assert_eq!(
            classify_overlap(18_000, 30_000, 18_000, 240_000, false),
            RelationKind::Similar
        );
        // Equal length files sharing only half their timeline are similar, not copies
        // and not one contained in the other.
        assert_eq!(
            classify_overlap(60_000, 100_000, 60_000, 100_000, true),
            RelationKind::Similar
        );
        // One side just under 95% must not be promoted to a full copy.
        assert_eq!(
            classify_overlap(100_000, 100_000, 94_000, 100_000, true),
            RelationKind::Similar
        );
    }

    #[test]
    fn three_of_five_matching_frames_is_similarity_not_a_duplicate() {
        let a = 0xAAAA_AAAA_AAAA_AAAAu64;
        let b = 0x5555_5555_5555_5555u64;
        let c = 0x0F0F_0F0F_0F0F_0F0Fu64;
        let d = 0xF0F0_F0F0_F0F0_F0F0u64;
        let e = 0x3333_3333_3333_3333u64;
        let source = visual_input(1, 5_000, &[a, b, c, d, e]);
        let candidate = visual_input(2, 5_000, &[a, b, c, a, a]);
        let out = compare(
            &[source.clone(), candidate],
            &Config::default(),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(out.pairs.len(), 1, "three aligned frames must stay visible");
        assert_eq!(out.pairs[0].kind, RelationKind::Similar);
        assert!((out.pairs[0].evidence.visual_score - 0.6).abs() < 1e-6);
        assert_eq!(
            out.groups.len(),
            1,
            "a Similar group must reach the similar page"
        );
        assert_eq!(out.groups[0].kind, RelationKind::Similar);
    }

    #[test]
    fn four_of_five_matching_frames_is_a_duplicate() {
        let a = 0xAAAA_AAAA_AAAA_AAAAu64;
        let b = 0x5555_5555_5555_5555u64;
        let c = 0x0F0F_0F0F_0F0F_0F0Fu64;
        let d = 0xF0F0_F0F0_F0F0_F0F0u64;
        let e = 0x3333_3333_3333_3333u64;
        let source = visual_input(1, 5_000, &[a, b, c, d, e]);
        let candidate = visual_input(2, 5_000, &[a, b, c, d, a]);
        let out = compare(
            &[source, candidate],
            &Config::default(),
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(out.pairs.len(), 1);
        assert_eq!(out.pairs[0].kind, RelationKind::Identical);
        assert!((out.pairs[0].evidence.visual_score - 0.8).abs() < 1e-6);
    }

    #[test]
    fn two_matching_frames_are_not_enough_for_any_visual_verdict() {
        let a = 0xAAAA_AAAA_AAAA_AAAAu64;
        let b = 0x5555_5555_5555_5555u64;
        let c = 0x0F0F_0F0F_0F0F_0F0Fu64;
        let d = 0xF0F0_F0F0_F0F0_F0F0u64;
        let source = visual_input(1, 5_000, &[a, b, c, a, b]);
        let candidate = visual_input(2, 5_000, &[a, b, a, d, a]);
        let out = compare(
            &[source, candidate],
            &Config::default(),
            &CancelToken::new(),
        )
        .unwrap();
        assert!(
            out.pairs.is_empty(),
            "two matches are below the similarity floor"
        );
    }

    #[test]
    fn visual_pair_stores_the_smaller_file_id_first() {
        let a = 0xAAAA_AAAA_AAAA_AAAAu64;
        let b = 0x5555_5555_5555_5555u64;
        let c = 0x0F0F_0F0F_0F0F_0F0Fu64;
        let d = 0xF0F0_F0F0_F0F0_F0F0u64;
        let e = 0x3333_3333_3333_3333u64;
        // The shorter file has the larger id. The old visual pass stored a=short id,
        // breaking PairMatch's canonical ordering; clip_id() must still name file 5.
        let source = visual_input(2, 60_000, &[a, b, c, d, e]);
        let clip = visual_input(5, 50_000, &[a, b, c, d, e]);
        let out = compare(&[clip, source], &Config::default(), &CancelToken::new()).unwrap();
        assert_eq!(out.pairs.len(), 1);
        let p = &out.pairs[0];
        assert!(p.a < p.b, "pair must store ids in ascending order");
        assert_eq!(p.clip_id(), FileId(5));
    }

    #[test]
    fn audio_full_copy_is_a_whole_duplicate() {
        let words: Vec<u32> = (0..1000)
            .map(|i| (i as u32).wrapping_mul(2_654_435_761) | 0x2000_0000)
            .collect();
        let mk = |id: u64, words: Vec<u32>| CompareInput {
            id: FileId(id),
            path: PathBuf::from(format!("f{id}.mp4")),
            duration_ms: 125_000,
            size: 1000,
            fps: Some(25.0),
            samples: Vec::new(),
            words,
            words_per_sec: 8.0,
            audio_usable: true,
            dense: std::sync::Arc::new(Vec::new()),
            dense_interval_ms: 5000,
            dense_timestamps: None,
            dense_visual: std::sync::Arc::new(Vec::new()),
            dense_visual_timestamps: None,
        };
        let files = vec![mk(1, words.clone()), mk(2, words)];
        let out = audio_pairs(&files, &Config::default(), &CancelToken::new(), None).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, RelationKind::SameContent);
    }

    #[test]
    fn audio_same_length_partial_overlap_is_similar_not_contained() {
        let first: Vec<u32> = (0..1000)
            .map(|i| (i as u32).wrapping_mul(2_654_435_761) | 0x2000_0000)
            .collect();
        let second: Vec<u32> = (0..1000)
            .map(|i| (i as u32).wrapping_mul(1_597_334_677) | 0x2000_0000)
            .collect();
        let mut overlap = second.clone();
        overlap[300..800].copy_from_slice(&first[100..600]);
        let mk = |id: u64, words: Vec<u32>| CompareInput {
            id: FileId(id),
            path: PathBuf::from(format!("f{id}.mp4")),
            duration_ms: 125_000,
            size: 1000,
            fps: Some(25.0),
            samples: Vec::new(),
            words,
            words_per_sec: 8.0,
            audio_usable: true,
            dense: std::sync::Arc::new(Vec::new()),
            dense_interval_ms: 5000,
            dense_timestamps: None,
            dense_visual: std::sync::Arc::new(Vec::new()),
            dense_visual_timestamps: None,
        };
        let files = vec![mk(1, first), mk(2, overlap)];
        let out = audio_pairs(&files, &Config::default(), &CancelToken::new(), None).unwrap();
        assert_eq!(
            out.len(),
            1,
            "half of each file agrees; it must be surfaced"
        );
        assert_eq!(
            out[0].kind,
            RelationKind::Similar,
            "equal-length files sharing only half their content are similar, not a clip"
        );
        let covered: u64 = out[0].clip_segments.iter().map(TimeRange::len_ms).sum();
        assert!((40_000..=80_000).contains(&covered), "covered {covered} ms");
    }

    #[test]
    fn audio_below_containment_floor_is_similarity_not_subclip() {
        let source: Vec<u32> = (0..1000)
            .map(|i| (i as u32).wrapping_mul(2_654_435_761) | 0x2000_0000)
            .collect();
        let mut clip: Vec<u32> = (0..800)
            .map(|i| (i as u32).wrapping_mul(1_597_334_677) | 0x2000_0000)
            .collect();
        clip[200..380].copy_from_slice(&source[400..580]);
        let mk = |id: u64, words: Vec<u32>| CompareInput {
            id: FileId(id),
            path: PathBuf::from(format!("f{id}.mp4")),
            duration_ms: u64::try_from(words.len()).unwrap_or(0) * 125,
            size: 1000,
            fps: Some(25.0),
            samples: Vec::new(),
            words,
            words_per_sec: 8.0,
            audio_usable: true,
            dense: std::sync::Arc::new(Vec::new()),
            dense_interval_ms: 5000,
            dense_timestamps: None,
            dense_visual: std::sync::Arc::new(Vec::new()),
            dense_visual_timestamps: None,
        };
        let files = vec![mk(1, source), mk(2, clip)];
        let out = audio_pairs(&files, &Config::default(), &CancelToken::new(), None).unwrap();
        assert_eq!(out.len(), 1, "the below-40% overlap must not be discarded");
        assert_eq!(out[0].kind, RelationKind::Similar);
        assert!((out[0].evidence.audio_score.unwrap_or(0.0) - 1.0).abs() < 0.2);
    }

    #[test]
    fn dedup_prefers_audio_overlap_over_visual_similarity() {
        let make = |kind: RelationKind, flags: AlgorithmFlags, visual: f32, audio: Option<f32>| {
            PairMatch {
                a: FileId(1),
                b: FileId(2),
                kind,
                clip_is: Side::B,
                offset_ms: 0,
                segments: vec![TimeRange::new(0, 1000)],
                clip_segments: vec![TimeRange::new(0, 1000)],
                evidence: MatchEvidence {
                    visual_score: visual,
                    audio_score: audio,
                    ai_score: None,
                    algorithms: flags,
                },
            }
        };
        let out = dedup_pairs(vec![
            make(RelationKind::Similar, AlgorithmFlags::PDQ, 0.6, None),
            make(
                RelationKind::SameContent,
                AlgorithmFlags::AUDIO,
                0.0,
                Some(0.94),
            ),
        ]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, RelationKind::SameContent);
        assert!((out[0].evidence.visual_score - 0.6).abs() < 1e-6);
        assert!((out[0].evidence.audio_score.unwrap_or(0.0) - 0.94).abs() < 1e-6);
        assert!(out[0].evidence.algorithms.contains(AlgorithmFlags::PDQ));
        assert!(out[0].evidence.algorithms.contains(AlgorithmFlags::AUDIO));
    }

    #[test]
    fn dedup_does_not_let_weak_similarity_inflate_a_duplicate() {
        let make = |kind: RelationKind, flags: AlgorithmFlags, score: f32| PairMatch {
            a: FileId(1),
            b: FileId(2),
            kind,
            clip_is: Side::B,
            offset_ms: 0,
            segments: vec![TimeRange::new(0, 1000)],
            clip_segments: vec![TimeRange::new(0, 1000)],
            evidence: MatchEvidence {
                visual_score: score,
                audio_score: None,
                ai_score: None,
                algorithms: flags,
            },
        };
        let out = dedup_pairs(vec![
            make(RelationKind::SameContent, AlgorithmFlags::PDQ, 0.8),
            make(RelationKind::Similar, AlgorithmFlags::AUDIO, 0.7),
        ]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, RelationKind::SameContent);
        assert!(!out[0].evidence.algorithms.contains(AlgorithmFlags::AUDIO));
        assert!(out[0].evidence.audio_score.is_none());
    }

    #[test]
    fn mean_similarity_is_zero_for_no_segments() {
        assert!(mean_similarity(&[]).abs() < 1e-6);
    }

    #[test]
    fn the_comparison_reports_its_stages() {
        // Each pass is slow enough to matter: a window that keeps showing the loading label
        // while the embeddings run reads as a frozen application.
        let files = vec![input(1, 60_000, 0xAAAA), input(2, 60_000, 0xAAAA)];
        let stages = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = std::sync::Arc::clone(&stages);
        let on_stage = move |stage: Stage| {
            sink.lock().expect("healthy").push(stage);
        };
        compare_with_confirm(
            &files,
            &Config::default(),
            None,
            &CancelToken::new(),
            Some(&on_stage),
        )
        .expect("comparison runs");
        let seen = stages.lock().expect("healthy").clone();
        assert!(seen.contains(&Stage::AudioMatch));
        assert!(seen.contains(&Stage::AiMatch));
        assert!(seen.contains(&Stage::Grouping));
    }

    #[test]
    fn compare_reports_in_stage_progress() {
        let source_words: Vec<u32> = (0..1000)
            .map(|i| (i as u32).wrapping_mul(2_654_435_761) | 0x2000_0000)
            .collect();
        let clip_words = source_words[200..500].to_vec();
        let mk = |id: u64, words: Vec<u32>| CompareInput {
            id: FileId(id),
            path: PathBuf::from(format!("f{id}.mp4")),
            duration_ms: u64::try_from(words.len()).unwrap_or(0) * 1000 / 8,
            size: 1000,
            fps: Some(25.0),
            samples: Vec::new(),
            words,
            words_per_sec: 8.0,
            audio_usable: true,
            dense: std::sync::Arc::new(Vec::new()),
            dense_interval_ms: 5000,
            dense_timestamps: None,
            dense_visual: std::sync::Arc::new(Vec::new()),
            dense_visual_timestamps: None,
        };
        let files = vec![mk(1, source_words), mk(2, clip_words)];
        let seen = std::cell::RefCell::new(Vec::new());
        let report = |stage: Stage, done: u64, total: u64| {
            seen.borrow_mut().push((stage, done, total));
        };
        let out = compare_with_progress(
            &files,
            &Config::default(),
            None,
            &CancelToken::new(),
            None,
            Some(&report),
        )
        .unwrap();
        assert!(!out.pairs.is_empty());
        let events = seen.into_inner();
        for stage in [Stage::AudioMatch, Stage::AiMatch, Stage::Grouping] {
            let mut points: Vec<(u64, u64)> = events
                .iter()
                .filter(|(s, _, _)| *s == stage)
                .map(|(_, d, t)| (*d, *t))
                .collect();
            assert!(!points.is_empty(), "no progress reported for {stage:?}");
            let total = points[0].1;
            assert!(points.iter().all(|(_, t)| *t == total));
            assert_eq!(points.remove(0).0, 0, "{stage:?} should start at zero");
            let last = events.iter().rev().find(|(s, _, _)| *s == stage).unwrap();
            assert_eq!(last.1, last.2, "{stage:?} should end at 100%");
        }
    }

    #[test]
    fn ai_pass_is_skipped_when_disabled() {
        let files = vec![input(1, 60_000, 1), input(2, 30_000, 2)];
        let out = ai_pairs(&files, &Config::default(), &CancelToken::new(), None).unwrap();
        assert!(out.is_empty());
    }
    fn dense_embedding(seed: usize) -> cs_core::QuantEmbedding {
        let mut values = [0i8; 384];
        let mut state = (seed as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        for (i, value) in values.iter_mut().enumerate() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            *value = if state.wrapping_add(i as u64) & 1 == 0 {
                127
            } else {
                -127
            };
        }
        cs_core::QuantEmbedding::from_slice(&values).unwrap()
    }

    #[test]
    fn inverted_ai_index_finds_matching_clip_and_ignores_unrelated() {
        let mut source = input(1, 150_000, 0);
        source.dense = std::sync::Arc::new((0..30).map(|i| Some(dense_embedding(i))).collect());
        let mut clip = input(2, 30_000, 0);
        clip.dense = std::sync::Arc::new((10..16).map(|i| Some(dense_embedding(i))).collect());
        let mut unrelated = input(3, 30_000, 0);
        unrelated.dense =
            std::sync::Arc::new((100..106).map(|i| Some(dense_embedding(i))).collect());
        let files = [&source, &clip, &unrelated];
        let candidates = ai_candidate_pairs(&files, 8_000, 3, 100);
        assert!(
            candidates
                .iter()
                .any(|c| c.short == FileId(2) && c.long == FileId(1)),
            "matching clip/source pair missing: {candidates:?}"
        );
        assert!(
            !candidates
                .iter()
                .any(|c| c.short == FileId(3) || c.long == FileId(3)),
            "unrelated file must not become a candidate: {candidates:?}"
        );
    }
    #[test]
    fn dense_visual_sequence_votes_a_silent_clip_without_audio_or_ai() {
        let hash = |seed: usize| {
            cs_core::PdqHash([
                0x9e3779b97f4a7c15u64.wrapping_mul(seed as u64 + 1),
                0xbf58476d1ce4e5b9u64.wrapping_mul(seed as u64 + 3),
                0x94d049bb133111ebu64.wrapping_mul(seed as u64 + 5),
                0x2545f4914f6cdd1du64.wrapping_mul(seed as u64 + 7),
            ])
        };
        let sample = |seed: usize| {
            Some(cs_core::fingerprint::DenseVisualSample {
                phash: hash(seed),
                phash_rot90: Some(cs_core::PdqHash([seed as u64, 1, 2, 3])),
                phash_rot270: Some(cs_core::PdqHash([seed as u64, 4, 5, 6])),
                quality: 90,
            })
        };
        let mut source = input(1, 100_000, 0);
        source.dense_visual = std::sync::Arc::new((0..30).map(sample).collect());
        source.dense_visual_timestamps = Some(std::sync::Arc::new(
            (0..30).map(|i| i as u64 * 3000).collect(),
        ));
        let clip = input(2, 24_000, 0);
        let clip = CompareInput {
            dense_visual: std::sync::Arc::new((10..18).map(sample).collect()),
            dense_visual_timestamps: Some(std::sync::Arc::new(
                (0..8).map(|i| i as u64 * 3000).collect(),
            )),
            ..clip
        };
        let cfg = Config::default();
        let cancel = CancelToken::new();
        let pairs = dense_visual_pairs(&[source, clip], &cfg, &cancel, None).unwrap();
        assert_eq!(pairs.len(), 1, "expected one dense visual pair: {pairs:?}");
        assert_eq!(pairs[0].offset_ms, 30_000);
        assert!(pairs[0].evidence.visual_score > 0.99);
    }
}
