//! Diagnostic: measure chroma word stability across lossy re-encoding.
//!
//! Recall depends on the same audio producing the same words after a re-encode.
//! This example prints the best agreement rate over every relative shift, so an
//! encoder delay shows up as a shift rather than as a low score.

use std::path::PathBuf;

use cs_core::Config;
use cs_fingerprint::ChromaWordStream;

fn fingerprint(path: &PathBuf) -> Vec<u32> {
    let cfg = Config::default();
    let mut stream = ChromaWordStream::new(
        cfg.audio.sample_rate,
        cfg.audio.frame_size,
        cfg.audio.hop_size,
    )
    .expect("stream");
    if path.extension().and_then(|e| e.to_str()) == Some("wav") {
        let bytes = std::fs::read(path).expect("wav readable");
        stream.push(&bytes[44..]);
    } else {
        // Non wav inputs are decoded through ffmpeg so that the probe can read the
        // same files the pipeline reads.
        let out = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(path)
            .args([
                "-map", "0:a:0", "-ac", "1", "-ar", "11025", "-f", "s16le", "pipe:1",
            ])
            .output()
            .expect("ffmpeg runs");
        stream.push(&out.stdout);
    }
    stream.finish()
}

/// Best agreement over every shift of the second sequence.
fn best_agreement(a: &[u32], b: &[u32], window: usize, max_shift: usize) -> (f32, usize) {
    let mut best = (0.0f32, 0usize);
    let limit = max_shift.min(a.len().saturating_sub(window));
    for shift in 0..=limit {
        let n = window.min(b.len()).min(a.len() - shift);
        if n == 0 {
            continue;
        }
        let same = (0..n).filter(|i| a[shift + i] == b[*i]).count();
        let rate = same as f32 / n as f32;
        if rate > best.0 {
            best = (rate, shift);
        }
    }
    best
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("usage: chromaprobe FILE FILE [FILE...]");
        return;
    }
    let words: Vec<Vec<u32>> = args
        .iter()
        .map(|a| fingerprint(&PathBuf::from(a)))
        .collect();
    for (i, w) in words.iter().enumerate() {
        println!("{:<12} {} words", args[i], w.len());
    }
    let base = &words[0];
    for (i, w) in words.iter().enumerate().skip(1) {
        let n = base.len().min(w.len());
        let plain = (0..n).filter(|k| base[*k] == w[*k]).count();
        let plain_rate = if n == 0 { 0.0 } else { plain as f32 / n as f32 };
        let (best, shift) = best_agreement(base, w, n.min(300), 40);
        println!(
            "gen0 vs {:<8} index_aligned={:.3}  best={:.3} at_shift={}",
            args[i], plain_rate, best, shift
        );
    }
}
