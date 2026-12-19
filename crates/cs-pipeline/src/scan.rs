//! Scan stage: turn files on disk into stored fingerprints.
//!
//! One file is processed end to end before the next starts, so a crash loses at
//! most the file in flight. Within a file the work is sequential on purpose: the
//! optical drive, not the CPU, is the bottleneck for random seeks.

use std::path::Path;
use std::time::Duration;

use cs_core::fingerprint::{AudioFingerprint, AudioState, DenseVisualSample};
use cs_core::types::{Gray32, Gray64, MediaInfo, QuantEmbedding, Rgb224};
use cs_core::{CancelToken, Config, ProgressSink, Stage};
use cs_fingerprint::{
    build_samples_with_aspect, classify, dense_visual_from_rgb224, plan_sample_times,
    ChromaWordStream,
};
use cs_media::MediaTools;
use cs_store::{FileRow, FileStatus};
use tracing::{debug, info, warn};

use crate::error::PipelineError;

/// Everything a finished scan produced for one file.
#[derive(Clone, Debug)]
pub struct ScannedFile {
    /// Row ready to be written to the files table.
    pub row: FileRow,
    /// Visual samples, already hashed.
    pub samples: Vec<cs_core::VisualSample>,
    /// Audio word stream.
    pub audio: AudioFingerprint,
    /// Dense timeline, when the AI pass ran.
    pub dense: Option<Vec<Option<QuantEmbedding>>>,
    /// Sampling interval of that timeline, in milliseconds.
    pub dense_interval_ms: u32,
    /// Real timestamp of each dense slot; empty when AI did not run.
    pub dense_timestamps: Vec<u64>,
    /// Dense perceptual-hash sequence on the keyframe grid.
    pub dense_visual: Option<Vec<Option<DenseVisualSample>>>,
}

/// Dense embedding timeline produced by an AI-only backfill pass.
#[derive(Clone, Debug)]
pub struct DenseBackfill {
    /// Embedded frames on the adaptive dense grid; gaps are None.
    pub dense: Vec<Option<QuantEmbedding>>,
    /// Grid interval recorded alongside the timeline.
    pub dense_interval_ms: u32,
    /// Real timestamp of each dense slot.
    pub dense_timestamps: Vec<u64>,
    /// Dense perceptual-hash sequence on the keyframe grid.
    pub dense_visual: Vec<Option<DenseVisualSample>>,
}

/// Dense perceptual-hash sequence rebuilt without running AI inference.
#[derive(Clone, Debug)]
pub struct DenseVisualBackfill {
    /// Dense PDQ samples on the keyframe grid.
    pub dense_visual: Vec<Option<DenseVisualSample>>,
    /// Sampling interval in milliseconds.
    pub interval_ms: u32,
    /// Real timestamp per slot.
    pub timestamps: Vec<u64>,
}

/// Rebuilds the dense PDQ sequence by decoding keyframes only, with no ONNX run.
pub fn backfill_dense_visual_file(
    tools: &MediaTools,
    path: &Path,
    cfg: &Config,
    existing_timestamps: Option<&[u64]>,
    sink: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<DenseVisualBackfill, PipelineError> {
    cancel.check().map_err(|_| PipelineError::Cancelled)?;
    let report = |partial: f32| {
        let mut p = cs_core::Progress::new(Stage::Hashing, 0, 1);
        p.partial = partial;
        sink.report(p);
    };
    report(0.05);
    let info = tools.probe_with(path, cancel)?;
    let (dense_visual, interval, timestamps) = sample_dense_visual_only(
        tools,
        path,
        &info,
        cfg,
        cancel,
        existing_timestamps,
        |fraction| {
            report(0.05 + 0.95 * fraction);
        },
    )?;
    report(1.0);
    Ok(DenseVisualBackfill {
        dense_visual,
        interval_ms: u32::try_from(interval).unwrap_or(5000),
        timestamps,
    })
}

/// Real timestamps rebuilt for an existing dense timeline without re-embedding.
#[derive(Clone, Debug)]
pub struct DenseTimestampBackfill {
    /// Real timestamp per dense slot, in milliseconds.
    pub timestamps: Vec<u64>,
}

/// Rebuilds only the real timestamps of an existing dense timeline from the
/// container's keyframe packet list. Embeddings and file rows stay untouched.
pub fn backfill_dense_timestamps_file(
    tools: &MediaTools,
    path: &Path,
    interval_ms: u32,
    frame_count: usize,
    sink: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<DenseTimestampBackfill, PipelineError> {
    cancel.check().map_err(|_| PipelineError::Cancelled)?;
    let report = |partial: f32| {
        let mut p = cs_core::Progress::new(Stage::Embedding, 0, 1);
        p.partial = partial;
        sink.report(p);
    };
    report(0.05);
    let keyframes = tools.keyframe_timestamps(path, cancel)?;
    let timestamps = map_grid_to_keyframes(interval_ms, frame_count, &keyframes);
    report(1.0);
    Ok(DenseTimestampBackfill { timestamps })
}

/// Maps each nominal dense slot to the real keyframe timestamp whose frame the
/// fps filter placed on that slot. The filter selects the nearest keyframe, with
/// ties going to the earlier one; when no keyframe is known the nominal grid is
/// retained so old data remains usable.
#[must_use]
pub fn map_grid_to_keyframes(interval_ms: u32, frame_count: usize, keyframes: &[u64]) -> Vec<u64> {
    let interval = u64::from(interval_ms.max(1));
    (0..frame_count)
        .map(|idx| {
            let grid = (idx as u64).saturating_mul(interval);
            keyframes
                .iter()
                .copied()
                .min_by_key(|ts| (ts.abs_diff(grid), *ts))
                .unwrap_or(grid)
        })
        .collect()
}

/// Visual samples rebuilt with the current geometric views.
#[derive(Clone, Debug)]
pub struct VisualBackfill {
    /// Replacement visual samples for an already fingerprinted file.
    pub samples: Vec<cs_core::VisualSample>,
}

/// Recomputes only the sampled visual hashes for an existing row.
///
/// Audio words, dense embeddings and the file row are left untouched. This is the
/// cheap migration path for adding rotation and centered-square views: it decodes
/// only the same five sample frames per file, not the whole video again.
pub fn backfill_visual_file(
    tools: &MediaTools,
    path: &Path,
    cfg: &Config,
    sink: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<VisualBackfill, PipelineError> {
    cancel.check().map_err(|_| PipelineError::Cancelled)?;
    let report = |partial: f32| {
        let mut p = cs_core::Progress::new(Stage::Hashing, 0, 1);
        p.partial = partial;
        sink.report(p);
    };
    report(0.05);
    let info = tools.probe_with(path, cancel)?;
    let duration_ms = cs_core::time::to_ms(info.duration);
    let times_ms = plan_sample_times(duration_ms, &cfg.visual);
    let durations: Vec<Duration> = times_ms
        .iter()
        .map(|ms| Duration::from_millis(*ms))
        .collect();
    let pairs = match tools.extract_fused_samples(path, &durations, cancel) {
        Ok(pairs) => pairs,
        Err(cs_media::MediaError::Cancelled) => return Err(PipelineError::Cancelled),
        Err(e) => {
            return Err(PipelineError::Media(e));
        }
    };
    let frames: Vec<Option<Gray32>> = pairs.iter().map(|(g, _)| g.clone()).collect();
    let analysis: Vec<Gray64> = pairs.into_iter().filter_map(|(_, g)| g).collect();
    let aspect = Some((info.width, info.height));
    let samples = build_samples_with_aspect(&times_ms, &frames, &analysis, &cfg.visual, aspect);
    report(1.0);
    Ok(VisualBackfill { samples })
}

/// Probes and computes only the dense AI embeddings for a file whose visual and
/// audio fingerprints are already stored and current.
///
/// This is the incremental path used when AI scanning is enabled later. It never
/// rewrites visual samples, audio words or the file row: the caller stores the
/// returned timeline under the existing file id, preserving its base fingerprints.
pub fn backfill_dense_file(
    tools: &MediaTools,
    path: &Path,
    cfg: &Config,
    sink: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<DenseBackfill, PipelineError> {
    cancel.check().map_err(|_| PipelineError::Cancelled)?;
    let report = |partial: f32| {
        let mut p = cs_core::Progress::new(Stage::Embedding, 0, 1);
        p.partial = partial;
        sink.report(p);
    };
    report(0.03);
    let info = tools.probe_with(path, cancel)?;
    report(0.08);
    let (dense, interval, timestamps, dense_visual) =
        sample_dense(tools, path, &info, cfg, cancel, |fraction| {
            report(0.08 + 0.92 * fraction);
        })?;
    report(1.0);
    Ok(DenseBackfill {
        dense,
        dense_interval_ms: u32::try_from(interval).unwrap_or(5000),
        dense_timestamps: timestamps,
        dense_visual,
    })
}

/// Probes, samples and fingerprints one file.
///
/// A decode failure is recorded rather than propagated: the row keeps the file
/// visible so the next run does not retry a known bad file, and the caller can
/// report it once.
pub fn scan_file(
    tools: &MediaTools,
    path: &Path,
    size: u64,
    mtime_ns: i64,
    cfg: &Config,
    sink: &dyn ProgressSink,
    cancel: &CancelToken,
) -> Result<ScannedFile, PipelineError> {
    cancel.check().map_err(|_| PipelineError::Cancelled)?;

    let info = match tools.probe_with(path, cancel) {
        Ok(i) => i,
        Err(e) => {
            warn!(path = %path.display(), error = %e, "probe failed");
            return Ok(failed_row(path, size, mtime_ns, e.to_string(), cfg));
        }
    };

    // Fraction of one file: probing 0.05, visual frames 0.15, audio 0.55, dense 0.25.
    let report = |stage: Stage, partial: f32| {
        let mut p = cs_core::Progress::new(stage, 0, 1);
        p.partial = partial;
        sink.report(p);
    };
    report(Stage::Hashing, 0.05);
    let duration_ms = cs_core::time::to_ms(info.duration);
    let times_ms = plan_sample_times(duration_ms, &cfg.visual);
    let durations: Vec<Duration> = times_ms
        .iter()
        .map(|ms| Duration::from_millis(*ms))
        .collect();
    let pairs = match tools.extract_fused_samples(path, &durations, cancel) {
        Ok(pairs) => pairs,
        Err(cs_media::MediaError::Cancelled) => return Err(PipelineError::Cancelled),
        Err(e) => {
            warn!(path = %path.display(), error = %e, "video sample extraction failed; recording failed file");
            return Ok(failed_row(
                path,
                size,
                mtime_ns,
                decode_failure_summary(&e),
                cfg,
            ));
        }
    };
    let frames: Vec<Option<Gray32>> = pairs.iter().map(|(g, _)| g.clone()).collect();
    let analysis: Vec<Gray64> = pairs.into_iter().filter_map(|(_, g)| g).collect();
    let samples = build_samples_with_aspect(
        &times_ms,
        &frames,
        &analysis,
        &cfg.visual,
        Some((info.width, info.height)),
    );
    report(Stage::Hashing, 0.15);

    report(Stage::Hashing, 0.15);
    let audio = match fingerprint_audio(tools, path, &info, cfg, cancel) {
        Ok(audio) => audio,
        Err(PipelineError::Cancelled) => return Err(PipelineError::Cancelled),
        Err(PipelineError::Media(cs_media::MediaError::Cancelled)) => {
            return Err(PipelineError::Cancelled)
        }
        Err(PipelineError::Media(e)) => {
            // Corrupt audio is a per-file problem, not a reason to abort or show a
            // multi-kilobyte ffmpeg dump in the window. Record a normal failed row
            // (DecodeFailed) so it is counted once and skipped by later scans.
            warn!(path = %path.display(), error = %e, "audio decode failed; recording failed file");
            return Ok(failed_row(
                path,
                size,
                mtime_ns,
                decode_failure_summary(&e),
                cfg,
            ));
        }
        Err(e) => return Err(e),
    };
    report(Stage::Hashing, 0.55);

    let (dense, dense_interval_ms, dense_timestamps, dense_visual) = if cfg.ai.enabled {
        let (frames, interval, timestamps, visual) = match sample_dense(
            tools,
            path,
            &info,
            cfg,
            cancel,
            |fraction| {
                report(Stage::Hashing, 0.55 + 0.45 * fraction);
            },
        ) {
            Ok(result) => result,
            Err(PipelineError::Cancelled) => return Err(PipelineError::Cancelled),
            Err(PipelineError::Media(cs_media::MediaError::Cancelled)) => {
                return Err(PipelineError::Cancelled)
            }
            Err(PipelineError::Media(e)) => {
                warn!(path = %path.display(), error = %e, "AI frame extraction failed; recording failed file");
                return Ok(failed_row(
                    path,
                    size,
                    mtime_ns,
                    decode_failure_summary(&e),
                    cfg,
                ));
            }
            Err(e) => return Err(e),
        };
        (
            Some(frames),
            u32::try_from(interval).unwrap_or(5000),
            timestamps,
            Some(visual),
        )
    } else {
        let (visual, interval, timestamps) = match sample_dense_visual_only(
            tools,
            path,
            &info,
            cfg,
            cancel,
            None,
            |fraction| {
                report(Stage::Hashing, 0.55 + 0.45 * fraction);
            },
        ) {
            Ok(result) => result,
            Err(PipelineError::Cancelled) => return Err(PipelineError::Cancelled),
            Err(PipelineError::Media(cs_media::MediaError::Cancelled)) => {
                return Err(PipelineError::Cancelled)
            }
            Err(PipelineError::Media(e)) => {
                warn!(path = %path.display(), error = %e, "dense visual extraction failed; recording failed file");
                return Ok(failed_row(
                    path,
                    size,
                    mtime_ns,
                    decode_failure_summary(&e),
                    cfg,
                ));
            }
            Err(e) => return Err(e),
        };
        (
            None,
            u32::try_from(interval).unwrap_or(5000),
            timestamps,
            Some(visual),
        )
    };
    report(Stage::Hashing, 1.0);

    let status = match audio.state {
        AudioState::NoAudio => FileStatus::NoAudio,
        _ => FileStatus::Ok,
    };
    let row = FileRow {
        id: cs_core::FileId(0),
        path: path.to_path_buf(),
        size,
        mtime_ns,
        duration_ms: Some(duration_ms),
        width: Some(info.width),
        height: Some(info.height),
        fps: info.fps,
        codec: Some(info.codec.clone()),
        bitrate: info.bitrate,
        status,
        audio_state: Some(audio.state.as_str().to_string()),
        fingerprint_key: None,
        indexed_at: Some(now_secs()),
    };
    debug!(
        path = %path.display(),
        samples = samples.len(),
        words = audio.words.len(),
        state = audio.state.as_str(),
        "file scanned"
    );
    Ok(ScannedFile {
        row,
        samples,
        audio,
        dense,
        dense_interval_ms,
        dense_timestamps,
        dense_visual,
    })
}

/// One short, readable decoder line for logs. The full ffmpeg stderr can contain
/// thousands of repeated AAC/H.264 syntax errors and is never useful in a UI banner.
fn decode_failure_summary(error: &cs_media::MediaError) -> String {
    let text = error.to_string();
    let line = text
        .lines()
        .find(|line| {
            line.contains("[aac @")
                || line.contains("[h264 @")
                || line.contains("[hevc @")
                || line.contains("decode failed")
                || line.contains("Invalid data")
        })
        .or_else(|| text.lines().next())
        .unwrap_or("媒体解码失败")
        .trim();
    let shortened: String = line.chars().take(220).collect();
    if shortened.is_empty() {
        "媒体解码失败".to_owned()
    } else {
        shortened
    }
}

fn failed_row(path: &Path, size: u64, mtime_ns: i64, detail: String, cfg: &Config) -> ScannedFile {
    info!(path = %path.display(), detail = %detail, "recording a failed file");
    ScannedFile {
        row: FileRow {
            id: cs_core::FileId(0),
            path: path.to_path_buf(),
            size,
            mtime_ns,
            duration_ms: None,
            width: None,
            height: None,
            fps: None,
            codec: None,
            bitrate: None,
            status: FileStatus::DecodeFailed,
            audio_state: Some(AudioState::Failed.as_str().to_string()),
            fingerprint_key: None,
            indexed_at: Some(now_secs()),
        },
        samples: Vec::new(),
        // A decode failure is not the same as a missing audio track, so the state
        // stays Failed even though the word stream is empty either way.
        audio: AudioFingerprint {
            words: Vec::new(),
            words_per_sec: cfg.audio.words_per_sec(),
            state: AudioState::Failed,
        },
        dense: None,
        dense_interval_ms: 5000,
        dense_timestamps: Vec::new(),
        dense_visual: None,
    }
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(0))
        .unwrap_or(0)
}

/// Streams the first audio track through the chroma extractor.
fn fingerprint_audio(
    tools: &MediaTools,
    path: &Path,
    info: &MediaInfo,
    cfg: &Config,
    cancel: &CancelToken,
) -> Result<AudioFingerprint, PipelineError> {
    if !info.has_audio {
        return Ok(AudioFingerprint::no_audio(cfg.audio.words_per_sec()));
    }
    let mut stream = ChromaWordStream::new(
        cfg.audio.sample_rate,
        cfg.audio.frame_size,
        cfg.audio.hop_size,
    )?;
    let has_audio = tools.stream_audio_pcm(
        path,
        cfg.audio.sample_rate,
        info.duration,
        &mut |chunk| stream.push(chunk),
        cancel,
    )?;
    if !has_audio {
        return Ok(AudioFingerprint::no_audio(cfg.audio.words_per_sec()));
    }
    let words = stream.finish();
    let state = classify(
        &words,
        cfg.audio.silent_zero_share,
        cfg.audio.repetitive_distinct_share,
    );
    Ok(AudioFingerprint {
        words,
        #[allow(clippy::cast_possible_truncation)]
        words_per_sec: cfg.audio.words_per_sec(),
        state,
    })
}

type DenseSample = (
    Vec<Option<QuantEmbedding>>,
    u64,
    Vec<u64>,
    Vec<Option<DenseVisualSample>>,
);

/// Samples the dense embedding grid used by the sub-clip matcher.
fn sample_dense(
    tools: &MediaTools,
    path: &Path,
    info: &MediaInfo,
    cfg: &Config,
    cancel: &CancelToken,
    mut progress: impl FnMut(f32),
) -> Result<DenseSample, PipelineError> {
    let duration_ms = cs_core::time::to_ms(info.duration);
    let (source_interval, _clip_interval) = cs_ai::grid_intervals(
        duration_ms,
        cfg.ai.max_frames_per_file,
        cfg.ai.base_interval_secs,
    );
    let slots = usize::try_from(duration_ms / source_interval.max(1)).unwrap_or(0) + 1;
    let mut timeline: Vec<Option<QuantEmbedding>> =
        vec![None; slots.min(cfg.ai.max_frames_per_file)];
    let mut visual_timeline: Vec<Option<DenseVisualSample>> =
        vec![None; slots.min(cfg.ai.max_frames_per_file)];

    // Frames are embedded in batches as they arrive rather than collected first. A
    // single 224x224 RGB frame is 150 kB, so buffering the whole file at a 400 frame cap
    // cost about 60 MB per worker, and six workers scanning in parallel would hold
    // hundreds of megabytes for no reason: nothing needs the frames once the embedding
    // exists.
    let model = match &cfg.ai.model_path {
        Some(p) => p.clone(),
        None => cs_ai::default_model_path(&cs_store::DataDirs::platform_default().ai_dir()),
    };
    let mut pending: Vec<(u64, Rgb224)> = Vec::with_capacity(cfg.ai.max_batch.max(1));
    let mut embed_error: Option<PipelineError> = None;
    let interval = Duration::from_millis(source_interval);
    // An estimate of how many frames will come: the timeline length is the same
    // formula the sampler uses for its cap, so the fraction reaches 1 at the end.
    let expected = timeline.len().max(1) as f32;
    let mut embedded = 0usize;
    tools.stream_dense_frames(
        path,
        interval,
        cfg.ai.max_frames_per_file,
        info.duration,
        // The streaming callback cannot fail, so a batch error is parked here and
        // reported once the decode finishes: continuing without embeddings would
        // produce a file that silently has no dense timeline.
        &mut |ts, frame| {
            if embed_error.is_some() {
                return;
            }
            let idx = usize::try_from(ts / source_interval.max(1)).unwrap_or(0);
            if let Some(slot) = visual_timeline.get_mut(idx) {
                *slot = Some(dense_visual_from_rgb224(&frame));
            }
            pending.push((ts, frame));
            if pending.len() >= cfg.ai.max_batch.max(1) {
                if let Err(e) =
                    embed_pending(&model, cfg, &mut pending, &mut timeline, source_interval)
                {
                    embed_error = Some(e);
                } else {
                    embedded += cfg.ai.max_batch.max(1);
                    progress((embedded as f32 / expected).min(0.99));
                }
            }
        },
        cancel,
    )?;
    if let Some(e) = embed_error {
        return Err(e);
    }
    embed_pending(&model, cfg, &mut pending, &mut timeline, source_interval)?;
    let keyframes = tools.keyframe_timestamps(path, cancel)?;
    let timestamps = map_grid_to_keyframes(
        u32::try_from(source_interval).unwrap_or(5000),
        timeline.len(),
        &keyframes,
    );
    progress(1.0);
    Ok((timeline, source_interval, timestamps, visual_timeline))
}

/// Samples dense PDQ frames only (no ONNX inference) for AI-disabled files and
/// for backfilling old rows. Uses the same keyframe grid and timestamps as AI.
type DenseVisualResult = (Vec<Option<DenseVisualSample>>, u64, Vec<u64>);

fn sample_dense_visual_only(
    tools: &MediaTools,
    path: &Path,
    info: &MediaInfo,
    cfg: &Config,
    cancel: &CancelToken,
    existing_timestamps: Option<&[u64]>,
    mut progress: impl FnMut(f32),
) -> Result<DenseVisualResult, PipelineError> {
    let duration_ms = cs_core::time::to_ms(info.duration);
    let (source_interval, _) = cs_ai::grid_intervals(
        duration_ms,
        cfg.ai.max_frames_per_file,
        cfg.ai.base_interval_secs,
    );
    let slots = usize::try_from(duration_ms / source_interval.max(1)).unwrap_or(0) + 1;
    let slot_count = slots.min(cfg.ai.max_frames_per_file);
    let mut timeline: Vec<Option<DenseVisualSample>> = vec![None; slot_count];
    let interval = Duration::from_millis(source_interval);
    let expected = slot_count.max(1) as f32;
    let mut count = 0usize;
    tools.stream_dense_frames(
        path,
        interval,
        cfg.ai.max_frames_per_file,
        info.duration,
        &mut |ts, frame| {
            let idx = usize::try_from(ts / source_interval.max(1)).unwrap_or(0);
            if let Some(slot) = timeline.get_mut(idx) {
                *slot = Some(dense_visual_from_rgb224(&frame));
            }
            count += 1;
            progress((count as f32 / expected).min(0.99));
        },
        cancel,
    )?;
    let existing = existing_timestamps
        .filter(|times| times.len() >= timeline.len() && times.iter().any(|t| *t > 0))
        .map(|times| times[..timeline.len()].to_vec());
    let timestamps = if let Some(times) = existing {
        times
    } else {
        let keyframes = tools.keyframe_timestamps(path, cancel)?;
        map_grid_to_keyframes(
            u32::try_from(source_interval).unwrap_or(5000),
            timeline.len(),
            &keyframes,
        )
    };
    progress(1.0);
    Ok((timeline, source_interval, timestamps))
}

/// Embeds whatever has accumulated and writes it into the timeline.
///
/// The session is process wide, not per worker: ONNX Runtime allows one environment per
/// process, so a per-thread load fails from the second worker onwards with "only one
/// environment is allowed per process".
fn embed_pending(
    model: &Path,
    cfg: &Config,
    pending: &mut Vec<(u64, Rgb224)>,
    timeline: &mut [Option<QuantEmbedding>],
    interval_ms: u64,
) -> Result<(), PipelineError> {
    if pending.is_empty() {
        return Ok(());
    }
    let refs: Vec<&Rgb224> = pending.iter().map(|(_, f)| f).collect();
    let embeddings = cs_ai::embed_batch(
        model,
        cfg.ai.runtime_path.as_deref(),
        cfg.ai.intra_threads,
        cfg.ai.max_batch,
        &refs,
    )?;
    for ((ts, _), e) in pending.iter().zip(embeddings) {
        let idx = usize::try_from(ts / interval_ms.max(1)).unwrap_or(0);
        if idx < timeline.len() {
            timeline[idx] = Some(e);
        }
    }
    // The frames are dropped here rather than kept: nothing downstream needs the pixels.
    pending.clear();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_row_keeps_the_file_visible() {
        let cfg = Config::default();
        let row = failed_row(Path::new("bad.mp4"), 100, 5, "boom".into(), &cfg);
        assert_eq!(row.row.status, FileStatus::DecodeFailed);
        assert_eq!(row.row.size, 100);
        assert!(row.samples.is_empty());
        assert_eq!(row.audio.state, AudioState::Failed);
    }

    #[test]
    fn corrupt_media_error_summary_is_one_short_readable_line() {
        let huge = format!(
            "{}[aac @ 000001] channel element 3.0 is not allocated\n{}",
            "junk line\n".repeat(3000),
            "Error submitting packet to decoder: Invalid data found\n".repeat(2000)
        );
        let err = cs_media::MediaError::Exit {
            program: "ffmpeg".into(),
            code: Some(-22),
            stderr: huge,
        };
        let summary = decode_failure_summary(&err);
        assert!(summary.contains("[aac @ 000001]"), "summary: {summary}");
        assert!(
            summary.chars().count() <= 220,
            "summary must stay short: {}",
            summary.chars().count()
        );
        assert!(!summary.contains('\n'), "summary must be one line");
    }

    #[test]
    fn a_file_without_audio_is_marked_no_audio() {
        let fp = AudioFingerprint::no_audio(8.077);
        assert_eq!(fp.state, AudioState::NoAudio);
        assert!(fp.is_empty());
    }

    #[test]
    fn dense_slots_map_to_nearest_keyframe_with_earlier_tie_break() {
        let keyframes = vec![
            0, 2000, 4000, 6000, 8000, 10000, 12000, 14000, 16000, 18000, 20000,
        ];
        let mapped = map_grid_to_keyframes(5000, 5, &keyframes);
        assert_eq!(mapped, vec![0, 4000, 10000, 14000, 20000]);
        assert_eq!(map_grid_to_keyframes(5000, 3, &[]), vec![0, 5000, 10000]);
    }
}
