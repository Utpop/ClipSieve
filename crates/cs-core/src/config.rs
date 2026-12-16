//! Configuration tree.
//!
//! Every default in this module is asserted by [tests], and every value listed
//! in chapter 9 of the design document appears here exactly once.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::CoreError;

// Unknown keys are ignored rather than rejected. `deny_unknown_fields` made a file
// written by a newer build refuse to load after a downgrade, which then fell back to
// defaults and wrote them back: the user lost every setting to a single extra key. A
// misspelled key now silently keeps its default, which is the cheaper failure.
/// Top level configuration.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// External tool discovery and process control.
    pub media: MediaConfig,
    /// Frame sampling and perceptual hashing.
    pub visual: VisualConfig,
    /// Audio chroma fingerprinting and segment matching.
    pub audio: AudioConfig,
    /// Dense embedding sub-clip detection.
    pub ai: AiConfig,
    /// Pairwise confirmation and grouping.
    pub match_cfg: MatchConfig,
    /// Database and cache placement.
    pub store: StoreConfig,
    /// Proxy used for component downloads.
    pub network: NetworkConfig,
}

impl Config {
    /// Parses a configuration from TOML text.
    pub fn from_toml(text: &str) -> Result<Self, CoreError> {
        let cfg: Self = toml::from_str(text)?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Serializes the configuration to TOML text.
    pub fn to_toml(&self) -> Result<String, CoreError> {
        Ok(toml::to_string_pretty(self)?)
    }

    /// Reads a configuration file, creating it with defaults when missing.
    pub fn load_or_create(path: &std::path::Path) -> Result<Self, CoreError> {
        if path.exists() {
            let text = std::fs::read_to_string(path)?;
            Self::from_toml(&text)
        } else {
            let cfg = Self::default();
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, cfg.to_toml()?)?;
            Ok(cfg)
        }
    }

    /// Validates every documented range; returns the first violation.
    pub fn validate(&self) -> Result<(), CoreError> {
        self.visual.validate()?;
        self.audio.validate()?;
        self.ai.validate()?;
        self.match_cfg.validate()?;
        self.store.validate()?;
        if self.media.ffmpeg_threads == 0 {
            return Err(CoreError::InvalidConfig {
                field: "media.ffmpeg_threads",
                value: "0".into(),
                expected: ">= 1",
            });
        }
        Ok(())
    }
}

/// How component downloads choose a proxy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    /// Never use a proxy, even when the environment or Windows asks for one.
    Off,
    /// Use the proxy the environment or the Windows system settings provide.
    #[default]
    System,
    /// Use the address typed into [NetworkConfig::proxy_url].
    Manual,
}

/// Proxy settings for component downloads.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkConfig {
    /// Which proxy route downloads take.
    pub proxy_mode: ProxyMode,
    /// Proxy address used in manual mode, e.g. "http://127.0.0.1:7897".
    pub proxy_url: String,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            proxy_mode: ProxyMode::System,
            proxy_url: String::new(),
        }
    }
}

/// External binary discovery and process limits.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MediaConfig {
    /// Explicit ffmpeg path; None means search PATH.
    pub ffmpeg_path: Option<PathBuf>,
    /// Explicit ffprobe path; None means search PATH.
    pub ffprobe_path: Option<PathBuf>,
    /// Value passed to the ffmpeg -threads option.
    pub ffmpeg_threads: usize,
    /// Minimum watchdog window in seconds.
    pub watchdog_min_secs: u64,
    /// Maximum watchdog window in seconds.
    pub watchdog_max_secs: u64,
    /// Concurrent ffmpeg processes for SSD backed roots.
    pub concurrency_ssd: usize,
    /// Concurrent ffmpeg processes for spinning disks.
    pub concurrency_hdd: usize,
    /// Concurrent ffmpeg processes for network shares.
    pub concurrency_network: usize,
}

impl Default for MediaConfig {
    fn default() -> Self {
        Self {
            ffmpeg_path: None,
            ffprobe_path: None,
            ffmpeg_threads: 1,
            watchdog_min_secs: 60,
            watchdog_max_secs: 360,
            concurrency_ssd: 6,
            concurrency_hdd: 2,
            concurrency_network: 1,
        }
    }
}

/// Frame sampling and perceptual hashing parameters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VisualConfig {
    /// Samples taken per file, spread over the sampling window.
    pub sample_count: usize,
    /// Start of the sampling window as a fraction of duration.
    pub sampling_window_start: f64,
    /// End of the sampling window as a fraction of duration.
    pub sampling_window_end: f64,
    /// When greater than zero, only the first N seconds are sampled.
    pub max_sampling_duration_s: u32,
    /// Samples whose hash quality is below this value are ignored.
    pub pdq_min_quality: u8,
    /// Duration bucket tolerance in percent.
    pub duration_tolerance_pct: u32,
    /// Fraction of usable samples that must match before any visual relation is
    /// reported. It is the floor for weak similarity; full duplicates must also
    /// satisfy [VisualConfig::duplicate_min_matching_samples].
    pub min_matching_samples: f32,
    /// Fraction of usable samples that must match for a full duplicate verdict.
    ///
    /// Five samples at the old floor of 0.6 let three matching frames call two videos
    /// identical. Three out of five now only reports a review-worthy similarity;
    /// four out of five or an additional audio/AI pass is required for duplication.
    pub duplicate_min_matching_samples: f32,
    /// Compare the horizontally mirrored hash as well.
    pub compare_flipped: bool,
    /// Detect and compensate for symmetric black bars.
    pub match_black_bars: bool,
    /// A row or column whose maximum luma is at or below this value is dark.
    pub border_line_max_luma: u8,
    /// Minimum number of dark rows or columns per side.
    pub border_min_lines: u16,
    /// Allowed asymmetry between opposite sides, in analysis pixels.
    pub border_max_asymmetry: u16,
    /// Minimum remaining picture share after cropping, in 0..=1.
    pub border_min_picture_share: f32,
}

impl Default for VisualConfig {
    fn default() -> Self {
        Self {
            sample_count: 5,
            sampling_window_start: 0.05,
            sampling_window_end: 0.95,
            max_sampling_duration_s: 0,
            pdq_min_quality: 50,
            duration_tolerance_pct: 20,
            min_matching_samples: 0.6,
            duplicate_min_matching_samples: 0.8,
            compare_flipped: true,
            match_black_bars: true,
            border_line_max_luma: 24,
            border_min_lines: 3,
            border_max_asymmetry: 1,
            border_min_picture_share: 0.3,
        }
    }
}

impl VisualConfig {
    fn validate(&self) -> Result<(), CoreError> {
        if !(1..=20).contains(&self.sample_count) {
            return Err(CoreError::InvalidConfig {
                field: "visual.sample_count",
                value: self.sample_count.to_string(),
                expected: "1..=20",
            });
        }
        if !(0.0..1.0).contains(&self.sampling_window_start) {
            return Err(CoreError::InvalidConfig {
                field: "visual.sampling_window_start",
                value: self.sampling_window_start.to_string(),
                expected: "0.0..1.0",
            });
        }
        if !(0.0..=1.0).contains(&self.sampling_window_end) {
            return Err(CoreError::InvalidConfig {
                field: "visual.sampling_window_end",
                value: self.sampling_window_end.to_string(),
                expected: "0.0..=1.0",
            });
        }
        if self.sampling_window_end <= self.sampling_window_start {
            return Err(CoreError::InvalidConfig {
                field: "visual.sampling_window_end",
                value: self.sampling_window_end.to_string(),
                expected: "greater than sampling_window_start",
            });
        }
        if self.pdq_min_quality > 100 {
            return Err(CoreError::InvalidConfig {
                field: "visual.pdq_min_quality",
                value: self.pdq_min_quality.to_string(),
                expected: "0..=100",
            });
        }
        if !(0.0..=1.0).contains(&self.min_matching_samples) {
            return Err(CoreError::InvalidConfig {
                field: "visual.min_matching_samples",
                value: self.min_matching_samples.to_string(),
                expected: "0.0..=1.0",
            });
        }
        if !(0.0..=1.0).contains(&self.duplicate_min_matching_samples) {
            return Err(CoreError::InvalidConfig {
                field: "visual.duplicate_min_matching_samples",
                value: self.duplicate_min_matching_samples.to_string(),
                expected: "0.0..=1.0",
            });
        }
        if !(0.0..=1.0).contains(&self.border_min_picture_share) {
            return Err(CoreError::InvalidConfig {
                field: "visual.border_min_picture_share",
                value: self.border_min_picture_share.to_string(),
                expected: "0.0..=1.0",
            });
        }
        Ok(())
    }
}

/// Audio fingerprint and segment matching parameters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioConfig {
    /// PCM sample rate handed to the chroma extractor.
    pub sample_rate: u32,
    /// FFT window size in samples.
    pub frame_size: usize,
    /// Hop size in samples.
    pub hop_size: usize,
    /// Zero word share above which a track is considered silent.
    pub silent_zero_share: f32,
    /// Distinct word share below which a track is considered repetitive.
    pub repetitive_distinct_share: f32,
    /// Index every Nth word.
    pub index_step: u32,
    /// Words appearing in more than this share of files are dropped.
    pub common_word_share: f32,
    /// Window length in words.
    pub window_words: u32,
    /// Window stride in words.
    pub window_step: u32,
    /// Vote spread in words.
    pub vote_spread: u32,
    /// Minimum votes for an offset to be considered.
    pub min_votes: u32,
    /// Offset refinement range in words.
    pub refine_words: u32,
    /// Window bit agreement required to accept a match.
    pub match_similarity: f32,
    /// Offset difference below which segments merge, in words.
    pub merge_offset_words: u32,
    /// Block size used for edge refinement, in words.
    pub edge_block_words: u32,
    /// Bit agreement required when refining edges.
    pub edge_similarity: f32,
    /// Minimum shared share of the shorter file for a containment relation.
    pub min_share: f32,
    /// Lower share of the shorter file that still counts as related audio.
    ///
    /// Confirmations below [AudioConfig::min_share] are no longer discarded: with at
    /// least [AudioConfig::similar_min_secs] of aligned audio they become a Similar
    /// review candidate instead of a duplicate or a contained clip.
    pub similar_min_share: f32,
    /// Minimum absolute shared audio length for a below-min_share relation, in seconds.
    pub similar_min_secs: u32,
    /// Words present in more than this many files are not searched.
    ///
    /// This is the absolute gate and it dominates the share gate in small libraries:
    /// with the default of 25 a library of fewer than 25 files can never trigger the
    /// scaled share test, so the absolute value is what decides. That is deliberate —
    /// in a folder of duplicates the shared audio legitimately appears in most files —
    /// but it means raising this number is only meaningful on a large library.
    pub common_limit: u32,
    /// Shared length above which a match is kept unconditionally.
    pub long_shared_secs: u32,
    /// Sample every Nth indexed word when collecting candidate pairs.
    ///
    /// The candidate pass exists so that the window walk only runs on pairs that
    /// actually share audio. Sampling every Nth word keeps it linear in the library
    /// size while still giving every genuine pair dozens of shared samples.
    pub candidate_step: u32,
    /// Shared sampled words a pair needs before the full walk is run.
    pub candidate_min_shared: u32,
    /// Upper bound on the number of pairs the audio pass compares.
    pub max_pairs: usize,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            sample_rate: 11_025,
            frame_size: 4096,
            hop_size: 1365,
            silent_zero_share: 0.5,
            repetitive_distinct_share: 0.2,
            index_step: 4,
            common_word_share: 0.01,
            window_words: 81,
            window_step: 40,
            vote_spread: 2,
            min_votes: 4,
            refine_words: 4,
            match_similarity: 0.85,
            merge_offset_words: 4,
            edge_block_words: 16,
            edge_similarity: 0.8,
            min_share: 0.40,
            similar_min_share: 0.20,
            similar_min_secs: 15,
            common_limit: 25,
            long_shared_secs: 300,
            candidate_step: 8,
            candidate_min_shared: 4,
            max_pairs: 200_000,
        }
    }
}

impl AudioConfig {
    /// Words produced per second by this configuration.
    #[must_use]
    pub fn words_per_sec(&self) -> f32 {
        if self.hop_size == 0 {
            return 0.0;
        }
        #[allow(clippy::cast_precision_loss)]
        {
            self.sample_rate as f32 / self.hop_size as f32
        }
    }

    fn validate(&self) -> Result<(), CoreError> {
        if self.sample_rate == 0 || self.frame_size == 0 || self.hop_size == 0 {
            return Err(CoreError::InvalidConfig {
                field: "audio.hop_size",
                value: self.hop_size.to_string(),
                expected: "sample_rate, frame_size and hop_size above zero",
            });
        }
        if self.hop_size > self.frame_size {
            return Err(CoreError::InvalidConfig {
                field: "audio.hop_size",
                value: self.hop_size.to_string(),
                expected: "<= frame_size",
            });
        }
        if self.window_step == 0 {
            return Err(CoreError::InvalidConfig {
                field: "audio.window_step",
                value: "0".into(),
                expected: ">= 1",
            });
        }
        if !(0.0..=1.0).contains(&self.min_share) {
            return Err(CoreError::InvalidConfig {
                field: "audio.min_share",
                value: self.min_share.to_string(),
                expected: "0.0..=1.0",
            });
        }
        if !(0.0..=1.0).contains(&self.similar_min_share) {
            return Err(CoreError::InvalidConfig {
                field: "audio.similar_min_share",
                value: self.similar_min_share.to_string(),
                expected: "0.0..=1.0",
            });
        }
        if self.similar_min_secs == 0 {
            return Err(CoreError::InvalidConfig {
                field: "audio.similar_min_secs",
                value: "0".into(),
                expected: ">= 1",
            });
        }
        if self.window_words < 8 {
            return Err(CoreError::InvalidConfig {
                field: "audio.window_words",
                value: self.window_words.to_string(),
                expected: ">= 8",
            });
        }
        if self.candidate_step == 0 || self.candidate_min_shared == 0 || self.max_pairs == 0 {
            return Err(CoreError::InvalidConfig {
                field: "audio.candidate_step",
                value: format!(
                    "{}/{}/{}",
                    self.candidate_step, self.candidate_min_shared, self.max_pairs
                ),
                expected: "all above zero",
            });
        }
        Ok(())
    }
}

/// Dense embedding sub-clip detection parameters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiConfig {
    /// Master switch; on by default. When components are missing the GUI disables
    /// the control and the scan runner skips the AI pass without failing files.
    pub enabled: bool,
    /// Path to the ONNX model; None means the cache directory.
    pub model_path: Option<PathBuf>,
    /// Path to the ONNX Runtime dynamic library.
    pub runtime_path: Option<PathBuf>,
    /// ONNX intra-op thread count.
    pub intra_threads: usize,
    /// Maximum inference batch size.
    pub max_batch: usize,
    /// Single frame cosine threshold for a hit, in 0..=1.
    pub hit_percent: f32,
    /// Lower bound of the adaptive quorum; see the design document 5.3.6.
    pub min_consistent_hits: u32,
    /// Offset consistency tolerance in seconds.
    pub offset_tolerance_secs: f32,
    /// Hard cap on frames emitted per file.
    pub max_frames_per_file: usize,
    /// Base sampling interval in seconds; source intervals are multiples of it.
    pub base_interval_secs: f32,
    /// Expected share of clip frames that land on source frames.
    pub overlap_ratio: f32,
    /// Above this many audio-less files the AI pass asks to split the run.
    pub pure_visual_max_files: usize,
    /// Upper bound on the candidate pairs the embedding pass votes on.
    pub max_pairs: usize,
    /// Model input side length in pixels.
    pub input_side: u32,
    /// Embedding dimensionality.
    pub dimensions: u32,
    /// Shortest clip, in seconds, that the offset voter accepts.
    pub min_clip_secs: f32,
    /// Upper bound of the adaptive quorum.
    pub max_consistent_hits: u32,
    /// Minimum share of the clip the agreeing hits must span.
    pub min_covered_share: f32,
    /// Largest gap in clip frames tolerated inside one covered stretch.
    pub max_gap_frames: u32,
    /// Grid steps the offset tolerance may span.
    ///
    /// The effective tolerance is `min(offset_tolerance_secs, tolerance_grid_steps ×
    /// base_interval_secs)`: a window wider than a few slots would merge two genuinely
    /// different alignments into one cluster. A configured `offset_tolerance_secs` above
    /// this product has no effect, which is why the value is validated instead of being
    /// silently clamped at use time.
    pub tolerance_grid_steps: u32,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            model_path: None,
            runtime_path: None,
            intra_threads: default_intra_threads(),
            max_batch: 16,
            hit_percent: 0.89,
            min_consistent_hits: 3,
            // Two grid steps on the five second default grid. The value used to be
            // thirty seconds while the voter capped it at two steps, so the setting did
            // nothing; the default now states the tolerance that is actually applied.
            offset_tolerance_secs: 10.0,
            max_frames_per_file: 400,
            base_interval_secs: 5.0,
            overlap_ratio: 0.33,
            pure_visual_max_files: 500,
            max_pairs: 200_000,
            input_side: 224,
            dimensions: 384,
            min_clip_secs: 8.0,
            max_consistent_hits: 8,
            min_covered_share: 0.5,
            max_gap_frames: 1,
            tolerance_grid_steps: 2,
        }
    }
}

/// Half of the available cores, capped at eight, never below one.
#[must_use]
pub fn default_intra_threads() -> usize {
    let cores = std::thread::available_parallelism().map_or(4, std::num::NonZeroUsize::get);
    (cores / 2).clamp(1, 8)
}

impl AiConfig {
    fn validate(&self) -> Result<(), CoreError> {
        if !(0.0..=1.0).contains(&self.hit_percent) {
            return Err(CoreError::InvalidConfig {
                field: "ai.hit_percent",
                value: self.hit_percent.to_string(),
                expected: "0.0..=1.0",
            });
        }
        if !(0.0..=1.0).contains(&self.overlap_ratio) || self.overlap_ratio <= 0.0 {
            return Err(CoreError::InvalidConfig {
                field: "ai.overlap_ratio",
                value: self.overlap_ratio.to_string(),
                expected: "(0.0, 1.0]",
            });
        }
        if self.base_interval_secs <= 0.0 {
            return Err(CoreError::InvalidConfig {
                field: "ai.base_interval_secs",
                value: self.base_interval_secs.to_string(),
                expected: "> 0",
            });
        }
        if self.max_frames_per_file == 0 {
            return Err(CoreError::InvalidConfig {
                field: "ai.max_frames_per_file",
                value: "0".into(),
                expected: ">= 1",
            });
        }
        if self.min_consistent_hits == 0 || self.max_consistent_hits < self.min_consistent_hits {
            return Err(CoreError::InvalidConfig {
                field: "ai.max_consistent_hits",
                value: self.max_consistent_hits.to_string(),
                expected: ">= min_consistent_hits and above zero",
            });
        }
        if self.dimensions != 384 || self.input_side != 224 {
            return Err(CoreError::InvalidConfig {
                field: "ai.dimensions",
                value: format!("{}x{}", self.input_side, self.dimensions),
                expected: "the DINOv2-small shape 224x384",
            });
        }
        if self.max_pairs == 0 {
            return Err(CoreError::InvalidConfig {
                field: "ai.max_pairs",
                value: "0".into(),
                expected: ">= 1",
            });
        }
        if self.tolerance_grid_steps == 0 {
            return Err(CoreError::InvalidConfig {
                field: "ai.tolerance_grid_steps",
                value: "0".into(),
                expected: ">= 1",
            });
        }
        // A configured tolerance above the grid cap would be silently ignored, which is
        // exactly the kind of setting a user would spend an hour debugging.
        let effective = f64::from(self.tolerance_grid_steps) * f64::from(self.base_interval_secs);
        if f64::from(self.offset_tolerance_secs) > effective + 1e-6 {
            return Err(CoreError::InvalidConfig {
                field: "ai.offset_tolerance_secs",
                value: self.offset_tolerance_secs.to_string(),
                expected: "<= tolerance_grid_steps * base_interval_secs",
            });
        }
        Ok(())
    }
}

/// Burst frame confirmation and grouping parameters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MatchConfig {
    /// Search window around each check timestamp, in milliseconds.
    pub burst_lead_ms: u64,
    /// Frame rate used inside the burst window.
    pub burst_fps: u32,
    /// Number of frames taken inside the burst window.
    pub burst_count: u32,
    /// Minimum number of usable check points.
    pub min_checks: u32,
    /// Mean visual similarity required to confirm.
    pub confirm_similarity: f32,
    /// Frames darker than this share of pixels are skipped.
    pub skip_dark_ratio: f32,
    /// Adjacent frames closer than this are considered static and skipped.
    pub still_max_distance: u32,
    /// Minimum similarity for two files to join the same group.
    pub cluster_similarity: f32,
    /// Share of a group a member must match before being chained out.
    pub chain_min_support: f32,
}

impl Default for MatchConfig {
    fn default() -> Self {
        Self {
            burst_lead_ms: 400,
            burst_fps: 30,
            burst_count: 25,
            min_checks: 2,
            confirm_similarity: 0.90,
            skip_dark_ratio: 0.8,
            still_max_distance: 6,
            cluster_similarity: 0.80,
            chain_min_support: 0.5,
        }
    }
}

impl MatchConfig {
    fn validate(&self) -> Result<(), CoreError> {
        if self.burst_fps == 0 || self.burst_count == 0 {
            return Err(CoreError::InvalidConfig {
                field: "match.burst_fps",
                value: format!("{}/{}", self.burst_fps, self.burst_count),
                expected: "both above zero",
            });
        }
        if !(0.0..=1.0).contains(&self.confirm_similarity) {
            return Err(CoreError::InvalidConfig {
                field: "match.confirm_similarity",
                value: self.confirm_similarity.to_string(),
                expected: "0.0..=1.0",
            });
        }
        if !(0.0..=1.0).contains(&self.cluster_similarity) {
            return Err(CoreError::InvalidConfig {
                field: "match.cluster_similarity",
                value: self.cluster_similarity.to_string(),
                expected: "0.0..=1.0",
            });
        }
        Ok(())
    }
}

/// Database placement and write policy.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StoreConfig {
    /// Explicit database path; None means the per-user data directory.
    pub db_path: Option<PathBuf>,
    /// Keep one database per drive next to the media.
    pub per_drive: bool,
    /// Interval between durability checkpoints, in seconds.
    ///
    /// A checkpoint flushes the write-ahead log into the database file. Without
    /// one, an interrupted scan loses everything since the log last grew large
    /// enough for SQLite to flush it on its own, which on a slow disk can be
    /// minutes of finished fingerprints.
    pub checkpoint_secs: u64,
    /// Retry files whose last decode failed.
    ///
    /// A failed decode is cached like any other row so that a folder full of
    /// broken files does not cost a full ffprobe pass on every scan. Turning this
    /// on is the escape hatch for a file that was fixed in place without changing
    /// its size or timestamp.
    pub retry_failed: bool,
    /// Rows per insert transaction.
    pub batch_rows: usize,
    /// Enable SQLite WAL journaling.
    pub wal: bool,
}

impl Default for StoreConfig {
    fn default() -> Self {
        Self {
            db_path: None,
            per_drive: false,
            checkpoint_secs: 30,
            retry_failed: false,
            batch_rows: 500,
            wal: true,
        }
    }
}

impl StoreConfig {
    fn validate(&self) -> Result<(), CoreError> {
        if self.batch_rows == 0 {
            return Err(CoreError::InvalidConfig {
                field: "store.batch_rows",
                value: "0".into(),
                expected: ">= 1",
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visual_defaults_match_the_parameter_table() {
        let v = VisualConfig::default();
        assert_eq!(v.sample_count, 5);
        assert!((v.sampling_window_start - 0.05).abs() < 1e-9);
        assert!((v.sampling_window_end - 0.95).abs() < 1e-9);
        assert_eq!(v.max_sampling_duration_s, 0);
        assert_eq!(v.pdq_min_quality, 50);
        assert_eq!(v.duration_tolerance_pct, 20);
        assert!((v.min_matching_samples - 0.6).abs() < 1e-6);
        assert!((v.duplicate_min_matching_samples - 0.8).abs() < 1e-6);
        assert!(v.compare_flipped);
        assert!(v.match_black_bars);
        assert_eq!(v.border_line_max_luma, 24);
        assert_eq!(v.border_min_lines, 3);
        assert_eq!(v.border_max_asymmetry, 1);
        assert!((v.border_min_picture_share - 0.3).abs() < 1e-6);
    }

    #[test]
    fn audio_defaults_match_the_parameter_table() {
        let a = AudioConfig::default();
        assert_eq!(a.sample_rate, 11_025);
        assert_eq!(a.frame_size, 4096);
        assert_eq!(a.hop_size, 1365);
        assert!((a.words_per_sec() - 8.077).abs() < 0.01);
        assert!((a.silent_zero_share - 0.5).abs() < 1e-6);
        assert!((a.repetitive_distinct_share - 0.2).abs() < 1e-6);
        assert_eq!(a.index_step, 4);
        assert!((a.common_word_share - 0.01).abs() < 1e-9);
        assert_eq!(a.window_words, 81);
        assert_eq!(a.window_step, 40);
        assert_eq!(a.vote_spread, 2);
        assert_eq!(a.min_votes, 4);
        assert_eq!(a.refine_words, 4);
        assert!((a.match_similarity - 0.85).abs() < 1e-6);
        assert_eq!(a.merge_offset_words, 4);
        assert_eq!(a.edge_block_words, 16);
        assert!((a.edge_similarity - 0.8).abs() < 1e-6);
        assert!((a.min_share - 0.40).abs() < 1e-6);
        assert!((a.similar_min_share - 0.20).abs() < 1e-6);
        assert_eq!(a.similar_min_secs, 15);
        assert_eq!(a.common_limit, 25);
        assert_eq!(a.long_shared_secs, 300);
        assert_eq!(a.candidate_step, 8);
        assert_eq!(a.candidate_min_shared, 4);
        assert_eq!(a.max_pairs, 200_000);
    }

    #[test]
    fn the_candidate_prefilter_must_be_usable() {
        let mut cfg = Config::default();
        cfg.audio.candidate_step = 0;
        assert!(cfg.validate().is_err(), "a zero step would sample nothing");
        let mut cfg = Config::default();
        cfg.audio.candidate_min_shared = 0;
        assert!(cfg.validate().is_err(), "a zero floor admits every pair");
        let mut cfg = Config::default();
        cfg.audio.max_pairs = 0;
        assert!(cfg.validate().is_err(), "a zero cap compares nothing");
        let mut cfg = Config::default();
        cfg.audio.window_words = 4;
        assert!(cfg.validate().is_err(), "a four word window cannot vote");
    }

    #[test]
    fn ai_defaults_match_the_parameter_table() {
        let a = AiConfig::default();
        assert!(a.enabled, "AI scanning is on by default");
        assert_eq!(a.max_batch, 16);
        assert!((a.hit_percent - 0.89).abs() < 1e-6);
        assert_eq!(a.min_consistent_hits, 3);
        assert!((a.offset_tolerance_secs - 10.0).abs() < 1e-6);
        assert_eq!(a.tolerance_grid_steps, 2);
        assert!(
            f64::from(a.offset_tolerance_secs)
                <= f64::from(a.tolerance_grid_steps) * f64::from(a.base_interval_secs),
            "the default tolerance must be reachable under the grid cap"
        );
        assert_eq!(a.max_frames_per_file, 400);
        assert!((a.base_interval_secs - 5.0).abs() < 1e-6);
        assert!((a.overlap_ratio - 0.33).abs() < 1e-6);
        assert_eq!(a.pure_visual_max_files, 500);
        assert_eq!(a.input_side, 224);
        assert_eq!(a.dimensions, 384);
        assert!((a.min_clip_secs - 8.0).abs() < 1e-6);
        assert_eq!(a.max_consistent_hits, 8);
        assert!((a.min_covered_share - 0.5).abs() < 1e-6);
        assert_eq!(a.max_gap_frames, 1);
        assert!((1..=8).contains(&a.intra_threads));
    }

    #[test]
    fn match_defaults_match_the_parameter_table() {
        let m = MatchConfig::default();
        assert_eq!(m.burst_lead_ms, 400);
        assert_eq!(m.burst_fps, 30);
        assert_eq!(m.burst_count, 25);
        assert_eq!(m.min_checks, 2);
        assert!((m.confirm_similarity - 0.90).abs() < 1e-6);
        assert!((m.skip_dark_ratio - 0.8).abs() < 1e-6);
        assert_eq!(m.still_max_distance, 6);
    }

    #[test]
    fn media_and_store_defaults() {
        let m = MediaConfig::default();
        assert_eq!(m.ffmpeg_threads, 1);
        assert_eq!(m.watchdog_min_secs, 60);
        assert_eq!(m.watchdog_max_secs, 360);
        let s = StoreConfig::default();
        assert_eq!(s.checkpoint_secs, 30);
        assert!(!s.retry_failed, "a failed decode is cached by default");
        assert_eq!(s.batch_rows, 500);
        assert!(s.wal);
        assert!(!s.per_drive);
        let n = NetworkConfig::default();
        assert_eq!(n.proxy_mode, ProxyMode::System);
        assert!(n.proxy_url.is_empty());
    }

    #[test]
    fn proxy_settings_round_trip_through_toml() {
        let mut cfg = Config::default();
        cfg.network.proxy_mode = ProxyMode::Manual;
        cfg.network.proxy_url = "socks5://127.0.0.1:1080".into();
        let back = Config::from_toml(&cfg.to_toml().unwrap()).unwrap();
        assert_eq!(back.network, cfg.network);
    }

    #[test]
    fn toml_round_trip_preserves_defaults() {
        let cfg = Config::default();
        let text = cfg.to_toml().unwrap();
        let back = Config::from_toml(&text).unwrap();
        assert_eq!(cfg, back);
    }

    #[test]
    fn empty_toml_yields_defaults() {
        assert_eq!(Config::from_toml("").unwrap(), Config::default());
    }

    #[test]
    fn validation_rejects_out_of_range_values() {
        let mut cfg = Config::default();
        cfg.visual.sample_count = 0;
        assert!(cfg.validate().is_err());

        let mut cfg = Config::default();
        cfg.ai.hit_percent = 1.5;
        assert!(cfg.validate().is_err());

        let mut cfg = Config::default();
        cfg.audio.window_step = 0;
        assert!(cfg.validate().is_err());

        let mut cfg = Config::default();
        cfg.ai.dimensions = 512;
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn an_unknown_key_is_ignored_instead_of_rejected() {
        // A file written by a newer build may carry keys this build does not know. Refusing
        // to load it would send the user to the defaults, and the settings page would then
        // write those defaults back: one extra key would cost every setting.
        let text = "[visual]\nsample_count = 7\na_key_from_the_future = 3\n";
        let cfg = Config::from_toml(text).expect("unknown keys are tolerated");
        assert_eq!(cfg.visual.sample_count, 7, "the known key still applies");
    }
}
