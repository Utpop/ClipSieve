//! Child process driving with a read timeout watchdog.
//!
//! A synchronous [std::io::Read] on a pipe never returns when ffmpeg wedges, so
//! every read goes through a helper thread that reports a timeout instead.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use cs_core::time::to_ms;
use cs_core::CancelToken;
use tracing::{debug, trace};

use crate::error::MediaError;

/// How often the watchdog wakes up to check liveness.
const POLL: Duration = Duration::from_millis(200);

/// Computes the watchdog window for a job that covers the given media span.
///
/// The window is clamped into the configured range so very long or very short
/// inputs still get a sane bound.
pub fn watchdog_window(span: Duration, min_secs: u64, max_secs: u64) -> Duration {
    let span_secs = to_ms(span) / 1000;
    let raw = span_secs.saturating_mul(5) + 10;
    Duration::from_secs(raw.clamp(min_secs, max_secs))
}

/// Describes one child process invocation.
#[derive(Clone, Debug)]
pub struct SpawnSpec {
    /// Binary to run.
    pub program: PathBuf,
    /// Arguments, passed verbatim through [std::process::Command].
    pub args: Vec<std::ffi::OsString>,
    /// Human readable label used in error messages.
    pub label: String,
    /// Maximum time the child may stay silent before it is killed.
    pub window: Duration,
}

impl SpawnSpec {
    /// Builds a spec from a program path and an argument vector.
    pub fn new(program: PathBuf, args: Vec<std::ffi::OsString>, label: impl Into<String>) -> Self {
        Self {
            program,
            args,
            label: label.into(),
            window: Duration::from_secs(120),
        }
    }

    /// Overrides the watchdog window.
    pub fn with_window(mut self, window: Duration) -> Self {
        self.window = window;
        self
    }

    /// Renders the command line for logs and tests.
    pub fn command_line(&self) -> String {
        let mut out = self.program.display().to_string();
        for a in &self.args {
            out.push(' ');
            out.push_str(&a.to_string_lossy());
        }
        out
    }
}

/// Outcome of a completed child process.
#[derive(Clone, Debug)]
pub struct Output {
    /// Collected standard output bytes.
    pub stdout: Vec<u8>,
    /// Captured standard error, lossily decoded and trimmed.
    pub stderr: String,
    /// Exit code, when the platform reported one.
    pub code: Option<i32>,
}

impl Output {
    /// True when the child reported success.
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

fn spawn(spec: &SpawnSpec) -> Result<Child, MediaError> {
    debug!(command = %spec.command_line(), label = %spec.label, "spawning external process");
    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide_console(&mut command);
    command.spawn().map_err(MediaError::Io)
}

/// Stops Windows opening a console window for the child process.
///
/// A console child launched from a process that has no console of its own gets a brand
/// new console window, which is why a GUI build flashed a black window on every ffmpeg
/// call: probe, thumbnail and preview each spawn one. `CREATE_NO_WINDOW` suppresses that
/// window without taking away the pipes, so the child still talks over stdout. Setting
/// it from a debug build that does own a console is harmless.
#[cfg(windows)]
pub(crate) fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    /// `CREATE_NO_WINDOW` from the process creation flags.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
pub(crate) fn hide_console(_command: &mut Command) {}

/// Kills and reaps a child, ignoring errors; used on every abort path.
fn abort(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Runs a child to completion, streaming stdout chunks to the callback.
///
/// The child is killed when it stays silent for longer than the spec window
/// (returning [MediaError::Timeout]) or when the token is cancelled (returning
/// [MediaError::Cancelled]). Every exit path reaps the child.
pub fn run_streaming(
    spec: &SpawnSpec,
    mut on_chunk: impl FnMut(&[u8]),
    cancel: &CancelToken,
) -> Result<usize, MediaError> {
    let mut child = spawn(spec)?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| MediaError::Io(std::io::Error::other("missing stdout")))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| MediaError::Io(std::io::Error::other("missing stderr")))?;

    let (tx, rx) = mpsc::channel::<std::io::Result<Vec<u8>>>();
    let reader = std::thread::spawn(move || {
        let mut stdout = stdout;
        let mut buf = vec![0u8; 65_536];
        loop {
            match stdout.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if tx.send(Ok(buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    let _ = tx.send(Err(e));
                    break;
                }
            }
        }
    });

    let err_thread = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });

    let mut total = 0usize;
    let mut last_data = Instant::now();
    let mut failure: Option<MediaError> = None;

    loop {
        if cancel.is_cancelled() {
            failure = Some(MediaError::Cancelled);
            abort(&mut child);
            break;
        }
        match rx.recv_timeout(POLL) {
            Ok(Ok(chunk)) => {
                last_data = Instant::now();
                total += chunk.len();
                trace!(bytes = chunk.len(), total, "stdout chunk");
                on_chunk(&chunk);
            }
            Ok(Err(e)) => {
                failure = Some(MediaError::Io(e));
                abort(&mut child);
                break;
            }
            Err(RecvTimeoutError::Timeout) => {
                if last_data.elapsed() > spec.window {
                    failure = Some(MediaError::Timeout {
                        secs: spec.window.as_secs(),
                    });
                    abort(&mut child);
                    break;
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    let status = child.wait().map_err(MediaError::Io)?;
    let _ = reader.join();
    let stderr_text = err_thread.join().unwrap_or_default();

    if let Some(err) = failure {
        return Err(err);
    }
    if !status.success() {
        return Err(MediaError::Exit {
            program: spec.label.clone(),
            code: status.code(),
            stderr: stderr_text.trim().to_string(),
        });
    }
    Ok(total)
}

/// Runs a child to completion and collects all of its output.
///
/// The whole run is bounded by the spec window measured from spawn time, which
/// suits short probe calls; long decodes should use [run_streaming].
pub fn run_capture(spec: &SpawnSpec, cancel: &CancelToken) -> Result<Output, MediaError> {
    let started = Instant::now();
    let mut child = spawn(spec)?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| MediaError::Io(std::io::Error::other("missing stdout")))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| MediaError::Io(std::io::Error::other("missing stderr")))?;

    let err_thread = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });
    let out_thread = std::thread::spawn(move || {
        let mut stdout = stdout;
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });

    let mut failure: Option<MediaError> = None;
    loop {
        if cancel.is_cancelled() {
            failure = Some(MediaError::Cancelled);
            abort(&mut child);
            break;
        }
        if started.elapsed() > spec.window {
            failure = Some(MediaError::Timeout {
                secs: spec.window.as_secs(),
            });
            abort(&mut child);
            break;
        }
        match child.try_wait().map_err(MediaError::Io)? {
            Some(_) => break,
            None => std::thread::sleep(Duration::from_millis(25)),
        }
    }

    let status = child.wait().map_err(MediaError::Io)?;
    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();

    if let Some(err) = failure {
        return Err(err);
    }
    if !status.success() {
        return Err(MediaError::Exit {
            program: spec.label.clone(),
            code: status.code(),
            stderr: stderr.trim().to_string(),
        });
    }
    Ok(Output {
        stdout,
        stderr: stderr.trim().to_string(),
        code: status.code(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watchdog_window_is_clamped() {
        assert_eq!(
            watchdog_window(Duration::from_secs(0), 60, 360),
            Duration::from_secs(60)
        );
        assert_eq!(
            watchdog_window(Duration::from_secs(30), 60, 360),
            Duration::from_secs(160)
        );
        assert_eq!(
            watchdog_window(Duration::from_secs(4000), 60, 360),
            Duration::from_secs(360)
        );
    }

    #[test]
    fn command_line_keeps_non_ascii_paths() {
        let spec = SpawnSpec::new(
            PathBuf::from("ffmpeg"),
            vec![
                std::ffi::OsString::from("-version"),
                std::ffi::OsString::from(r"C:\我的视频\片段.mp4"),
            ],
            "ffmpeg",
        );
        assert!(spec.command_line().contains("片段.mp4"));
        assert!(spec.command_line().starts_with("ffmpeg"));
    }
}
