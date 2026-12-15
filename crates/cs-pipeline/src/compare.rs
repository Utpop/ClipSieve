//! Compare stage: turn stored fingerprints into groups.
//!
//! The stage is deliberately split into cheap recall and expensive confirmation.
//! Duration buckets find re-encodes, the audio index finds shared sound, and only
//! the survivors are confirmed visually. Sub-clip containment uses the dense
//! embedding timeline, which is the only pass that finds a short excerpt of a
//! long recording without any shared audio.

use std::collections::HashMap;
use std::path::PathBuf;

use cs_core::fingerprint::DenseTimeline;
use cs_core::types::{FileId, TimeRange};
use cs_core::AudioConfig;
use cs_core::{
    AlgorithmFlags, CancelToken, Config, MatchEvidence, PairMatch, RelationKind, Side, Stage,
};
use cs_index::{containment_pairs, duration_pairs, TimedFile};
use cs_match::{ClusterConfig, FileFacts, Track};
use tracing::{debug, info};

/// Hamming distance below which two PDQ hashes describe the same frame.
///
/// A quarter of the 256 bit hash is the tolerance the perceptual hash literature uses for
/// re-encodes; above it, unrelated frames begin to collide.
const PDQ_MATCH_DISTANCE: u32 = 24;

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
            let min_share = cfg.visual.min_matching_samples;
            // PDQ distances below a quarter of the bit count are the usual tolerance for a
            // re-encode; above it, unrelated frames start to collide.
            let max_dist = PDQ_MATCH_DISTANCE;
            let counts = cs_fingerprint::count_matches(
                &a.samples,
                &b.samples,
                cfg.visual.pdq_min_quality,
                max_dist,
                cfg.visual.compare_flipped,
                cfg.visual.match_black_bars,
            );
            if !counts.passes(min_share) {
                continue;
            }
            let kind = if counts.flipped > counts.normal && counts.flipped >= counts.cropped {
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
            let shared = TimeRange::new(0, b.duration_ms.min(a.duration_ms));
            pairs.push(PairMatch {
                a: a.id,
                b: b.id,
                kind,
                clip_is: cs_match::clip_side(a.duration_ms, b.duration_ms),
                offset_ms: 0,
                segments: vec![shared],
                // Visual pairs always start both files at zero, so the clip timeline is
                // the same interval as the source timeline.
                clip_segments: vec![shared],
                evidence: MatchEvidence {
                    visual_score: counts.share(),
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
        let longer_shared = segments.iter().map(TimeRange::len_ms).sum::<u64>();
        let kind = if longer_shared * 100 >= source.duration_ms * 95 {
            RelationKind::SameContent
        } else {
            RelationKind::SubClip
        };
        debug!(
            clip = %clip.id,
            source = %source.id,
            offset_ms = offset,
            shared_ms = longer_shared,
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
    let timed: Vec<TimedFile> = with_dense
        .iter()
        .map(|f| TimedFile {
            id: f.id,
            duration_ms: f.duration_ms,
        })
        .collect();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let min_clip_ms = (f64::from(cfg.ai.min_clip_secs) * 1000.0) as u64;
    // The cap lives in the configuration because a library larger than it silently loses
    // long file pairs; hitting it is worth a log line rather than a quiet truncation.
    let candidates = containment_pairs(&timed, min_clip_ms, cfg.ai.max_pairs);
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
        let Some(m) = cs_ai::match_timeline_parts(
            long.dense.as_slice(),
            long.dense_interval_ms,
            short.dense.as_slice(),
            short.dense_interval_ms,
            &vote_cfg,
        ) else {
            continue;
        };
        let first = short.duration_ms.min(long.duration_ms);
        let segments = m.segments.clone();
        let shared: u64 = segments.iter().map(TimeRange::len_ms).sum();
        let ratio = if first == 0 {
            0.0
        } else {
            shared as f64 / first as f64
        };
        let kind = if ratio >= 0.95 {
            RelationKind::SameContent
        } else {
            RelationKind::SubClip
        };
        // A trace rather than a debug print: the vote detail is useful when a specific pair
        // misbehaves, and it belongs in the log the user can filter, not on a console a
        // release build does not have.
        tracing::trace!(
            clip = %short.id,
            source = %long.id,
            offset_ms = m.offset_ms,
            shared,
            ratio,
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
            // Dense matching reports source ranges relative to one recovered offset;
            // rebasing and clamping gives the clip-side view used by the timeline.
            clip_segments: cs_core::types::merge_ranges(
                segments
                    .iter()
                    .filter_map(|r| {
                        let start = r.start_ms.max(m.offset_ms);
                        let end = r.end_ms.min(m.offset_ms.saturating_add(short.duration_ms));
                        (end > start)
                            .then(|| TimeRange::new(start - m.offset_ms, end - m.offset_ms))
                    })
                    .collect(),
            ),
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

/// Drops pairs whose visual confirmation contradicts a weak visual-only match.
///
/// Only perceptual-hash-only pairs are checked. A pair backed by shared audio is
/// never vetoed here, and that is a deliberate limitation rather than an
/// oversight: the burst search compares frames at the positions the audio pass
/// reported, and a clip that was re-encoded does not share frame timing with its
/// source. Measured on the corpus, requiring visual agreement rejected every
/// genuine sub-clip, because the frames simply never line up even though the audio
/// match was correct to within ten milliseconds. Audio agreement is the stronger
/// evidence of the two here, so it wins.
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
    for (step, p) in pairs.drain(..).enumerate() {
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
        if audio_backed || p.evidence.algorithms.contains(AlgorithmFlags::GRAY) {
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
        if verdict.checks == 0 || verdict.confirmed {
            kept.push(p);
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
fn dedup_pairs(pairs: Vec<PairMatch>) -> Vec<PairMatch> {
    let mut merged: HashMap<(FileId, FileId), PairMatch> = HashMap::new();
    for p in pairs {
        let key = (p.a.min(p.b), p.a.max(p.b));
        merged
            .entry(key)
            .and_modify(|existing| {
                existing.evidence.algorithms = existing.evidence.algorithms | p.evidence.algorithms;
                if p.evidence.audio_score.is_some() {
                    existing.evidence.audio_score = p.evidence.audio_score;
                }
                if p.evidence.ai_score.is_some() {
                    existing.evidence.ai_score = p.evidence.ai_score;
                }
                // The visual score always keeps the better of the two: the condition used
                // to depend on the best score of either side, so a pair whose audio score
                // was higher skipped the visual merge entirely.
                existing.evidence.visual_score =
                    existing.evidence.visual_score.max(p.evidence.visual_score);
                if p.kind.is_containment() && !existing.kind.is_containment() {
                    existing.kind = p.kind;
                    existing.clip_is = p.clip_is;
                    existing.offset_ms = p.offset_ms;
                    existing.segments.clone_from(&p.segments);
                    existing.clip_segments.clone_from(&p.clip_segments);
                }
                // A later pass with the richer clip-side intervals wins when the
                // existing pair only has visual intervals.
                if existing.clip_segments.is_empty() && !p.clip_segments.is_empty() {
                    existing.clip_segments.clone_from(&p.clip_segments);
                    existing.segments.clone_from(&p.segments);
                    existing.offset_ms = p.offset_ms;
                }
            })
            .or_insert(p);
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
}
