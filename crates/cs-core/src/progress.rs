//! Cancellation, progress reporting and stage enumeration.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Returned by [CancelToken::check] once cancellation was requested.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("operation cancelled")]
pub struct Cancelled;

/// Cooperative cancellation flag, cheap to clone and safe to share.
#[derive(Clone, Default, Debug)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    /// Creates a fresh token in the not-cancelled state.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests cancellation of every clone of this token.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    /// True once cancellation was requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    /// Returns Cancelled when cancellation was requested.
    pub fn check(&self) -> Result<(), Cancelled> {
        if self.is_cancelled() {
            Err(Cancelled)
        } else {
            Ok(())
        }
    }
}

/// Cooperative pause flag, cheap to clone and safe to share.
///
/// Unlike cancellation a pause is resumable, so a paused scan keeps every worker
/// and every cached row. Workers check the flag before starting the next file;
/// a file already being decoded runs to completion, which is what makes resuming
/// cheap: the pipeline never throws away a finished fingerprint.
#[derive(Clone, Default, Debug)]
pub struct PauseToken {
    state: Arc<PauseState>,
}

#[derive(Default, Debug)]
struct PauseState {
    paused: AtomicBool,
    cancelled: AtomicBool,
}

impl PauseToken {
    /// Creates a fresh token in the running state.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests that workers stop before taking new work.
    pub fn pause(&self) {
        self.state.paused.store(true, Ordering::Release);
    }

    /// Lets paused workers continue.
    pub fn resume(&self) {
        self.state.paused.store(false, Ordering::Release);
    }

    /// True while a pause is in effect.
    #[must_use]
    pub fn is_paused(&self) -> bool {
        self.state.paused.load(Ordering::Acquire)
    }

    /// Marks the run as cancelled so a paused worker stops instead of waiting.
    pub fn cancel(&self) {
        self.state.cancelled.store(true, Ordering::Release);
        self.state.paused.store(false, Ordering::Release);
    }

    /// True once cancellation was requested through this token.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.state.cancelled.load(Ordering::Acquire)
    }

    /// Blocks while the run is paused, returning false when it was cancelled.
    ///
    /// The wait is a short sleep loop rather than a condition variable: the flag
    /// is read from worker threads that may be inside a blocking ffmpeg call, and
    /// a few hundred wake ups per second costs nothing next to a decode.
    pub fn wait(&self) -> bool {
        loop {
            if self.is_cancelled() {
                return false;
            }
            if !self.is_paused() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Stage of the pipeline a progress event belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum Stage {
    /// Reading container metadata.
    Probing,
    /// Perceptual hashing of sampled frames.
    Hashing,
    /// Audio chroma fingerprinting.
    AudioFp,
    /// Dense embedding of keyframes.
    Embedding,
    /// Computing sample grids for a file.
    DenseSampling,
    /// Loading stored fingerprints for a comparison.
    Loading,
    /// PDQ visual pairing over sampled frames.
    VisualMatch,
    /// Audio segment matching.
    AudioMatch,
    /// Dense embedding offset voting.
    AiMatch,
    /// Burst frame confirmation.
    VisualVerify,
    /// Grouping and de-chaining.
    Grouping,
    /// Persisting results.
    Saving,
}

impl Stage {
    /// Stable lower case name, used in logs and the GUI status bar.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Probing => "probing",
            Self::Hashing => "hashing",
            Self::AudioFp => "audio-fp",
            Self::Embedding => "embedding",
            Self::DenseSampling => "dense-sampling",
            Self::Loading => "loading",
            Self::VisualMatch => "visual-match",
            Self::AudioMatch => "audio-match",
            Self::AiMatch => "ai-match",
            Self::VisualVerify => "visual-verify",
            Self::Grouping => "grouping",
            Self::Saving => "saving",
        }
    }
}

/// One progress observation.
#[derive(Clone, Debug, PartialEq)]
pub struct Progress {
    /// Stage the pipeline is in.
    pub stage: Stage,
    /// Work units completed in this stage.
    pub done: u64,
    /// Work units expected in this stage; zero means unknown.
    pub total: u64,
    /// File currently being processed.
    ///
    /// Filled in by the stage that knows it; the desktop forwards the name on its own
    /// event so the status line can show it without re reading progress.
    pub current: Option<PathBuf>,
    /// Estimated time remaining, when the stage can estimate it.
    pub eta: Option<Duration>,
    /// Fraction of the next work unit that is already done, in 0..1.
    ///
    /// A scan unit is one file, and a large file takes minutes. Reporting only whole
    /// files left the bar at zero for that whole time and then jumped; this fraction is
    /// what lets the bar advance while the current file is still being decoded.
    pub partial: f32,
}

impl Progress {
    /// Builds a progress value with no ETA.
    #[must_use]
    pub fn new(stage: Stage, done: u64, total: u64) -> Self {
        Self {
            stage,
            done,
            total,
            current: None,
            eta: None,
            partial: 0.0,
        }
    }

    /// Completion ratio in 0..=1; zero when the total is unknown.
    #[must_use]
    pub fn ratio(&self) -> f32 {
        if self.total == 0 {
            return 0.0;
        }
        #[allow(clippy::cast_precision_loss)]
        {
            (self.done as f32 / self.total as f32).clamp(0.0, 1.0)
        }
    }
}

/// Receives progress events from the pipeline.
///
/// Implementations must return quickly; the pipeline calls this from worker
/// threads and the GUI forwards it into a channel.
pub trait ProgressSink: Send + Sync {
    /// Reports one progress observation.
    fn report(&self, progress: Progress);
}

/// Sink that discards every event; used by tests and library callers.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopSink;

impl ProgressSink for NoopSink {
    fn report(&self, _progress: Progress) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_flips_once() {
        let t = CancelToken::new();
        assert!(!t.is_cancelled());
        assert!(t.check().is_ok());
        t.cancel();
        assert!(t.is_cancelled());
        assert_eq!(t.check(), Err(Cancelled));
        assert!(t.clone().is_cancelled());
    }

    #[test]
    fn pause_blocks_until_resumed() {
        let token = PauseToken::new();
        assert!(!token.is_paused());
        token.pause();
        assert!(token.is_paused());
        let probe = token.clone();
        let handle = std::thread::spawn(move || probe.wait());
        std::thread::sleep(Duration::from_millis(120));
        assert!(!handle.is_finished(), "a paused worker must not proceed");
        token.resume();
        assert!(handle.join().unwrap(), "resuming lets the worker through");
    }

    #[test]
    fn cancelling_releases_a_paused_worker() {
        let token = PauseToken::new();
        token.pause();
        let probe = token.clone();
        let handle = std::thread::spawn(move || probe.wait());
        token.cancel();
        assert!(
            !handle.join().unwrap(),
            "cancellation must not be reported as a resume"
        );
        assert!(token.is_cancelled());
        assert!(!token.is_paused());
    }

    #[test]
    fn ratio_is_clamped() {
        assert!((Progress::new(Stage::Hashing, 0, 0).ratio() - 0.0).abs() < 1e-6);
        assert!((Progress::new(Stage::Hashing, 5, 10).ratio() - 0.5).abs() < 1e-6);
        assert!((Progress::new(Stage::Hashing, 20, 10).ratio() - 1.0).abs() < 1e-6);
    }
}
