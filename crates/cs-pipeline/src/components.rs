//! Downloading the external components ClipSieve runs on.
//!
//! The application ships without ffmpeg, without ONNX Runtime and without the DINOv2
//! weights. Those three are large, separately licensed and separately updated, so
//! bundling them would mean the executable cannot be rebuilt from the repository
//! alone, and the user would be stuck with whatever snapshot happened to be recent.
//! Instead the settings page offers a button per component: it downloads the official
//! archive, unpacks only the files that are needed, and writes the paths into the
//! configuration.
//!
//! Every step is cancellable and reports bytes as they arrive, because a ninety
//! megabyte model on a slow line is indistinguishable from a hang without a progress
//! bar. Downloads go to a `.part` file and are renamed only when complete, so an
//! interrupted run never leaves a half file that later looks installed.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cs_core::{CancelToken, NetworkConfig, ProxyMode};

use crate::error::PipelineError;

/// Which external component to fetch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComponentKind {
    /// ffmpeg and ffprobe, used for every decode and probe.
    Ffmpeg,
    /// ONNX Runtime, the shared library the AI pass loads.
    OnnxRuntime,
    /// The DINOv2-small vision encoder weights.
    Model,
}

impl ComponentKind {
    /// Stable lower case name for logs and the result message.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Ffmpeg => "ffmpeg",
            Self::OnnxRuntime => "onnxruntime",
            Self::Model => "model",
        }
    }
}

/// Archive address per component.
///
/// Kept as constants rather than configuration: the files are matched to this build's
/// expectations (a 384 dimensional model with a `pixel_values` input, a runtime with
/// IR version 10 support), and a user who wants a different build sets the path
/// directly in the configuration file.
const FFMPEG_URL: &str = "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip";
const ORT_URL: &str =
    "https://github.com/microsoft/onnxruntime/releases/download/v1.32.0/onnxruntime-win-x64-1.32.0.zip";
const MODEL_URL: &str =
    "https://huggingface.co/onnx-community/dinov2-small/resolve/main/onnx/model.onnx";

/// File name the model is stored under.
pub const MODEL_FILE: &str = "dinov2-small-int8.onnx";
/// File name the runtime is stored under.
pub const ORT_FILE: &str = "onnxruntime.dll";

/// Paths written by a successful download.
#[derive(Clone, Debug, Default)]
pub struct ComponentPaths {
    /// ffmpeg binary.
    pub ffmpeg: Option<PathBuf>,
    /// ffprobe binary.
    pub ffprobe: Option<PathBuf>,
    /// ONNX Runtime library.
    pub onnxruntime: Option<PathBuf>,
    /// Model weights.
    pub model: Option<PathBuf>,
    /// Total bytes downloaded.
    pub bytes: u64,
}

/// Progress of one download.
#[derive(Clone, Debug, Default)]
pub struct DownloadProgress {
    /// Bytes received so far.
    pub done: u64,
    /// Expected total, zero when the server did not say.
    pub total: u64,
}

/// Directory the media tools are installed into.
#[must_use]
pub fn tools_dir() -> PathBuf {
    cs_store::DataDirs::platform_default().root.join("tools")
}

/// Directory the runtime and the model are installed into.
#[must_use]
pub fn ai_dir() -> PathBuf {
    cs_store::DataDirs::platform_default().ai_dir()
}

/// Downloads and installs one component, reporting progress through the callback.
///
/// The callback is called on the downloading thread and must not block; the engine
/// turns it into a channel event.
pub fn download(
    kind: ComponentKind,
    network: &NetworkConfig,
    cancel: &CancelToken,
    mut progress: impl FnMut(DownloadProgress),
) -> Result<ComponentPaths, PipelineError> {
    cancel.check().map_err(|_| PipelineError::Cancelled)?;
    let client = HttpClient::new(resolve_proxy(network)?);
    let mut paths = ComponentPaths::default();
    match kind {
        ComponentKind::Ffmpeg => {
            let dir = tools_dir();
            let archive = download_bytes(&client, FFMPEG_URL, "ffmpeg", cancel, &mut progress)?;
            paths.bytes = archive.len() as u64;
            let ffmpeg = dir.join("ffmpeg.exe");
            let ffprobe = dir.join("ffprobe.exe");
            extract_from_zip(
                &archive,
                &[("ffmpeg.exe", &ffmpeg), ("ffprobe.exe", &ffprobe)],
                cancel,
            )?;
            paths.ffmpeg = Some(ffmpeg);
            paths.ffprobe = Some(ffprobe);
        }
        ComponentKind::OnnxRuntime => {
            let dir = ai_dir();
            let archive = download_bytes(&client, ORT_URL, "ort", cancel, &mut progress)?;
            paths.bytes = archive.len() as u64;
            let target = dir.join(ORT_FILE);
            extract_from_zip(&archive, &[(ORT_FILE, &target)], cancel)?;
            paths.onnxruntime = Some(target);
        }
        ComponentKind::Model => {
            let dir = ai_dir();
            let target = dir.join(MODEL_FILE);
            let bytes = download_file(&client, MODEL_URL, &target, cancel, &mut progress)?;
            paths.bytes = bytes;
            paths.model = Some(target);
        }
    }
    Ok(paths)
}

/// Returns true when a component is already installed.
#[must_use]
pub fn installed(kind: ComponentKind) -> bool {
    match kind {
        ComponentKind::Ffmpeg => {
            tools_dir().join("ffmpeg.exe").is_file() && tools_dir().join("ffprobe.exe").is_file()
        }
        ComponentKind::OnnxRuntime => ai_dir().join(ORT_FILE).is_file(),
        ComponentKind::Model => ai_dir().join(MODEL_FILE).is_file(),
    }
}

/// A configured HTTP agent.
struct HttpClient {
    agent: ureq::Agent,
}

/// Resolves the proxy a download should use under the given settings.
///
/// The mode is explicit so that "off" really means a direct connection even on a
/// machine whose environment or Windows registry names a proxy, and "manual" really
/// means the address typed in the settings page rather than whatever the environment
/// happens to contain.
fn resolve_proxy(network: &NetworkConfig) -> Result<Option<ureq::Proxy>, PipelineError> {
    match network.proxy_mode {
        ProxyMode::Off => Ok(None),
        ProxyMode::System => Ok(ureq::Proxy::try_from_env()),
        ProxyMode::Manual => {
            let address = network.proxy_url.trim();
            if address.is_empty() {
                return Err(PipelineError::Download(
                    "手动代理模式需要在设置页填写代理地址".into(),
                ));
            }
            ureq::Proxy::new(address)
                .map(Some)
                .map_err(|e| PipelineError::Download(format!("代理地址无效（{address}）：{e}")))
        }
    }
}

impl HttpClient {
    fn new(proxy: Option<ureq::Proxy>) -> Self {
        // In system mode the proxy comes from ALL_PROXY / HTTPS_PROXY / HTTP_PROXY when one
        // is set, and otherwise from the Windows WinINET settings (ureq's win-system-proxy
        // feature). Settings choose between that, an explicit address and a direct
        // connection; the resolved route is reported by `proxy_summary`.
        let config = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(30)))
            .timeout_recv_response(Some(Duration::from_secs(60)))
            // No total body deadline: a ninety megabyte model on a slow line can take
            // many minutes. What must be bounded is silence on the socket, so a stalled
            // connection is noticed and the retry loop can resume it.
            .timeout_per_read(Some(Duration::from_secs(45)))
            .proxy(proxy)
            .build();
        Self {
            agent: ureq::Agent::new_with_config(config),
        }
    }

    /// Opens a request asking for the bytes after `have`.
    ///
    /// A server that does not understand Range ignores the header and answers 200 with
    /// the whole body; the caller treats that as a restart. Asking for the range when
    /// nothing is on disk yet would still be valid, but omitting the header keeps the
    /// first request identical to a plain download.
    fn open_range(
        &self,
        url: &str,
        have: u64,
    ) -> Result<ureq::http::Response<ureq::Body>, PipelineError> {
        let request = self.agent.get(url).header("User-Agent", "ClipSieve/0.1");
        let request = if have > 0 {
            request.header("Range", &format!("bytes={have}-"))
        } else {
            request
        };
        request
            .call()
            .map_err(|e| PipelineError::Download(format!("{url}: {e}")))
    }
}

/// Describes the proxy component downloads are routed through under these settings.
///
/// The settings page shows this so a stalled download can be told apart from a
/// download that never had a route.
#[must_use]
pub fn proxy_summary(network: &NetworkConfig) -> String {
    match network.proxy_mode {
        ProxyMode::Off => "下载代理：不使用代理，直连".to_string(),
        ProxyMode::Manual => {
            let address = network.proxy_url.trim();
            if address.is_empty() {
                "下载代理：手动模式，尚未填写地址".to_string()
            } else {
                match ureq::Proxy::new(address) {
                    Ok(proxy) => format!("下载代理：{}:{}（手动）", proxy.host(), proxy.port()),
                    Err(_) => format!("下载代理：地址无效（{address}）"),
                }
            }
        }
        ProxyMode::System => match ureq::Proxy::try_from_env() {
            Some(proxy) => format!("下载代理：{}:{}（系统/环境）", proxy.host(), proxy.port()),
            None => "下载代理：未设置，直连".to_string(),
        },
    }
}

/// Location of the partial file for an archive download.
fn partial_path(destination: &Path) -> PathBuf {
    let mut name = destination.as_os_str().to_os_string();
    name.push(".part");
    PathBuf::from(name)
}

/// Downloads one file to `destination`, resuming and retrying on a dropped connection.
///
/// A single HTTP response is not a reliable way to move ninety megabytes: connections
/// drop, proxies time out, and a transfer can stall midway. The function therefore
/// works against the declared length rather than against EOF. Bytes already on disk are
/// kept in a `.part` file and the next attempt asks for the remainder with a Range
/// request; a server that ignores the range answers 200 and the file restarts, which is
/// still correct. Only when the received length equals the declared one is the file
/// renamed into place, so an interrupted run never leaves a half file that looks
/// installed.
fn download_file(
    client: &HttpClient,
    url: &str,
    destination: &Path,
    cancel: &CancelToken,
    progress: &mut impl FnMut(DownloadProgress),
) -> Result<u64, PipelineError> {
    const ATTEMPTS: usize = 5;
    let partial = partial_path(destination);
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut last_error = String::new();
    for attempt in 0..ATTEMPTS {
        cancel.check().map_err(|_| PipelineError::Cancelled)?;
        if attempt > 0 {
            // Exponential backoff capped at eight seconds: a dropped connection is
            // usually transient, a server that is down is not helped by hammering it.
            let wait = Duration::from_millis(500 * (1 << attempt.min(4)));
            let deadline = Instant::now() + wait;
            while Instant::now() < deadline {
                cancel.check().map_err(|_| PipelineError::Cancelled)?;
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        let have = std::fs::metadata(&partial).map_or(0, |m| m.len());
        let mut response = match client.open_range(url, have) {
            Ok(r) => r,
            Err(e) => {
                last_error = e.to_string();
                continue;
            }
        };
        let status = response.status().as_u16();
        let (total, append) = match status {
            206 => {
                // Content-Range carries the full length: "bytes start-end/total".
                let total = response
                    .headers()
                    .get("content-range")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.rsplit('/').next())
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(0);
                (total, have > 0)
            }
            200 => {
                let total = response
                    .headers()
                    .get("content-length")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(0);
                (total, false)
            }
            other => {
                last_error = format!("{url}: HTTP {other}");
                continue;
            }
        };
        if !append {
            // A fresh response starts the file over.
            std::fs::write(&partial, b"")?;
        }
        if total > 0 && have == total && append {
            progress(DownloadProgress { done: have, total });
            std::fs::rename(&partial, destination)?;
            return Ok(have);
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&partial)?;
        let mut reader = response.body_mut().as_reader();
        let mut buf = [0u8; 64 * 1024];
        let mut done = if append { have } else { 0 };
        let mut last = Instant::now();
        let mut read_failed = false;
        loop {
            cancel.check().map_err(|_| PipelineError::Cancelled)?;
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    file.write_all(&buf[..n])?;
                    done += n as u64;
                    if last.elapsed() >= Duration::from_millis(120) {
                        last = Instant::now();
                        progress(DownloadProgress { done, total });
                    }
                }
                Err(e) => {
                    last_error = format!("{url}: {e}");
                    read_failed = true;
                    break;
                }
            }
        }
        file.flush()?;
        let on_disk = std::fs::metadata(&partial).map_or(0, |m| m.len());
        if total > 0 && on_disk == total {
            progress(DownloadProgress {
                done: on_disk,
                total,
            });
            std::fs::rename(&partial, destination)?;
            return Ok(on_disk);
        }
        // A short read without an error means the connection closed early; the loop
        // retries and asks for the rest. A total of zero means the server did not
        // declare a length, in which case a clean EOF is the only end marker.
        if total == 0 && !read_failed {
            progress(DownloadProgress {
                done: on_disk,
                total: on_disk,
            });
            std::fs::rename(&partial, destination)?;
            return Ok(on_disk);
        }
        if !read_failed {
            last_error = format!("{url}: received {on_disk} of {total} bytes");
        }
    }
    Err(PipelineError::Download(format!(
        "{}: {last_error}",
        destination.display()
    )))
}

/// Downloads a whole archive into memory, reporting byte progress.
///
/// The archives are at most a few dozen megabytes compressed and are needed only while
/// extracting, so they are streamed to a temporary file (with resume and retries) and
/// read back once complete.
fn download_bytes(
    client: &HttpClient,
    url: &str,
    name: &str,
    cancel: &CancelToken,
    progress: &mut impl FnMut(DownloadProgress),
) -> Result<Vec<u8>, PipelineError> {
    // The partial file is kept on purpose: the archives are tens of megabytes and a dropped
    // connection halfway through used to restart them from zero. The partial file survives inside
    // `download_file`, which resumes with a Range request.
    let temp = std::env::temp_dir().join(format!("clipsieve-{name}.zip"));
    let result = download_file(client, url, &temp, cancel, progress);
    let bytes = match result {
        Ok(_) => std::fs::read(&temp).map_err(PipelineError::Io),
        Err(e) => Err(e),
    };
    let _ = std::fs::remove_file(&temp);
    bytes
}

/// Finds an archive entry by its base name and extracts it to `destination`.
///
/// Matching by base name rather than by full path is deliberate: the archive's top
/// folder carries the release version, so the path changes with every release while
/// the file name does not.
fn extract_from_zip(
    archive: &[u8],
    targets: &[(&str, &Path)],
    cancel: &CancelToken,
) -> Result<(), PipelineError> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive))
        .map_err(|e| PipelineError::Download(format!("archive: {e}")))?;
    for &(base, destination) in targets {
        cancel.check().map_err(|_| PipelineError::Cancelled)?;
        let mut found = false;
        for index in 0..zip.len() {
            cancel.check().map_err(|_| PipelineError::Cancelled)?;
            let mut entry = zip
                .by_index(index)
                .map_err(|e| PipelineError::Download(format!("archive entry {index}: {e}")))?;
            let name = entry.name().unwrap_or_default().to_string();
            let entry_base = name.rsplit('/').next().unwrap_or(&name);
            if entry_base != base {
                continue;
            }
            if let Some(parent) = destination.parent() {
                std::fs::create_dir_all(parent)?;
            }
            // A declared size far above anything this build installs means the archive is
            // not what it claims to be; extracting it would fill the disk.
            const MAX_ENTRY_BYTES: u64 = 512 * 1024 * 1024;
            if entry.size() > MAX_ENTRY_BYTES {
                return Err(PipelineError::Download(format!(
                    "{base} is {} bytes, above the {MAX_ENTRY_BYTES} byte limit",
                    entry.size()
                )));
            }
            let mut out = File::create(destination)?;
            // The copy is bounded rather than trusted: a lying header must not be able to
            // write past the limit either.
            let written = std::io::copy(&mut entry.by_ref().take(MAX_ENTRY_BYTES), &mut out)?;
            if written == MAX_ENTRY_BYTES {
                return Err(PipelineError::Download(format!(
                    "{base} exceeds the {MAX_ENTRY_BYTES} byte limit"
                )));
            }
            out.flush()?;
            found = true;
            break;
        }
        if !found {
            return Err(PipelineError::Download(format!(
                "{base} was not found in the downloaded archive"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_proxy_summary_reports_a_route() {
        // Either the system/environment proxy is named (host:port) or the line says
        // direct; an empty string would leave the settings page with nothing to show.
        let summary = proxy_summary(&NetworkConfig::default());
        assert!(summary.starts_with("下载代理："), "{summary}");
        assert!(
            summary == "下载代理：未设置，直连"
                || summary
                    .split('：')
                    .nth(1)
                    .and_then(|rest| rest.split("（").next())
                    .and_then(|hp| hp.rsplit(':').next())
                    .is_some_and(|p| p.parse::<u16>().is_ok()),
            "{summary}"
        );
    }

    #[test]
    fn explicit_proxy_modes_override_the_environment() {
        let off = proxy_summary(&NetworkConfig {
            proxy_mode: ProxyMode::Off,
            proxy_url: "http://127.0.0.1:7897".into(),
        });
        assert!(off.contains("不使用代理"), "{off}");
        let manual = proxy_summary(&NetworkConfig {
            proxy_mode: ProxyMode::Manual,
            proxy_url: "http://127.0.0.1:7897".into(),
        });
        assert!(manual.contains("127.0.0.1:7897"), "{manual}");
        let bad = proxy_summary(&NetworkConfig {
            proxy_mode: ProxyMode::Manual,
            proxy_url: "not a proxy".into(),
        });
        assert!(bad.contains("地址无效"), "{bad}");
        assert!(resolve_proxy(&NetworkConfig {
            proxy_mode: ProxyMode::Off,
            proxy_url: String::new(),
        })
        .unwrap()
        .is_none());
        assert!(resolve_proxy(&NetworkConfig {
            proxy_mode: ProxyMode::Manual,
            proxy_url: String::new(),
        })
        .is_err());
    }

    #[test]
    fn labels_are_distinct() {
        let labels: std::collections::HashSet<&str> = [
            ComponentKind::Ffmpeg,
            ComponentKind::OnnxRuntime,
            ComponentKind::Model,
        ]
        .iter()
        .map(|k| k.label())
        .collect();
        assert_eq!(labels.len(), 3);
    }

    #[test]
    fn a_truncated_archive_is_reported_as_a_download_error() {
        let err = extract_from_zip(b"not a zip", &[], &CancelToken::new());
        // An empty target list does not parse the archive; parsing happens first.
        assert!(err.is_err());
    }

    #[test]
    fn extracting_a_missing_entry_names_it() {
        // Build a real zip in memory with one file, then ask for another.
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            writer
                .start_file::<_, ()>(
                    "top/bin/thing.exe",
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
            writer.write_all(b"payload").unwrap();
            writer.finish().unwrap();
        }
        let bytes = cursor.into_inner();
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("thing.exe");
        extract_from_zip(
            &bytes,
            &[("thing.exe", dest.as_path())],
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"payload");

        let missing = dir.path().join("other.exe");
        let err = extract_from_zip(
            &bytes,
            &[("other.exe", missing.as_path())],
            &CancelToken::new(),
        );
        assert!(err.is_err());
    }
}
