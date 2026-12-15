//! ffmpeg argument builders.
//!
//! Keeping the argv construction in one place makes the exact filter graphs
//! testable without spawning anything.

use std::path::Path;

/// Which pixel format the caller wants back from ffmpeg.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SampleKind {
    /// 32x32 grayscale, one byte per pixel, 1024 bytes.
    Gray32,
    /// 64x64 grayscale, 4096 bytes.
    Gray64,
    /// 224x224 RGB24, 150528 bytes.
    Rgb224,
}

impl SampleKind {
    /// Expected number of bytes for one frame.
    #[must_use]
    pub const fn frame_bytes(self) -> usize {
        match self {
            Self::Gray32 => 1024,
            Self::Gray64 => 4096,
            Self::Rgb224 => 150_528,
        }
    }

    /// The scale and format filter fragment for this kind.
    #[must_use]
    pub const fn scale_filter(self) -> &'static str {
        match self {
            Self::Gray32 => "scale=32:32:flags=area,format=gray",
            Self::Gray64 => "scale=64:64:flags=area,format=gray",
            Self::Rgb224 => "scale=224:224:flags=bicubic,format=rgb24",
        }
    }

    /// The ffi pix_fmt name used by the rawvideo muxer.
    #[must_use]
    pub const fn pix_fmt(self) -> &'static str {
        match self {
            Self::Gray32 | Self::Gray64 => "gray",
            Self::Rgb224 => "rgb24",
        }
    }
}

fn base(threads: usize) -> Vec<std::ffi::OsString> {
    vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-nostdin".into(),
        "-threads".into(),
        threads.to_string().into(),
    ]
}

/// Formats a millisecond timestamp as decimal seconds for -ss.
#[must_use]
pub fn secs_arg(ms: u64) -> String {
    format!("{}.{:03}", ms / 1000, ms % 1000)
}

/// Builds the argv that extracts exactly one frame at a timestamp.
///
/// The seek is placed before -i so that ffmpeg uses keyframe fast seek; the
/// caller is responsible for frame alignment (see cs-fingerprint snapping).
#[must_use]
pub fn extract_one_args(
    path: &Path,
    ts_ms: u64,
    kind: SampleKind,
    threads: usize,
) -> Vec<std::ffi::OsString> {
    let mut args = base(threads);
    args.push("-ss".into());
    args.push(secs_arg(ts_ms).into());
    args.push("-i".into());
    args.push(path.as_os_str().to_os_string());
    args.push("-vf".into());
    args.push(kind.scale_filter().into());
    args.push("-frames:v".into());
    args.push("1".into());
    args.push("-f".into());
    args.push("rawvideo".into());
    args.push("-pix_fmt".into());
    args.push(kind.pix_fmt().into());
    args.push("pipe:1".into());
    args
}

/// Builds the argv that extracts both analysis frames for every timestamp in one
/// process.
///
/// Scanning a file used to spawn two ffmpeg processes per sample (32x32 and 64x64),
/// ten for the default five samples, each paying process start, probe and keyframe
/// seek. One process with one input per timestamp decodes the same frames into a
/// stacked rawvideo stream: each output row is a 32x32 frame padded on the right and
/// a 64x64 frame beside it, so the caller receives both grids together. The pixels
/// are identical to the separate extractions because the filter graph is the same
/// scale chain, only composed.
#[must_use]
pub fn extract_fused_args(
    path: &Path,
    times_ms: &[u64],
    threads: usize,
) -> Vec<std::ffi::OsString> {
    let base = base(threads);
    let mut args: Vec<std::ffi::OsString> = base;
    if times_ms.is_empty() {
        return args;
    }
    for ms in times_ms {
        args.push("-ss".into());
        args.push(secs_arg(*ms).into());
        args.push("-i".into());
        args.push(path.as_os_str().to_os_string());
    }
    // Every input contributes one row: gray32 padded to 64 wide (so the row is 128
    // bytes) next to a 64x64 gray frame. Rows are stacked vertically, so the output
    // has one 8192-byte block per timestamp at a fixed stride.
    let mut graph = String::new();
    for (i, _) in times_ms.iter().enumerate() {
        let row = format!(
            "[{i}:v]trim=end_frame=1,split=2[a{i}][b{i}];             [a{i}]scale=32:32:flags=area,format=gray,pad=64:64:0:0[p32_{i}];             [b{i}]scale=64:64:flags=area,format=gray[p64_{i}];             [p32_{i}][p64_{i}]hstack[row{i}];"
        );
        graph.push_str(&row);
    }
    for i in 0..times_ms.len() {
        graph.push_str(&format!("[row{i}]"));
    }
    if times_ms.len() > 1 {
        graph.push_str(&format!("vstack=inputs={}[out]", times_ms.len()));
    } else {
        graph.push_str("[out]");
    }
    args.push("-filter_complex".into());
    args.push(graph.into());
    args.push("-map".into());
    args.push("[out]".into());
    args.push("-frames:v".into());
    args.push("1".into());
    args.push("-f".into());
    args.push("rawvideo".into());
    args.push("-pix_fmt".into());
    args.push("gray".into());
    args.push("pipe:1".into());
    args
}

/// Builds the argv for the dense keyframe scan used by the AI pass.
///
/// The three details that must survive: -skip_frame nokey keeps decoding cheap,
/// round=up keeps one-frame clips from producing zero output, and the disable
/// flags stop ffmpeg from touching audio, subtitles and data streams.
#[must_use]
pub fn dense_scan_args(
    path: &Path,
    interval_secs: f32,
    max_frames: usize,
    threads: usize,
) -> Vec<std::ffi::OsString> {
    // A non positive interval would make \`fps=1/0\` and ffmpeg would reject the graph with
    // a message about an invalid filter argument, so it is clamped here and validated
    // where the configuration is read.
    let interval = if interval_secs > 0.0 {
        interval_secs
    } else {
        1.0
    };
    let filter = format!(
        "fps=1/{interval:.6}:round=up,{}",
        SampleKind::Rgb224.scale_filter()
    );
    let mut args = base(threads);
    args.push("-skip_frame".into());
    args.push("nokey".into());
    args.push("-an".into());
    args.push("-sn".into());
    args.push("-dn".into());
    args.push("-i".into());
    args.push(path.as_os_str().to_os_string());
    args.push("-vf".into());
    args.push(filter.into());
    if max_frames > 0 {
        args.push("-frames:v".into());
        args.push(max_frames.to_string().into());
    }
    args.push("-f".into());
    args.push("rawvideo".into());
    args.push("-pix_fmt".into());
    args.push(SampleKind::Rgb224.pix_fmt().into());
    args.push("pipe:1".into());
    args
}

/// Builds the argv that reads a run of consecutive frames from one seek point.
///
/// A burst needs several neighbouring frames to tolerate the sub frame error of an
/// audio based position estimate. Taking them in one process matters: the naive
/// form, one process per frame, turned a fifteen pair comparison into a two
/// thousand process run and made confirmation the slowest stage by far.
#[must_use]
pub fn extract_burst_args(
    path: &Path,
    start_ms: u64,
    count: usize,
    kind: SampleKind,
    threads: usize,
) -> Vec<std::ffi::OsString> {
    let mut args = base(threads);
    args.push("-ss".into());
    args.push(secs_arg(start_ms).into());
    args.push("-i".into());
    args.push(path.as_os_str().to_os_string());
    args.push("-vf".into());
    args.push(kind.scale_filter().into());
    args.push("-frames:v".into());
    args.push(count.to_string().into());
    args.push("-f".into());
    args.push("rawvideo".into());
    args.push("-pix_fmt".into());
    args.push(kind.pix_fmt().into());
    args.push("pipe:1".into());
    args
}

/// Builds the argv that streams the first audio track as mono PCM.
#[must_use]
pub fn audio_pcm_args(path: &Path, sample_rate: u32) -> Vec<std::ffi::OsString> {
    vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-nostdin".into(),
        "-threads".into(),
        "1".into(),
        "-i".into(),
        path.as_os_str().to_os_string(),
        "-map".into(),
        "0:a:0".into(),
        "-vn".into(),
        "-ac".into(),
        "1".into(),
        "-ar".into(),
        sample_rate.to_string().into(),
        "-f".into(),
        "s16le".into(),
        "pipe:1".into(),
    ]
}

/// Builds the argv that renders one scaled frame as raw RGB24 on stdout.
///
/// The scale filter pads rather than stretches, matching [thumbnail_args], so the
/// preview the user sees and the thumbnail in the list have the same geometry.
#[must_use]
pub fn preview_rgb_args(
    path: &Path,
    ts_ms: u64,
    width: u32,
    height: u32,
    threads: usize,
) -> Vec<std::ffi::OsString> {
    let filter = format!(
        "scale={width}:{height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2:color=black"
    );
    let mut args = base(threads);
    args.push("-ss".into());
    args.push(secs_arg(ts_ms).into());
    args.push("-i".into());
    args.push(path.as_os_str().to_os_string());
    args.push("-vf".into());
    args.push(filter.into());
    args.push("-frames:v".into());
    args.push("1".into());
    args.push("-f".into());
    args.push("rawvideo".into());
    args.push("-pix_fmt".into());
    args.push("rgb24".into());
    args.push("pipe:1".into());
    args
}

/// Builds the argv that renders one scaled thumbnail as a JPEG on stdout.
///
/// The scale filter keeps the aspect ratio and pads to the requested box so a
/// portrait video does not stretch: the GUI draws these into fixed size cells and
/// a stretched frame is more obviously wrong than a letterboxed one.
#[must_use]
pub fn thumbnail_args(path: &Path, ts_ms: u64, width: u32, height: u32) -> Vec<std::ffi::OsString> {
    let filter = format!(
        "scale={width}:{height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2:color=black"
    );
    vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-nostdin".into(),
        "-ss".into(),
        secs_arg(ts_ms).into(),
        "-i".into(),
        path.as_os_str().to_os_string(),
        "-vf".into(),
        filter.into(),
        "-frames:v".into(),
        "1".into(),
        "-f".into(),
        "image2".into(),
        "-c:v".into(),
        "mjpeg".into(),
        "-q:v".into(),
        "4".into(),
        "pipe:1".into(),
    ]
}

/// True when ffmpeg's stderr means "this file simply has no audio track".
///
/// This is a normal outcome, not a failure; the audio state becomes NoAudio.
#[must_use]
pub fn stderr_means_no_audio(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("matches no streams")
        || lower.contains("does not contain any stream")
        || lower.contains("stream map '0:a:0' matches no streams")
        || lower.contains("could not find codec parameters")
        || (lower.contains("audio") && lower.contains("no such stream"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn joined(args: &[std::ffi::OsString]) -> Vec<String> {
        args.iter()
            .map(|a| a.to_string_lossy().to_string())
            .collect()
    }

    #[test]
    fn frame_byte_counts() {
        assert_eq!(SampleKind::Gray32.frame_bytes(), 1024);
        assert_eq!(SampleKind::Gray64.frame_bytes(), 4096);
        assert_eq!(SampleKind::Rgb224.frame_bytes(), 150_528);
    }

    #[test]
    fn seek_comes_before_input() {
        let args = joined(&extract_one_args(
            Path::new("a.mp4"),
            61_500,
            SampleKind::Gray32,
            1,
        ));
        let ss = args.iter().position(|a| a == "-ss").unwrap();
        let ii = args.iter().position(|a| a == "-i").unwrap();
        assert!(ss < ii, "-ss must precede -i for keyframe seek");
        assert_eq!(args[ss + 1], "61.500");
        assert!(
            !args.contains(&"1024".to_string()),
            "the wanted size is not a filter argument"
        );
        assert_eq!(args.last().unwrap(), "pipe:1");
        let vf = args.iter().position(|a| a == "-vf").unwrap();
        assert_eq!(args[vf + 1], "scale=32:32:flags=area,format=gray");
    }

    #[test]
    fn dense_scan_keeps_the_three_details() {
        let args = joined(&dense_scan_args(Path::new("a.mp4"), 10.0, 400, 2));
        assert!(args
            .windows(2)
            .any(|w| w[0] == "-skip_frame" && w[1] == "nokey"));
        assert!(args.contains(&"-an".to_string()));
        assert!(args.contains(&"-sn".to_string()));
        assert!(args.contains(&"-dn".to_string()));
        let vf = args.iter().position(|a| a == "-vf").unwrap();
        assert!(args[vf + 1].starts_with("fps=1/10.000000:round=up,"));
        let frames = args.iter().position(|a| a == "-frames:v").unwrap();
        assert_eq!(args[frames + 1], "400");
        assert!(args.contains(&"-threads".to_string()));
    }

    #[test]
    fn burst_args_request_a_run_of_frames() {
        let args = joined(&extract_burst_args(
            Path::new("a.mp4"),
            9_600,
            25,
            SampleKind::Gray32,
            1,
        ));
        let ss = args.iter().position(|a| a == "-ss").unwrap();
        let ii = args.iter().position(|a| a == "-i").unwrap();
        assert!(ss < ii);
        assert_eq!(args[ss + 1], "9.600");
        let frames = args.iter().position(|a| a == "-frames:v").unwrap();
        assert_eq!(args[frames + 1], "25");
        assert_eq!(args.last().unwrap(), "pipe:1");
    }

    #[test]
    fn audio_args_map_first_track() {
        let args = joined(&audio_pcm_args(Path::new(r"D:\v\音频 1.mp4"), 11_025));
        assert!(args.windows(2).any(|w| w[0] == "-map" && w[1] == "0:a:0"));
        assert!(args.windows(2).any(|w| w[0] == "-ar" && w[1] == "11025"));
        assert!(args.windows(2).any(|w| w[0] == "-ac" && w[1] == "1"));
        assert_eq!(args.last().unwrap(), "pipe:1");
        assert!(args.iter().any(|a| a.contains("音频 1.mp4")));
    }

    #[test]
    fn thumbnail_args_pad_to_the_requested_box() {
        let args = joined(&thumbnail_args(Path::new("a.mp4"), 12_000, 160, 90));
        let vf = args.iter().position(|a| a == "-vf").unwrap();
        assert!(args[vf + 1].contains("scale=160:90:force_original_aspect_ratio=decrease"));
        assert!(args[vf + 1].contains("pad=160:90"));
        assert!(args.windows(2).any(|w| w[0] == "-frames:v" && w[1] == "1"));
        assert!(args.windows(2).any(|w| w[0] == "-c:v" && w[1] == "mjpeg"));
        let ss = args.iter().position(|a| a == "-ss").unwrap();
        let ii = args.iter().position(|a| a == "-i").unwrap();
        assert!(ss < ii);
        assert_eq!(args.last().unwrap(), "pipe:1");
    }

    #[test]
    fn no_audio_detection() {
        assert!(stderr_means_no_audio(
            "Stream map '0:a:0' matches no streams.\nTo ignore this, add a trailing '?' to the map."
        ));
        assert!(stderr_means_no_audio(
            "Output file #0 does not contain any stream"
        ));
        assert!(!stderr_means_no_audio(
            "Invalid data found when processing input"
        ));
    }

    #[test]
    fn secs_formatting() {
        assert_eq!(secs_arg(0), "0.000");
        assert_eq!(secs_arg(1_500), "1.500");
        assert_eq!(secs_arg(3_600_000), "3600.000");
    }
}
