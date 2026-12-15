//! Command implementations.
//!
//! The CLI is a thin shell over cs-pipeline: it parses arguments, drives the run
//! and prints what came back. The whole-library scan and compare live in
//! cs-pipeline's run module so that the desktop front end runs exactly the same
//! code instead of a second copy of it.

use std::path::{Path, PathBuf};

use anyhow::Result;
use cs_core::{CancelToken, Config, PauseToken};
use cs_media::MediaTools;
use cs_pipeline::{run, RunEvent, ScanReport, ScanRequest};
use tracing::warn;

/// Prints the container metadata of every path given.
pub fn probe(paths: &[PathBuf], cfg: &Config) -> Result<()> {
    let tools = MediaTools::discover(&cfg.media)?;
    for path in paths {
        match tools.probe(path) {
            Ok(info) => {
                println!(
                    "{}\t{}x{}\t{}\t{}\t{:.3} fps\t{}",
                    path.display(),
                    info.width,
                    info.height,
                    cs_core::time::fmt_ms(cs_core::time::to_ms(info.duration)),
                    info.codec,
                    info.fps.unwrap_or(0.0),
                    if info.has_audio { "audio" } else { "no-audio" },
                );
            }
            Err(e) => eprintln!("{}\tERROR: {e}", path.display()),
        }
    }
    Ok(())
}

/// Walks the folders, fingerprints every file and stores the result.
pub fn scan(roots: &[PathBuf], cfg: &Config) -> Result<()> {
    let (tx, rx) = crossbeam_channel::bounded(4096);
    let request = ScanRequest {
        roots: roots.to_vec(),
        excludes: Vec::new(),
        cfg: cfg.clone(),
    };
    let cancel = CancelToken::new();
    let pause = PauseToken::new();
    install_interrupt(cancel.clone());
    let worker = std::thread::spawn(move || {
        let result = run::run_scan(&request, &tx, &cancel, &pause);
        drop(tx);
        result
    });
    // Progress now arrives many times per file (fractions), so the terminal line is
    // only redrawn when the displayed text changes; a run of identical "0/9" lines
    // buried the summary.
    let mut last_line = String::new();
    for event in rx {
        match event {
            RunEvent::WalkDone {
                found,
                cached,
                unreadable,
                groups,
                workers,
            } => println!(
                "found {found} candidate files ({cached} cached, {unreadable} unreadable entries), {groups} drive groups, {workers} workers"
            ),
            RunEvent::Progress {
                done,
                total,
                partial,
                ..
            } if total > 0 => {
                let ratio = (done as f32 + partial.max(0.0)) / total as f32;
                let line = format!(
                    "[{done}/{total} files · {:.0}%]",
                    (ratio.clamp(0.0, 1.0) * 100.0).floor()
                );
                if line != last_line {
                    print!("\r{line}");
                    let _ = std::io::Write::flush(&mut std::io::stdout());
                    last_line = line;
                }
            }
            RunEvent::FileFailed { path, error } => {
                warn!(path = %path.display(), error = %error, "scan failed");
            }
            _ => {}
        }
    }
    println!();
    let report = worker
        .join()
        .map_err(|_| anyhow::anyhow!("scan worker panicked"))??;
    print_scan(&report);
    Ok(())
}

/// Makes Ctrl-C stop the run instead of killing the process mid transaction.
///
/// A hard termination leaves the write-ahead log with the last files unflushed and no
/// checkpoint, which is exactly what the cooperative cancellation path exists to avoid.
/// The handler is installed once per process; a second call is a no-op because the first
/// token already covers the run that is starting.
fn install_interrupt(token: CancelToken) {
    static INSTALLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if INSTALLED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let _ = ctrlc::set_handler(move || {
        token.cancel();
    });
}

fn print_scan(report: &ScanReport) {
    println!(
        "scanned {} files, reused {} cached, {} failed, {:.1}s",
        report.scanned,
        report.cached,
        report.failed,
        report.elapsed.as_secs_f32()
    );
}

/// Loads stored fingerprints, compares them and writes pairs and groups.
pub fn compare_all(cfg: &Config) -> Result<()> {
    let (tx, rx) = crossbeam_channel::bounded(4096);
    let cfg = cfg.clone();
    let cancel = CancelToken::new();
    install_interrupt(cancel.clone());
    let worker = std::thread::spawn(move || {
        let result = run::run_compare(&cfg, &tx, &cancel);
        drop(tx);
        result
    });
    for event in rx {
        if let RunEvent::FileFailed { path, error } = event {
            warn!(path = %path.display(), error = %error, "compare failed");
        }
    }
    let report = worker
        .join()
        .map_err(|_| anyhow::anyhow!("compare worker panicked"))??;
    println!(
        "{} files, {} pairs, {} groups, {} reclaimable, {:.1}s",
        report.files,
        report.pairs,
        report.groups,
        cs_pipeline::report::human_bytes(report.reclaimable_bytes),
        report.elapsed.as_secs_f32()
    );
    Ok(())
}

/// Prints the stored report, optionally writing it to a file.
pub fn report(cfg: &Config, out_path: Option<&Path>, json: bool) -> Result<()> {
    match out_path {
        Some(path) => {
            let document = run::export_report(cfg, path)?;
            println!(
                "wrote {} ({} pairs, {} groups)",
                path.display(),
                document.pairs.len(),
                document.groups.len()
            );
        }
        None if json => {
            let document = run::stored_report(cfg)?;
            println!("{}", serde_json::to_string_pretty(&document)?);
        }
        None => {
            let document = run::stored_report(cfg)?;
            print!("{}", render_text(&document));
        }
    }
    Ok(())
}

fn render_text(report: &cs_pipeline::report::Report) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "{} files, {} pairs, {} groups, {} reclaimable\n\n",
        report.files,
        report.pairs.len(),
        report.groups.len(),
        cs_pipeline::report::human_bytes(report.reclaimable_bytes)
    ));
    for g in &report.groups {
        out.push_str(&format!("group {} [{}]\n", g.group_id, g.kind));
        for m in &g.members {
            let dur = cs_core::time::fmt_ms(m.duration_ms);
            let off = m
                .offset_ms
                .map(|o| format!(" @{}", cs_core::time::fmt_ms(o)))
                .unwrap_or_default();
            out.push_str(&format!(
                "  {:<6} {}  {}{}  {}\n",
                m.role,
                dur,
                m.path,
                off,
                cs_pipeline::report::human_bytes(m.size)
            ));
        }
        out.push('\n');
    }
    out
}
