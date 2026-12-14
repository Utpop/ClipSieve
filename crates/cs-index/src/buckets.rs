//! Duration bucketing for the cheap first pass.
//!
//! Two files can only be duplicates when their durations are close, so sorting
//! files by duration and only comparing neighbours inside a tolerance band turns
//! a quadratic comparison into a mostly local scan.

use cs_core::types::FileId;

/// One file with its duration, as fed into the bucket planner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimedFile {
    /// Identity of the file.
    pub id: FileId,
    /// Duration in milliseconds.
    pub duration_ms: u64,
}

/// A candidate pair produced by the duration pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PairCandidate {
    /// Shorter file.
    pub short: FileId,
    /// Longer file.
    pub long: FileId,
    /// Duration of the shorter file.
    pub short_ms: u64,
    /// Duration of the longer file.
    pub long_ms: u64,
}

impl PairCandidate {
    /// Ratio of the shorter to the longer duration, in 0..=1.
    #[must_use]
    pub fn ratio(&self) -> f32 {
        if self.long_ms == 0 {
            return 0.0;
        }
        #[allow(clippy::cast_precision_loss)]
        {
            self.short_ms as f32 / self.long_ms as f32
        }
    }
}

/// Builds every pair whose durations are within the tolerance band.
///
/// A tolerance of twenty percent admits a four to five length ratio, which covers
/// re-encodes that dropped a few frames but not a five minute excerpt of an hour
/// long video; the latter is the sub-clip path's job.
#[must_use]
pub fn duration_pairs(files: &[TimedFile], tolerance_pct: u32) -> Vec<PairCandidate> {
    if files.len() < 2 {
        return Vec::new();
    }
    let mut sorted: Vec<TimedFile> = files.to_vec();
    sorted.sort_by_key(|f| f.duration_ms);

    let tolerance = f64::from(tolerance_pct.min(100)) / 100.0;
    let mut out = Vec::new();
    for (i, short) in sorted.iter().enumerate() {
        for long in sorted.iter().skip(i + 1) {
            if short.duration_ms == 0 {
                break;
            }
            let ratio = short.duration_ms as f64 / long.duration_ms.max(1) as f64;
            if ratio < 1.0 - tolerance {
                break;
            }
            if short.id == long.id {
                continue;
            }
            let (a, b) = if short.duration_ms <= long.duration_ms {
                (*short, *long)
            } else {
                (*long, *short)
            };
            out.push(PairCandidate {
                short: a.id,
                long: b.id,
                short_ms: a.duration_ms,
                long_ms: b.duration_ms,
            });
        }
    }
    out
}

/// Builds every containment candidate: a short file against every longer one.
///
/// The gate is an absolute minimum duration rather than a length ratio, because a
/// three minute excerpt of a one hour recording has a ratio of five percent and
/// would be discarded by any ratio based filter. The cap bounds the output so that
/// a folder of ten thousand files cannot explode the candidate set.
#[must_use]
pub fn containment_pairs(
    files: &[TimedFile],
    min_clip_ms: u64,
    max_pairs: usize,
) -> Vec<PairCandidate> {
    if files.len() < 2 {
        return Vec::new();
    }
    let mut sorted: Vec<TimedFile> = files.to_vec();
    sorted.sort_by_key(|f| f.duration_ms);

    let mut out = Vec::new();
    for (i, short) in sorted.iter().enumerate() {
        if short.duration_ms < min_clip_ms {
            continue;
        }
        for long in sorted.iter().skip(i + 1) {
            if long.duration_ms < min_clip_ms {
                continue;
            }
            if short.id == long.id {
                continue;
            }
            if out.len() >= max_pairs {
                return out;
            }
            out.push(PairCandidate {
                short: short.id,
                long: long.id,
                short_ms: short.duration_ms,
                long_ms: long.duration_ms,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(id: u64, secs: u64) -> TimedFile {
        TimedFile {
            id: FileId(id),
            duration_ms: secs * 1000,
        }
    }

    #[test]
    fn close_durations_pair_up() {
        let files = vec![f(1, 100), f(2, 105), f(3, 400)];
        let pairs = duration_pairs(&files, 20);
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].short, FileId(1));
        assert_eq!(pairs[0].long, FileId(2));
        assert!((pairs[0].ratio() - 100.0 / 105.0).abs() < 1e-6);
    }

    #[test]
    fn a_long_recording_and_a_short_excerpt_are_not_duration_pairs() {
        let files = vec![f(1, 3600), f(2, 180)];
        assert!(duration_pairs(&files, 20).is_empty());
    }

    #[test]
    fn containment_pairs_use_an_absolute_gate() {
        let files = vec![f(1, 3600), f(2, 180), f(3, 5)];
        let pairs = containment_pairs(&files, 8_000, 100);
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].short, FileId(2));
        assert_eq!(pairs[0].long, FileId(1));
    }

    #[test]
    fn containment_pairs_respect_the_cap() {
        let files: Vec<TimedFile> = (1..=50).map(|i| f(i, 60 + i)).collect();
        let pairs = containment_pairs(&files, 8_000, 25);
        assert_eq!(pairs.len(), 25);
    }

    #[test]
    fn degenerate_inputs_yield_nothing() {
        assert!(duration_pairs(&[], 20).is_empty());
        assert!(duration_pairs(&[f(1, 10)], 20).is_empty());
        assert!(containment_pairs(&[], 8_000, 10).is_empty());
    }

    #[test]
    fn zero_duration_files_are_skipped() {
        let files = vec![f(1, 0), f(2, 100)];
        assert!(duration_pairs(&files, 20).is_empty());
    }
}
