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
    fingerprint_key_with_ai_byte(cfg, ffmpeg_version, false)
}

/// Legacy base-key variant written before AI enablement was decoupled from the
/// fingerprint key: rows scanned with AI on stored the configuration byte true.
/// Read compatibility only: when such a row matches, callers normalize its key to
/// [fingerprint_key] and decide AI backfill from the dense timeline instead.
#[must_use]
pub fn fingerprint_key_legacy_ai_enabled(cfg: &Config, ffmpeg_version: &str) -> String {
    fingerprint_key_with_ai_byte(cfg, ffmpeg_version, true)
}

fn fingerprint_key_with_ai_byte(
    cfg: &Config,
    ffmpeg_version: &str,
    ai_enabled_byte: bool,
) -> String {
    let mut hasher = blake3::Hasher::new();
    // v2: chroma whitening moved from a causal running average to a centred
    // local average, so every stored word stream is stale.
    hasher.update(b"clipsieve-fingerprint-v2");
    hasher.update(ffmpeg_version.as_bytes());
    hash_visual(&mut hasher, &cfg.visual);
    hash_audio(&mut hasher, &cfg.audio);
    hash_ai(&mut hasher, &cfg.ai, ai_enabled_byte);
    hasher.finalize().to_hex().to_string()
}

/// Builds a stable short hash over the comparison configuration.
#[must_use]
pub fn settings_key(cfg: &Config) -> String {
    let mut hasher = blake3::Hasher::new();
    // v2: every threshold the comparison reads is now part of the key. Version one
    // covered roughly a third of them, so editing the audio window, the vote spread or
    // the embedding quorum left the stored pairs in place and they were presented as
    // results of the new configuration.
    // v3: audio edge walks bridge brief low-agreement blocks, refined overlaps are
    // merged again, and pairs now carry separate clip-side intervals for every
    // matched stretch instead of a single global offset.
    // v4: full duplicates require both-side coverage and stricter visual evidence;
    // partial overlaps below min_share are kept as Similar review candidates, so the
    // visual comparison thresholds and the new similarity floor belong to the key.
    // v5: geometric visual views (rotation/centered square), confirmation evidence
    // for audio/AI-backed pairs, and rejection of weak audio/AI-only Similar pairs
    // that fail visual confirmation.
    hasher.update(b"clipsieve-settings-v5");
    hash_match(&mut hasher, &cfg.match_cfg);
    hash_visual_match(&mut hasher, &cfg.visual);
    hash_audio_match(&mut hasher, &cfg.audio);
    hash_ai_match(&mut hasher, &cfg.ai);
    hasher.finalize().to_hex().to_string()
}

fn hash_match(hasher: &mut blake3::Hasher, cfg: &cs_core::MatchConfig) {
    hasher.update(&[u8::try_from(cfg.burst_fps.min(255)).unwrap_or(255)]);
    hasher.update(&cfg.burst_count.to_le_bytes());
    hasher.update(&cfg.burst_lead_ms.to_le_bytes());
    hasher.update(&cfg.min_checks.to_le_bytes());
    hasher.update(&cfg.confirm_similarity.to_bits().to_le_bytes());
    hasher.update(&cfg.skip_dark_ratio.to_bits().to_le_bytes());
    hasher.update(&cfg.still_max_distance.to_le_bytes());
    hasher.update(&cfg.cluster_similarity.to_bits().to_le_bytes());
    hasher.update(&cfg.chain_min_support.to_bits().to_le_bytes());
}

fn hash_visual_match(hasher: &mut blake3::Hasher, cfg: &VisualConfig) {
    hasher.update(&cfg.duration_tolerance_pct.to_le_bytes());
    hasher.update(&[cfg.pdq_min_quality]);
    hasher.update(&cfg.min_matching_samples.to_bits().to_le_bytes());
    hasher.update(&cfg.duplicate_min_matching_samples.to_bits().to_le_bytes());
    hasher.update(&[
        u8::from(cfg.compare_flipped),
        u8::from(cfg.match_black_bars),
    ]);
}

fn hash_audio_match(hasher: &mut blake3::Hasher, cfg: &AudioConfig) {
    // The fingerprint parameters are already in the fingerprint key; what belongs here
    // is everything the matcher itself interprets.
    hasher.update(&cfg.index_step.to_le_bytes());
    hasher.update(&cfg.common_word_share.to_bits().to_le_bytes());
    hasher.update(&cfg.window_words.to_le_bytes());
    hasher.update(&cfg.window_step.to_le_bytes());
    hasher.update(&cfg.vote_spread.to_le_bytes());
    hasher.update(&cfg.min_votes.to_le_bytes());
    hasher.update(&cfg.refine_words.to_le_bytes());
    hasher.update(&cfg.match_similarity.to_bits().to_le_bytes());
    hasher.update(&cfg.merge_offset_words.to_le_bytes());
    hasher.update(&cfg.edge_block_words.to_le_bytes());
    hasher.update(&cfg.edge_similarity.to_bits().to_le_bytes());
    hasher.update(&cfg.min_share.to_bits().to_le_bytes());
    hasher.update(&cfg.similar_min_share.to_bits().to_le_bytes());
    hasher.update(&cfg.similar_min_secs.to_le_bytes());
    hasher.update(&cfg.common_limit.to_le_bytes());
    hasher.update(&cfg.long_shared_secs.to_le_bytes());
    hasher.update(&cfg.candidate_step.to_le_bytes());
    hasher.update(&cfg.candidate_min_shared.to_le_bytes());
    hasher.update(&cfg.max_pairs.to_le_bytes());
}

fn hash_ai_match(hasher: &mut blake3::Hasher, cfg: &AiConfig) {
    hasher.update(&cfg.hit_percent.to_bits().to_le_bytes());
    hasher.update(&cfg.min_consistent_hits.to_le_bytes());
    hasher.update(&cfg.max_consistent_hits.to_le_bytes());
    hasher.update(&cfg.offset_tolerance_secs.to_bits().to_le_bytes());
    hasher.update(&cfg.tolerance_grid_steps.to_le_bytes());
    hasher.update(&cfg.overlap_ratio.to_bits().to_le_bytes());
    hasher.update(&cfg.min_covered_share.to_bits().to_le_bytes());
    hasher.update(&cfg.max_gap_frames.to_le_bytes());
    hasher.update(&cfg.min_clip_secs.to_bits().to_le_bytes());
    hasher.update(&cfg.base_interval_secs.to_bits().to_le_bytes());
    hasher.update(&cfg.max_frames_per_file.to_le_bytes());
    hasher.update(&cfg.max_pairs.to_le_bytes());
    hasher.update(&[u8::from(cfg.enabled)]);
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

fn hash_ai(hasher: &mut blake3::Hasher, cfg: &AiConfig, enabled_byte: bool) {
    // AI availability is tracked by the presence of a dense timeline, not by the
    // fingerprint key. The canonical key keeps writing the old "disabled" byte so
    // rows fingerprinted before this change with AI off remain valid base
    // fingerprints; enabling AI later can then backfill only dense embeddings
    // instead of re-decoding every file's visual and audio streams. Comparisons
    // still treat ai.enabled as a setting (hash_ai_match), so pairs are recomputed
    // when the switch changes.
    hasher.update(&[u8::from(enabled_byte)]);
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
    fn every_comparison_threshold_changes_the_settings_key() {
        // Version one hashed a third of the values the comparison reads, so editing the
        // audio window or the embedding quorum left the stored pairs untouched. Each
        // case below must produce a different key.
        macro_rules! key_after {
            ($name:expr, $edit:expr) => {{
                let base = Config::default();
                let baseline = settings_key(&base);
                let mut cfg = Config::default();
                #[allow(clippy::redundant_closure_call)]
                ($edit)(&mut cfg);
                assert_ne!(
                    settings_key(&cfg),
                    baseline,
                    "{} must invalidate stored pairs",
                    $name
                );
            }};
        }
        key_after!("audio.window_words", |c: &mut Config| c
            .audio
            .window_words =
            61);
        key_after!("audio.window_step", |c: &mut Config| c.audio.window_step =
            20);
        key_after!("audio.vote_spread", |c: &mut Config| c.audio.vote_spread =
            3);
        key_after!("audio.refine_words", |c: &mut Config| c
            .audio
            .refine_words = 6);
        key_after!("audio.edge_similarity", |c: &mut Config| c
            .audio
            .edge_similarity =
            0.7);
        key_after!("audio.merge_offset_words", |c: &mut Config| c
            .audio
            .merge_offset_words =
            8);
        key_after!("audio.index_step", |c: &mut Config| c.audio.index_step = 2);
        key_after!("audio.edge_block_words", |c: &mut Config| c
            .audio
            .edge_block_words =
            8);
        key_after!("audio.similar_min_share", |c: &mut Config| c
            .audio
            .similar_min_share =
            0.15);
        key_after!("audio.similar_min_secs", |c: &mut Config| c
            .audio
            .similar_min_secs =
            20);
        key_after!("visual.duration_tolerance_pct", |c: &mut Config| c
            .visual
            .duration_tolerance_pct =
            10);
        key_after!("visual.duplicate_min_matching_samples", |c: &mut Config| {
            c.visual.duplicate_min_matching_samples = 0.9;
        });
        key_after!("visual.min_matching_samples", |c: &mut Config| c
            .visual
            .min_matching_samples =
            0.5);
        key_after!("match.still_max_distance", |c: &mut Config| c
            .match_cfg
            .still_max_distance =
            9);
        key_after!("match.skip_dark_ratio", |c: &mut Config| c
            .match_cfg
            .skip_dark_ratio =
            0.6);
        key_after!("ai.offset_tolerance_secs", |c: &mut Config| c
            .ai
            .offset_tolerance_secs =
            5.0);
        key_after!("ai.min_covered_share", |c: &mut Config| c
            .ai
            .min_covered_share =
            0.7);
        key_after!("ai.max_gap_frames", |c: &mut Config| c.ai.max_gap_frames =
            2);
        key_after!("ai.enabled", |c: &mut Config| c.ai.enabled = !c.ai.enabled);
    }

    #[test]
    fn enabling_ai_keeps_base_fingerprints_but_invalidates_comparison_results() {
        let mut off = Config::default();
        off.ai.enabled = false;
        let mut on = off.clone();
        on.ai.enabled = true;
        assert_eq!(
            fingerprint_key(&off, V6),
            fingerprint_key(&on, V6),
            "turning AI on/off must not throw away visual/audio fingerprints; dense presence decides backfill"
        );
        assert_ne!(
            settings_key(&off),
            settings_key(&on),
            "comparison semantics still differ with AI enabled"
        );
        assert_ne!(
            fingerprint_key_legacy_ai_enabled(&on, V6),
            fingerprint_key(&on, V6),
            "legacy AI-on rows are recognisable so they can be normalized once"
        );
        assert_ne!(
            fingerprint_key_legacy_ai_enabled(&off, V6),
            fingerprint_key(&off, V6),
            "the legacy enabled byte must not collide with the canonical key"
        );
    }

    #[test]
    fn combined_key_carries_both_halves() {
        let cfg = Config::default();
        let combined = combined_key(&cfg, V6);
        assert!(combined.contains(&fingerprint_key(&cfg, V6)));
        assert!(combined.contains(&settings_key(&cfg)));
    }
}
