//! Discovered tools plus the high level operations ClipSieve performs.

use std::path::{Path, PathBuf};
use std::time::Duration;

use cs_core::types::{Gray32, Gray64, MediaInfo, Rgb224};
use cs_core::{CancelToken, MediaConfig};
use tracing::{debug, warn};

use crate::args::{self, SampleKind};
use crate::error::MediaError;
use crate::proc::{run_capture, run_streaming, run_streaming_capture, watchdog_window, SpawnSpec};
use crate::version::{banner, locate, FfmpegVersion};

/// Both analysis frames for one timestamp, as produced by fused extraction.
pub type FramePair = (Option<Gray32>, Option<Gray64>);

/// Located ffmpeg and ffprobe binaries plus their version.
#[derive(Clone, Debug)]
pub struct MediaTools {
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
    version: FfmpegVersion,
    cfg: MediaConfig,
}

impl MediaTools {
    /// Discovers both binaries, honouring the configured explicit paths.
    ///
    /// The returned error always carries an actionable hint so that a missing
    /// ffmpeg never surfaces as a bare "not found".
    pub fn discover(cfg: &MediaConfig) -> Result<Self, MediaError> {
        let ffmpeg = locate(cfg.ffmpeg_path.as_deref(), "ffmpeg")?;
        let ffprobe = locate(cfg.ffprobe_path.as_deref(), "ffprobe")?;
        let version = FfmpegVersion::parse(&banner(&ffmpeg)?)?;
        if !version.is_supported() {
            return Err(MediaError::BadVersion {
                program: "ffmpeg".into(),
                detail: format!(
                    "{} is older than the required major version {}",
                    version.banner,
                    crate::version::MIN_MAJOR
                ),
            });
        }
        debug!(ffmpeg = %ffmpeg.display(), ffprobe = %ffprobe.display(), version = %version.key(), "media tools ready");
        Ok(Self {
            ffmpeg,
            ffprobe,
            version,
            cfg: cfg.clone(),
        })
    }

    /// Path of the ffmpeg binary in use.
    pub fn ffmpeg(&self) -> &Path {
        &self.ffmpeg
    }

    /// Path of the ffprobe binary in use.
    pub fn ffprobe(&self) -> &Path {
        &self.ffprobe
    }

    /// Parsed ffmpeg version.
    pub fn version(&self) -> &FfmpegVersion {
        &self.version
    }

    /// Returns the watchdog window for a job covering the given span.
    pub fn window(&self, span: Duration) -> Duration {
        watchdog_window(span, self.cfg.watchdog_min_secs, self.cfg.watchdog_max_secs)
    }

    /// Probes a file and returns its container metadata.
    pub fn probe(&self, path: &Path) -> Result<MediaInfo, MediaError> {
        self.probe_with(path, &CancelToken::new())
    }

    /// Probes a file with an explicit cancellation token.
    pub fn probe_with(&self, path: &Path, cancel: &CancelToken) -> Result<MediaInfo, MediaError> {
        crate::probe::probe(
            &self.ffprobe,
            path,
            Duration::from_secs(self.cfg.watchdog_min_secs),
            cancel,
        )
    }

    /// Lists video keyframe presentation times in milliseconds.
    ///
    /// Decodes only keyframes at 32x32 grayscale and reads their real PTS from
    /// ffmpeg `showinfo`. Streaming resets the inactivity watchdog on every
    /// decoded frame, so huge slow files cannot hit a fixed total timeout.
    pub fn keyframe_timestamps(
        &self,
        path: &Path,
        cancel: &CancelToken,
    ) -> Result<Vec<u64>, MediaError> {
        let args: Vec<std::ffi::OsString> = vec![
            "-hide_banner".into(),
            "-loglevel".into(),
            "info".into(),
            "-nostats".into(),
            "-nostdin".into(),
            "-skip_frame".into(),
            "nokey".into(),
            "-an".into(),
            "-sn".into(),
            "-dn".into(),
            "-i".into(),
            path.as_os_str().to_os_string(),
            "-vf".into(),
            "scale=32:32:flags=area,format=gray,showinfo".into(),
            "-f".into(),
            "rawvideo".into(),
            "pipe:1".into(),
        ];
        let spec = SpawnSpec::new(self.ffmpeg.clone(), args, "ffmpeg")
            .with_window(self.window(Duration::from_secs(360)))
            .with_max_out_bytes(16 * 1024 * 1024);
        let mut bytes = 0usize;
        let (_ignored, text) = run_streaming_capture(&spec, |chunk| bytes += chunk.len(), cancel)?;
        let _ = bytes;
        let mut times: Vec<u64> = Vec::new();
        for line in text.lines() {
            if !line.contains("Parsed_showinfo") {
                continue;
            }
            let Some(idx) = line.find("pts_time:") else {
                continue;
            };
            let rest = &line[idx + "pts_time:".len()..];
            let Some(token) = rest.split_whitespace().next() else {
                continue;
            };
            let Ok(seconds) = token.parse::<f64>() else {
                continue;
            };
            if seconds.is_finite() && seconds >= 0.0 {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                times.push((seconds * 1000.0).round() as u64);
            }
        }
        times.sort_unstable();
        times.dedup();
        Ok(times)
    }

    /// Extracts one frame per requested timestamp.
    ///
    /// A timestamp whose decode yields the wrong byte count produces None in
    /// that slot; the caller decides whether that is fatal.
    pub fn extract_samples(
        &self,
        path: &Path,
        times: &[Duration],
        kind: SampleKind,
        cancel: &CancelToken,
    ) -> Result<Vec<Option<Frame>>, MediaError> {
        let mut out = Vec::with_capacity(times.len());
        let want = kind.frame_bytes();
        for ts in times {
            cancel.check().map_err(|_| MediaError::Cancelled)?;
            let ms = cs_core::time::to_ms(*ts);
            let spec = SpawnSpec::new(
                self.ffmpeg.clone(),
                args::extract_one_args(path, ms, kind, self.cfg.ffmpeg_threads),
                "ffmpeg",
            )
            .with_window(self.window(Duration::from_secs(1)))
            // One frame is at most a couple of hundred kilobytes; anything beyond a few
            // megabytes means the filter graph produced something else.
            .with_max_out_bytes(8 * 1024 * 1024);
            match run_capture(&spec, cancel) {
                Ok(out_bytes) => {
                    if out_bytes.stdout.len() == want {
                        out.push(Frame::from_bytes(kind, &out_bytes.stdout));
                    } else {
                        debug!(
                            ts_ms = ms,
                            got = out_bytes.stdout.len(),
                            want,
                            "frame size mismatch"
                        );
                        out.push(None);
                    }
                }
                Err(MediaError::Cancelled) => return Err(MediaError::Cancelled),
                Err(e) => {
                    debug!(ts_ms = ms, error = %e, "sample extraction failed");
                    out.push(None);
                }
            }
        }
        Ok(out)
    }

    /// Extracts both analysis grids for every timestamp in one process.
    ///
    /// Returns one pair per timestamp in input order. Falls back to the per-sample path
    /// if the fused process fails, so a build quirk that rejects the graph degrades to
    /// the old behaviour instead of losing every sample of the file.
    pub fn extract_fused_samples(
        &self,
        path: &Path,
        times: &[Duration],
        cancel: &CancelToken,
    ) -> Result<Vec<FramePair>, MediaError> {
        let times_ms: Vec<u64> = times.iter().map(|t| cs_core::time::to_ms(*t)).collect();
        if times_ms.is_empty() {
            return Ok(Vec::new());
        }
        cancel.check().map_err(|_| MediaError::Cancelled)?;
        let spec = SpawnSpec::new(
            self.ffmpeg.clone(),
            args::extract_fused_args(path, &times_ms, self.cfg.ffmpeg_threads),
            "ffmpeg",
        )
        .with_window(self.window(Duration::from_secs(1)))
        .with_max_out_bytes(8 * 1024 * 1024);
        let out = match run_capture(&spec, cancel) {
            Ok(out) => out,
            Err(MediaError::Cancelled) => return Err(MediaError::Cancelled),
            Err(e) => {
                debug!(error = %e, "fused sample extraction failed; falling back");
                return self.extract_samples_separately(path, times, cancel);
            }
        };
        const BLOCK: usize = 128 * 64;
        if out.stdout.len() != BLOCK * times_ms.len() {
            debug!(
                got = out.stdout.len(),
                want = BLOCK * times_ms.len(),
                "fused sample stream has an unexpected length; falling back"
            );
            return self.extract_samples_separately(path, times, cancel);
        }
        let mut result = Vec::with_capacity(times_ms.len());
        for block in out.stdout.as_chunks::<BLOCK>().0 {
            let mut g32 = Box::new([0u8; 1024]);
            for y in 0..32 {
                for x in 0..32 {
                    g32[y * 32 + x] = block[y * 128 + x];
                }
            }
            let mut g64 = Box::new([0u8; 4096]);
            for y in 0..64 {
                g64[y * 64..(y + 1) * 64].copy_from_slice(&block[y * 128 + 64..(y + 1) * 128]);
            }
            result.push((Some(Gray32(g32)), Some(Gray64(g64))));
        }
        Ok(result)
    }

    /// Extracts the two grids one process per sample; the fallback for fused extraction.
    fn extract_samples_separately(
        &self,
        path: &Path,
        times: &[Duration],
        cancel: &CancelToken,
    ) -> Result<Vec<FramePair>, MediaError> {
        let grays = self.extract_samples(path, times, SampleKind::Gray32, cancel)?;
        let fine = self.extract_samples(path, times, SampleKind::Gray64, cancel)?;
        let mut out = Vec::with_capacity(times.len());
        for (a, b) in grays.into_iter().zip(fine) {
            let a = match a {
                Some(Frame::Gray32(g)) => Some(g),
                _ => None,
            };
            let b = match b {
                Some(Frame::Gray64(g)) => Some(g),
                _ => None,
            };
            out.push((a, b));
        }
        Ok(out)
    }

    /// Extracts a run of consecutive frames starting at one timestamp.
    ///
    /// One process per burst rather than one per frame: confirmation runs a burst
    /// at every check point on both files, so the per process cost dominates.
    pub fn extract_burst(
        &self,
        path: &Path,
        start_ms: u64,
        count: usize,
        kind: SampleKind,
        cancel: &CancelToken,
    ) -> Result<Vec<Frame>, MediaError> {
        let want = kind.frame_bytes();
        let frames_in = count.max(1);
        let spec = SpawnSpec::new(
            self.ffmpeg.clone(),
            args::extract_burst_args(path, start_ms, frames_in, kind, self.cfg.ffmpeg_threads),
            "ffmpeg",
        )
        .with_window(self.window(Duration::from_secs(1)))
        .with_max_out_bytes(16 * 1024 * 1024);
        let out = run_capture(&spec, cancel)?;
        let mut frames = Vec::with_capacity(frames_in);
        for chunk in out.stdout.chunks_exact(want) {
            if let Some(f) = Frame::from_bytes(kind, chunk) {
                frames.push(f);
            }
        }
        Ok(frames)
    }

    /// Renders one scaled RGB frame at a timestamp.
    ///
    /// Used by the desktop front end for previews and thumbnails. The frame comes
    /// back as tightly packed RGB24 of exactly the requested size, so the caller
    /// can hand it straight to a texture upload without decoding a container.
    pub fn preview_rgb(
        &self,
        path: &Path,
        ts_ms: u64,
        width: u32,
        height: u32,
        cancel: &CancelToken,
    ) -> Result<Vec<u8>, MediaError> {
        let (w, h) = (width.max(1), height.max(1));
        let spec = SpawnSpec::new(
            self.ffmpeg.clone(),
            args::preview_rgb_args(path, ts_ms, w, h, self.cfg.ffmpeg_threads),
            "ffmpeg",
        )
        .with_window(self.window(Duration::from_secs(1)))
        .with_max_out_bytes(32 * 1024 * 1024);
        let out = run_capture(&spec, cancel)?;
        let want = usize::try_from(u64::from(w) * u64::from(h) * 3).unwrap_or(0);
        if out.stdout.len() != want {
            return Err(MediaError::Exit {
                program: "ffmpeg".into(),
                code: out.code,
                stderr: format!(
                    "frame at {ts_ms} ms decoded to {} bytes, expected {want}",
                    out.stdout.len()
                ),
            });
        }
        Ok(out.stdout)
    }

    /// Renders one JPEG thumbnail at a timestamp.
    ///
    /// A JPEG rather than raw pixels because thumbnails are cached on disk: at a
    /// few kilobytes each a library of ten thousand files costs tens of megabytes
    /// instead of the gigabytes that raw 160x90 frames would take.
    pub fn thumbnail_jpeg(
        &self,
        path: &Path,
        ts_ms: u64,
        width: u32,
        height: u32,
        cancel: &CancelToken,
    ) -> Result<Vec<u8>, MediaError> {
        let spec = SpawnSpec::new(
            self.ffmpeg.clone(),
            args::thumbnail_args(path, ts_ms, width.max(1), height.max(1)),
            "ffmpeg",
        )
        .with_window(self.window(Duration::from_secs(1)))
        // One JPEG, even at a generous quality, stays far below this.
        .with_max_out_bytes(8 * 1024 * 1024);
        let out = run_capture(&spec, cancel)?;
        if out.stdout.is_empty() {
            return Err(MediaError::Exit {
                program: "ffmpeg".into(),
                code: out.code,
                stderr: format!("no thumbnail decoded at {ts_ms} ms: {}", out.stderr),
            });
        }
        Ok(out.stdout)
    }

    /// Streams dense keyframes into a callback, returning the frame count.
    pub fn stream_dense_frames(
        &self,
        path: &Path,
        interval: Duration,
        max_frames: usize,
        span: Duration,
        on_frame: &mut dyn FnMut(u64, Rgb224),
        cancel: &CancelToken,
    ) -> Result<usize, MediaError> {
        let interval_secs = interval.as_secs_f32().max(0.001);
        let spec = SpawnSpec::new(
            self.ffmpeg.clone(),
            args::dense_scan_args(path, interval_secs, max_frames, self.cfg.ffmpeg_threads),
            "ffmpeg",
        )
        .with_window(self.window(span));

        let frame_bytes = SampleKind::Rgb224.frame_bytes();
        let mut pending: Vec<u8> = Vec::with_capacity(frame_bytes * 2);
        let mut count = 0usize;
        let interval_ms = cs_core::time::to_ms(interval);

        let result = run_streaming(
            &spec,
            |chunk| {
                pending.extend_from_slice(chunk);
                while pending.len() >= frame_bytes {
                    let rest = pending.split_off(frame_bytes);
                    let take = std::mem::replace(&mut pending, rest);
                    if let Some(rgb) = Rgb224::from_slice(&take) {
                        #[allow(clippy::cast_possible_truncation)]
                        let ts = (count as u64) * interval_ms;
                        on_frame(ts, rgb);
                        count += 1;
                    }
                }
            },
            cancel,
        );

        match result {
            Ok(_) => Ok(count),
            Err(MediaError::Exit {
                program,
                code,
                stderr,
            }) => {
                if args::stderr_means_no_audio(&stderr) {
                    Ok(count)
                } else {
                    Err(MediaError::Exit {
                        program,
                        code,
                        stderr,
                    })
                }
            }
            Err(e) => Err(e),
        }
    }

    /// Streams mono PCM from the first audio track.
    ///
    /// Returns Ok with a value of false when the container has no audio stream,
    /// which is a normal state rather than an error.
    pub fn stream_audio_pcm(
        &self,
        path: &Path,
        sample_rate: u32,
        span: Duration,
        on_chunk: &mut dyn FnMut(&[u8]),
        cancel: &CancelToken,
    ) -> Result<bool, MediaError> {
        let spec = SpawnSpec::new(
            self.ffmpeg.clone(),
            args::audio_pcm_args(path, sample_rate),
            "ffmpeg",
        )
        .with_window(self.window(span));

        match run_streaming(&spec, on_chunk, cancel) {
            Ok(_) => Ok(true),
            Err(MediaError::Exit {
                program,
                code,
                stderr,
            }) => {
                if args::stderr_means_no_audio(&stderr) {
                    warn!(path = %path.display(), "no audio stream");
                    Ok(false)
                } else {
                    Err(MediaError::Exit {
                        program,
                        code,
                        stderr,
                    })
                }
            }
            Err(e) => Err(e),
        }
    }
}

/// One decoded frame, tagged with the sample kind that produced it.
#[derive(Clone, Debug)]
pub enum Frame {
    /// 32x32 grayscale frame.
    Gray32(Gray32),
    /// 64x64 grayscale frame.
    Gray64(Gray64),
    /// 224x224 RGB24 frame.
    Rgb224(Rgb224),
}

impl Frame {
    /// Reinterprets raw bytes as the given sample kind.
    #[must_use]
    pub fn from_bytes(kind: SampleKind, bytes: &[u8]) -> Option<Self> {
        match kind {
            SampleKind::Gray32 => Gray32::from_slice(bytes).map(Self::Gray32),
            SampleKind::Gray64 => Gray64::from_slice(bytes).map(Self::Gray64),
            SampleKind::Rgb224 => Rgb224::from_slice(bytes).map(Self::Rgb224),
        }
    }
}

/// Chooses a concurrency value for a filesystem root.
///
/// Network shares get one worker, spinning disks get two, solid state media get
/// the configured SSD value; miss-detection falls back to the SSD value because
/// over-serialising a fast disk is the cheaper mistake.
#[must_use]
pub fn concurrency_for(path: &Path, cfg: &MediaConfig) -> usize {
    let text = path.to_string_lossy();
    if text.starts_with(r"\\") {
        return cfg.concurrency_network.max(1);
    }
    cfg.concurrency_ssd.max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_from_bytes_checks_length() {
        assert!(Frame::from_bytes(SampleKind::Gray32, &[0u8; 1024]).is_some());
        assert!(Frame::from_bytes(SampleKind::Gray32, &[0u8; 1023]).is_none());
        assert!(Frame::from_bytes(SampleKind::Rgb224, &[0u8; 150_528]).is_some());
    }

    #[test]
    fn unc_paths_use_network_concurrency() {
        let cfg = MediaConfig::default();
        assert_eq!(concurrency_for(Path::new(r"\\nas\share\movies"), &cfg), 1);
    }
}
