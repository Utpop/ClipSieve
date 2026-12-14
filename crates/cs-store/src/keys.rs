//! Cache invalidation keys.
//!
//! Two keys decide when cached work becomes stale. The fingerprint key covers
//! everything that influences a hash or a word stream, so a change forces a
//! recomputation of the fingerprints themselves. The settings key covers the
//! comparison semantics, so a change only discards stored pairs.
//!
//! The ffmpeg version belongs in the fingerprint key: the same file decoded by a
//! different ffmpeg build yields different frames, and silently mixing the two
//! produces similarity scores that look like a regression in the algorithm.

use cs_core::{AiConfig, AudioConfig, Config, VisualConfig};

/// Builds a stable short hash over the fingerprint-relevant configuration.
#[must_use]
pub fn fingerprint_key(cfg: &Config, ffmpeg_version: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    // v2: chroma whitening moved from a causal running average to a centred
    // local average, so every stored word stream is stale.
    hasher.update(b"clipsieve-fingerprint-v2");
    hasher.update(ffmpeg_version.as_bytes());
    hash_visual(&mut hasher, &cfg.visual);
    hash_audio(&mut hasher, &cfg.audio);
    hash_ai(&mut hasher, &cfg.ai);
    hasher.finalize().to_hex().to_string()
}

/// Builds a stable short hash over the comparison configuration.
#[must_use]
pub fn settings_key(cfg: &Config) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"clipsieve-settings-v1");
    hasher.update(&[cfg.match_cfg.burst_fps as u8]);
    hasher.update(&cfg.match_cfg.burst_count.to_le_bytes());
    hasher.update(&cfg.match_cfg.burst_lead_ms.to_le_bytes());
    hasher.update(&cfg.match_cfg.min_checks.to_le_bytes());
    hasher.update(&cfg.match_cfg.confirm_similarity.to_bits().to_le_bytes());
    hasher.update(&cfg.match_cfg.cluster_similarity.to_bits().to_le_bytes());
    hasher.update(&cfg.match_cfg.chain_min_support.to_bits().to_le_bytes());
    hasher.update(&cfg.audio.min_share.to_bits().to_le_bytes());
    hasher.update(&cfg.audio.min_votes.to_le_bytes());
    hasher.update(&cfg.audio.match_similarity.to_bits().to_le_bytes());
    hasher.update(&cfg.ai.hit_percent.to_bits().to_le_bytes());
    hasher.update(&cfg.ai.overlap_ratio.to_bits().to_le_bytes());
    hasher.update(&cfg.ai.base_interval_secs.to_bits().to_le_bytes());
    hasher.finalize().to_hex().to_string()
}

fn hash_visual(hasher: &mut blake3::Hasher, cfg: &VisualConfig) {
    hasher.update(&[cfg.sample_count as u8]);
    hasher.update(&cfg.sampling_window_start.to_bits().to_le_bytes());
    hasher.update(&cfg.sampling_window_end.to_bits().to_le_bytes());
    hasher.update(&cfg.max_sampling_duration_s.to_le_bytes());
    hasher.update(&[cfg.pdq_min_quality]);
    hasher.update(&[
        u8::from(cfg.compare_flipped),
        u8::from(cfg.match_black_bars),
    ]);
    hasher.update(&[cfg.border_line_max_luma]);
    hasher.update(&cfg.border_min_lines.to_le_bytes());
    hasher.update(&cfg.border_max_asymmetry.to_le_bytes());
    hasher.update(&cfg.border_min_picture_share.to_bits().to_le_bytes());
}

fn hash_audio(hasher: &mut blake3::Hasher, cfg: &AudioConfig) {
    hasher.update(&cfg.sample_rate.to_le_bytes());
    hasher.update(&(cfg.frame_size as u64).to_le_bytes());
    hasher.update(&(cfg.hop_size as u64).to_le_bytes());
    hasher.update(&cfg.silent_zero_share.to_bits().to_le_bytes());
    hasher.update(&cfg.repetitive_distinct_share.to_bits().to_le_bytes());
}

fn hash_ai(hasher: &mut blake3::Hasher, cfg: &AiConfig) {
    hasher.update(&[u8::from(cfg.enabled)]);
    hasher.update(&cfg.input_side.to_le_bytes());
    hasher.update(&cfg.dimensions.to_le_bytes());
    hasher.update(&cfg.hit_percent.to_bits().to_le_bytes());
    hasher.update(&cfg.max_frames_per_file.to_le_bytes());
    hasher.update(&cfg.base_interval_secs.to_bits().to_le_bytes());
}

/// Key used to recognise a stored row that was produced by this configuration.
#[must_use]
pub fn combined_key(cfg: &Config, ffmpeg_version: &str) -> String {
    format!(
        "{}:{}",
        fingerprint_key(cfg, ffmpeg_version),
        settings_key(cfg)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const V6: &str = "6.1.1";
    const V7: &str = "7.0.0";

    #[test]
    fn keys_are_stable_for_equal_configuration() {
        let cfg = Config::default();
        assert_eq!(fingerprint_key(&cfg, V6), fingerprint_key(&cfg, V6));
        assert_eq!(settings_key(&cfg), settings_key(&cfg));
    }

    #[test]
    fn an_ffmpeg_change_invalidates_fingerprints() {
        let cfg = Config::default();
        assert_ne!(
            fingerprint_key(&cfg, V6),
            fingerprint_key(&cfg, V7),
            "the decoder version must be part of the fingerprint key"
        );
    }

    #[test]
    fn a_sampling_change_invalidates_fingerprints() {
        let base = Config::default();
        let mut changed = Config::default();
        changed.visual.sample_count = 9;
        assert_ne!(fingerprint_key(&base, V6), fingerprint_key(&changed, V6));
    }

    #[test]
    fn an_audio_hashing_change_invalidates_fingerprints() {
        let base = Config::default();
        let mut changed = Config::default();
        changed.audio.hop_size = 1024;
        assert_ne!(fingerprint_key(&base, V6), fingerprint_key(&changed, V6));
    }

    #[test]
    fn a_threshold_change_invalidates_settings_only() {
        let base = Config::default();
        let mut changed = Config::default();
        changed.audio.min_share = 0.55;
        assert_eq!(fingerprint_key(&base, V6), fingerprint_key(&changed, V6));
        assert_ne!(settings_key(&base), settings_key(&changed));
    }

    #[test]
    fn combined_key_carries_both_halves() {
        let cfg = Config::default();
        let combined = combined_key(&cfg, V6);
        assert!(combined.contains(&fingerprint_key(&cfg, V6)));
        assert!(combined.contains(&settings_key(&cfg)));
    }
}
