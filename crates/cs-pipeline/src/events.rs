//! Events emitted by the pipeline and consumed by front ends.
//!
//! The pipeline never touches a UI directly. It reports through a channel, and
//! every front end - the CLI today, the GUI later - only reads that channel.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use cs_core::{FileId, Progress, ProgressSink, Stage};

/// One observation the front end may react to.
#[derive(Clone, Debug, PartialEq)]
pub enum EngineEvent {
    /// The stage changed; carries the new stage for immediate display.
    StageChanged(Stage),
    /// Progress inside the current stage.
    Progress(Progress),
    /// A single file failed; the scan continues.
    FileFailed {
        /// File that failed.
        id: FileId,
        /// Human readable reason.
        error: String,
    },
    /// A comparison finished.
    CompareFinished {
        /// Number of groups written.
        groups: usize,
        /// Number of pairs written.
        pairs: usize,
    },
    /// The run ended, successfully or not.
    Finished {
        /// True when the run completed without a fatal error.
        ok: bool,
        /// Error message when it did not.
        message: Option<String>,
    },
    /// A log line worth surfacing in the UI status bar.
    Log {
        /// Severity name.
        level: &'static str,
        /// Message text.
        msg: String,
    },
}

/// Sink that rate limits progress and forwards it to a channel.
///
/// Without the limit a fast scan emits thousands of events per second and the
/// receiving UI spends all its time repainting instead of doing work.
pub struct ChannelSink {
    tx: Sender<EngineEvent>,
    min_interval: Duration,
    last: std::sync::Mutex<Option<Instant>>,
}

impl ChannelSink {
    /// Creates a sink with the default hundred millisecond limit.
    #[must_use]
    pub fn new(tx: Sender<EngineEvent>) -> Self {
        Self {
            tx,
            min_interval: Duration::from_millis(100),
            last: std::sync::Mutex::new(None),
        }
    }

    /// Overrides the rate limit.
    #[must_use]
    pub fn with_interval(mut self, interval: Duration) -> Self {
        self.min_interval = interval;
        self
    }

    /// Sends an event, ignoring a closed receiver.
    pub fn send(&self, event: EngineEvent) {
        let _ = self.tx.send(event);
    }

    /// True when an event may be emitted now, marking the time if so.
    fn allow(&self) -> bool {
        let Ok(mut guard) = self.last.lock() else {
            return false;
        };
        let now = Instant::now();
        match *guard {
            Some(prev) if now.duration_since(prev) < self.min_interval => false,
            _ => {
                *guard = Some(now);
                true
            }
        }
    }
}

impl ProgressSink for ChannelSink {
    fn report(&self, progress: Progress) {
        if self.allow() {
            let _ = self.tx.send(EngineEvent::Progress(progress));
        }
    }
}

/// Creates a linked sink and receiver.
#[must_use]
pub fn channel() -> (ChannelSink, Receiver<EngineEvent>) {
    let (tx, rx) = std::sync::mpsc::channel();
    (ChannelSink::new(tx), rx)
}

/// Drain strategy used by a front end: take everything available without blocking.
#[must_use]
pub fn drain(rx: &Receiver<EngineEvent>) -> Vec<EngineEvent> {
    let mut out = Vec::new();
    while let Ok(e) = rx.try_recv() {
        out.push(e);
    }
    out
}

/// Current path shown in the status bar, kept short for narrow windows.
#[must_use]
pub fn short_path(path: &PathBuf, max_chars: usize) -> String {
    let text = path.display().to_string();
    if text.chars().count() <= max_chars {
        return text;
    }
    let tail: String = text
        .chars()
        .rev()
        .take(max_chars.saturating_sub(3))
        .collect();
    format!("...{}", tail.chars().rev().collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_flow_through_the_channel() {
        let (sink, rx) = channel();
        sink.send(EngineEvent::StageChanged(Stage::Hashing));
        let got = drain(&rx);
        assert_eq!(got, vec![EngineEvent::StageChanged(Stage::Hashing)]);
    }

    #[test]
    fn progress_is_rate_limited() {
        let (sink, rx) = channel();
        let sink = sink.with_interval(Duration::from_millis(50));
        for i in 0..10 {
            sink.report(Progress::new(Stage::Probing, i, 10));
        }
        let got = drain(&rx);
        assert!(
            got.len() <= 2,
            "expected at most two events, got {}",
            got.len()
        );
    }

    #[test]
    fn draining_an_empty_channel_yields_nothing() {
        let (_sink, rx) = channel();
        assert!(drain(&rx).is_empty());
    }

    #[test]
    fn short_path_elides_the_head() {
        let p = PathBuf::from(r"D:\very\long\folder\structure\with\a\file.mp4");
        let s = short_path(&p, 12);
        assert!(s.starts_with("..."));
        assert_eq!(s.chars().count(), 12);
        let short = PathBuf::from("a.mp4");
        assert_eq!(short_path(&short, 12), "a.mp4");
    }
}
