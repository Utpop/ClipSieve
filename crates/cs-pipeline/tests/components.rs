//! Network tests for the component downloader.
//!
//! Ignored by default: they pull the real archives (a ninety megabyte model, a hundred
//! and twenty megabyte ffmpeg build) and depend on the network. Run with
//!
//! ```text
//! cargo test -p cs-pipeline --test components -- --ignored --nocapture
//! ```
//!
//! Set `CLIPSIEVE_DATA_DIR` to a temporary directory before running so the download
//! does not overwrite an installed copy.

use cs_core::{CancelToken, NetworkConfig};
use cs_pipeline::components::{download, ComponentKind};

#[test]
#[ignore = "downloads the model over the network"]
fn downloads_and_installs_the_model() {
    let mut last = 0u64;
    let paths = download(
        ComponentKind::Model,
        &NetworkConfig::default(),
        &CancelToken::new(),
        |p| {
            last = last.max(p.done);
        },
    )
    .expect("downloading the model must succeed");
    let model = paths.model.expect("a path must be reported");
    assert!(model.is_file(), "{} should exist", model.display());
    assert!(
        last > 1_000_000,
        "progress must have been reported, got {last}"
    );
    let size = std::fs::metadata(&model).unwrap().len();
    assert_eq!(size, paths.bytes, "the file size must match the byte count");
    assert!(size > 50_000_000, "the model is about 88 MB, got {size}");
}

#[test]
#[ignore = "downloads ffmpeg over the network"]
fn downloads_and_installs_ffmpeg() {
    let paths = download(
        ComponentKind::Ffmpeg,
        &NetworkConfig::default(),
        &CancelToken::new(),
        |_| {},
    )
    .expect("downloading ffmpeg must succeed");
    let ffmpeg = paths.ffmpeg.expect("ffmpeg path");
    let ffprobe = paths.ffprobe.expect("ffprobe path");
    assert!(ffmpeg.is_file(), "{} should exist", ffmpeg.display());
    assert!(ffprobe.is_file(), "{} should exist", ffprobe.display());
    let out = std::process::Command::new(&ffmpeg)
        .arg("-version")
        .output()
        .expect("the extracted binary must be executable");
    assert!(out.status.success(), "extracted ffmpeg must run");
}

#[test]
#[ignore = "downloads ONNX Runtime over the network"]
fn downloads_and_installs_onnxruntime() {
    let paths = download(
        ComponentKind::OnnxRuntime,
        &NetworkConfig::default(),
        &CancelToken::new(),
        |_| {},
    )
    .expect("downloading onnxruntime must succeed");
    let dll = paths.onnxruntime.expect("runtime path");
    assert!(dll.is_file(), "{} should exist", dll.display());
    assert!(std::fs::metadata(&dll).unwrap().len() > 1_000_000);
}

#[test]
fn a_cancelled_download_stops_before_touching_the_network() {
    let cancel = CancelToken::new();
    cancel.cancel();
    let err = download(
        ComponentKind::Model,
        &NetworkConfig::default(),
        &cancel,
        |_| {},
    );
    assert!(
        err.is_err(),
        "an already cancelled token must fail immediately"
    );
}
