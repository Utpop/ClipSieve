//! Diagnostic: dump stored fingerprints and every pairwise score.
//!
//! Not part of the shipped CLI; it exists so that recall problems can be traced
//! to a specific stage instead of guessed at.

use std::collections::HashMap;

use cs_core::types::FileId;
use cs_core::Config;
use cs_pipeline::CompareInput;

fn main() -> anyhow::Result<()> {
    let cfg = Config::default();
    let dirs = cs_store::DataDirs::platform_default();
    let conn = cs_store::open(&dirs.db_path(), cfg.store.wal)?;
    let files = cs_store::list_files(&conn)?;
    println!(
        "{:<22} {:>8} {:>6} {:>7} {:>6} {:>9}",
        "file", "dur_ms", "samp", "words", "dense", "audio"
    );
    let mut inputs: Vec<CompareInput> = Vec::new();
    let mut names: HashMap<FileId, String> = HashMap::new();
    for row in &files {
        let samples = cs_store::get_visual_samples(&conn, row.id)?;
        let audio = cs_store::get_audio(&conn, row.id)?;
        let dense = cs_store::get_dense(&conn, row.id)?;
        let name = row
            .path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        names.insert(row.id, name.clone());
        let (words, wps, usable, state) = match &audio {
            Some(a) => (
                a.words.clone(),
                a.words_per_sec,
                a.state.is_usable(),
                a.state.as_str(),
            ),
            None => (Vec::new(), cfg.audio.words_per_sec(), false, "none"),
        };
        println!(
            "{:<22} {:>8} {:>6} {:>7} {:>6} {:>9}",
            name,
            row.duration_ms.unwrap_or(0),
            samples.len(),
            words.len(),
            dense.len(),
            state
        );
        inputs.push(CompareInput {
            id: row.id,
            path: row.path.clone(),
            duration_ms: row.duration_ms.unwrap_or(0),
            size: row.size,
            fps: row.fps,
            samples,
            words,
            words_per_sec: wps,
            audio_usable: usable,
            dense: std::sync::Arc::new(dense),
            dense_interval_ms: 5000,
            dense_timestamps: None,
            dense_visual: std::sync::Arc::new(Vec::new()),
            dense_visual_timestamps: None,
        });
    }

    println!("\n=== pairwise visual ===");
    for (i, a) in inputs.iter().enumerate() {
        for b in inputs.iter().skip(i + 1) {
            let c = cs_fingerprint::count_matches(
                &a.samples,
                &b.samples,
                cfg.visual.pdq_min_quality,
                24,
                cfg.visual.compare_flipped,
                cfg.visual.match_black_bars,
            );
            if c.usable > 0 {
                println!(
                    "{:<22} vs {:<22} usable={} normal={} flip={} crop={} share={:.2}",
                    names[&a.id],
                    names[&b.id],
                    c.usable,
                    c.normal,
                    c.flipped,
                    c.cropped,
                    c.share()
                );
            }
        }
    }

    println!("\n=== direct match_timelines: noaudio25 vs source ===");
    {
        let na = inputs.iter().find(|f| names[&f.id] == "noaudio25.mp4");
        let src = inputs.iter().find(|f| names[&f.id] == "source.mp4");
        if let (Some(na), Some(src)) = (na, src) {
            let cfg = cs_ai::VoteConfig {
                hit_threshold: cfg.ai.hit_percent,
                min_hits: cfg.ai.min_consistent_hits,
                max_hits: cfg.ai.max_consistent_hits,
                offset_tolerance_ms: (f64::from(cfg.ai.offset_tolerance_secs) * 1000.0) as u64,
                overlap_ratio: cfg.ai.overlap_ratio,
                min_covered_share: cfg.ai.min_covered_share,
                max_gap_frames: cfg.ai.max_gap_frames,
                tolerance_grid_steps: cfg.ai.tolerance_grid_steps,
            };
            println!(
                "src dense={} interval={} | na dense={} interval={}",
                src.dense.len(),
                src.dense_interval_ms,
                na.dense.len(),
                na.dense_interval_ms
            );
            match cs_ai::match_timeline_parts(
                src.dense.as_slice(),
                src.dense_interval_ms,
                na.dense.as_slice(),
                na.dense_interval_ms,
                &cfg,
            ) {
                Some(m) => println!(
                    "MATCH offset={} hits={} sim={:.3} segments={:?}",
                    m.offset_ms, m.hit_count, m.similarity, m.segments
                ),
                None => println!("NO MATCH"),
            }
            println!("  vote cfg: {cfg:?}");
        }
    }

    println!("\n=== dense hit offsets: noaudio25 vs source ===");
    {
        let na = inputs.iter().find(|f| names[&f.id] == "noaudio25.mp4");
        let src = inputs.iter().find(|f| names[&f.id] == "source.mp4");
        if let (Some(na), Some(src)) = (na, src) {
            println!(
                "noaudio dense={} interval={}ms | source dense={} interval={}ms",
                na.dense.len(),
                na.dense_interval_ms,
                src.dense.len(),
                src.dense_interval_ms
            );
            for (ci, cf) in na.dense.iter().enumerate() {
                let Some(cf) = cf else { continue };
                let mut best = (0.0f32, 0usize);
                for (si, sf) in src.dense.iter().enumerate() {
                    let Some(sf) = sf else { continue };
                    let sim = cs_ai::cosine(cf, sf);
                    if sim > best.0 {
                        best = (sim, si);
                    }
                }
                let clip_ts = ci as u64 * na.dense_interval_ms as u64;
                let src_ts = best.1 as u64 * src.dense_interval_ms as u64;
                println!(
                    "  clip_frame {} ts={} ms -> best src_frame {} ts={} ms sim={:.3} offset={} ms",
                    ci,
                    clip_ts,
                    best.1,
                    src_ts,
                    best.0,
                    src_ts as i64 - clip_ts as i64
                );
            }
        }
    }

    println!("\n=== segment boundaries vs truth (source timeline) ===");
    {
        // The truth: clip30 starts at 90 s of the source, clip90 at 100 s.
        for (name, truth_ms) in [("clip30.mp4", 90_000u64), ("clip90.mp4", 100_000u64)] {
            let Some(clip) = inputs.iter().find(|f| names[&f.id] == name) else {
                continue;
            };
            let Some(src) = inputs.iter().find(|f| names[&f.id] == "source.mp4") else {
                continue;
            };
            println!(
                "{name}: truth_offset={truth_ms} ms, clip_words={}",
                clip.words.len()
            );
            // Best agreement position of the clip's first window inside the source.
            let w = 81usize.min(clip.words.len());
            let mut best = (0.0f32, 0usize);
            for shift in 0..src.words.len().saturating_sub(w) {
                let sim = cs_match::bit_similarity(&clip.words[..w], &src.words[shift..shift + w]);
                if sim > best.0 {
                    best = (sim, shift);
                }
            }
            let ms = (best.1 as f64 / 8.077 * 1000.0) as u64;
            println!(
                "  first window best at src_word={} => {} ms (sim {:.3}); truth in words ~{}",
                best.1,
                ms,
                best.0,
                (truth_ms as f64 / 1000.0 * 8.077) as usize
            );
        }
    }

    println!("\n=== stored pairs for clips ===");
    {
        let dirs = cs_store::DataDirs::platform_default();
        let conn = cs_store::open(&dirs.db_path(), false)?;
        let pairs = cs_store::list_pairs(&conn)?;
        for p in &pairs {
            let an = names.get(&p.a).cloned().unwrap_or_default();
            let bn = names.get(&p.b).cloned().unwrap_or_default();
            if an.contains("clip") || bn.contains("clip") {
                println!(
                    "{} vs {} kind={:?} clip={:?} offset={} ms shared={} ms",
                    an,
                    bn,
                    p.kind,
                    p.clip_is,
                    p.offset_ms,
                    p.shared_ms()
                );
                for s in &p.segments {
                    println!(
                        "     segment {}..{} len {}",
                        s.start_ms,
                        s.end_ms,
                        s.len_ms()
                    );
                }
            }
        }
    }

    println!("\n=== best window agreement (81 words) vs source ===");
    if let Some(src) = inputs.iter().find(|f| names[&f.id] == "source.mp4") {
        let window = 81usize;
        for f in &inputs {
            if f.id == src.id || f.words.is_empty() || f.words.len() < window {
                continue;
            }
            let mut best = (0.0f32, 0usize, 0usize);
            for shift in 0..src.words.len().saturating_sub(window) {
                let same = (0..window)
                    .filter(|i| f.words[*i] == src.words[shift + i])
                    .count();
                let rate = same as f32 / window as f32;
                if rate > best.0 {
                    best = (rate, shift, same);
                }
            }
            // Bit level agreement: comparing whole 32 bit words punishes a
            // sub-word misalignment far more harshly than the underlying audio
            // differs, so the graceful measure is how many bits agree.
            let mut best_bits = (0.0f32, 0usize);
            for shift in 0..src.words.len().saturating_sub(window) {
                let mut agree = 0u32;
                for i in 0..window {
                    let x = f.words[i] ^ src.words[shift + i];
                    agree += 32 - x.count_ones();
                }
                let rate = agree as f32 / (32.0 * window as f32);
                if rate > best_bits.0 {
                    best_bits = (rate, shift);
                }
            }
            println!(
                "{:<22} best_window_word_sim={:.3} same={}/{} at={}  best_bit_sim={:.3} at={}",
                names[&f.id], best.0, best.2, window, best.1, best_bits.0, best_bits.1
            );
        }
    }

    println!("\n=== clip vocabulary overlap vs source ===");
    if let Some(src) = inputs.iter().find(|f| names[&f.id] == "source.mp4") {
        let set: std::collections::HashSet<u32> = src.words.iter().copied().collect();
        for f in &inputs {
            if f.id == src.id || f.words.is_empty() {
                continue;
            }
            let in_source = f.words.iter().filter(|w| set.contains(w)).count();
            let distinct = f
                .words
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len();
            let distinct_in = f
                .words
                .iter()
                .filter(|w| set.contains(w))
                .collect::<std::collections::HashSet<_>>()
                .len();
            println!(
                "{:<22} words={:<5} in_source={:<5} ({:.2})  distinct={:<4} distinct_in_source={}",
                names[&f.id],
                f.words.len(),
                in_source,
                in_source as f32 / f.words.len() as f32,
                distinct,
                distinct_in
            );
        }
    }

    println!("\n=== raw word equality vs source ===");
    let src = inputs.iter().find(|f| names[&f.id] == "source.mp4");
    if let Some(src) = src {
        for f in &inputs {
            if f.id == src.id || f.words.is_empty() || src.words.is_empty() {
                continue;
            }
            let mut best = (0.0f32, 0usize);
            for shift in 0..src
                .words
                .len()
                .saturating_sub(f.words.len())
                .max(1)
                .min(4000)
            {
                if shift + 20 > src.words.len() {
                    break;
                }
                let n = 20.min(f.words.len());
                let same = (0..n)
                    .filter(|i| f.words[*i] == src.words[shift + i])
                    .count();
                let rate = same as f32 / n as f32;
                if rate > best.0 {
                    best = (rate, shift);
                }
            }
            println!(
                "{:<22} len={:<5} best_match_rate={:.2} at_src_word={}",
                names[&f.id],
                f.words.len(),
                best.0,
                best.1
            );
        }
    }

    println!("\n=== pairwise audio ===");
    let usable: Vec<&CompareInput> = inputs.iter().filter(|f| f.audio_usable).collect();
    let tracks: Vec<cs_match::Track<'_>> = usable
        .iter()
        .map(|f| cs_match::Track {
            id: f.id,
            words: f.words.as_slice(),
        })
        .collect();
    let found = cs_match::find_shared_audio(&tracks, &cfg.audio);
    if found.is_empty() {
        println!("no audio pairs");
    }
    for m in &found {
        println!(
            "{:<22} vs {:<22} segments={} shared_words={}",
            names[&m.a],
            names[&m.b],
            m.segments.len(),
            m.shared_words
        );
        for s in m.segments.iter().take(3) {
            println!(
                "    a={} b={} len={} sim={:.3}",
                s.start_a, s.start_b, s.len, s.sim
            );
        }
    }
    Ok(())
}
