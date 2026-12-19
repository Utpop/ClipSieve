//! Fingerprint containers produced by cs-fingerprint and cs-ai.

use crate::types::{AudioWord, PdqHash, QuantEmbedding};

/// Health of an audio fingerprint, mirroring VideoCull's four states.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AudioState {
    /// Words look informative.
    Ok,
    /// More than half of the words were zero-valued.
    Silent,
    /// Too few distinct words to be useful.
    Repetitive,
    /// The container has no audio stream.
    NoAudio,
    /// Decode failed for a reason that is not "no audio".
    Failed,
}

impl AudioState {
    /// True when the word stream may take part in matching.
    #[must_use]
    pub fn is_usable(self) -> bool {
        matches!(self, Self::Ok)
    }

    /// Stable lower case name used in the SQLite schema and JSON output.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Silent => "silent",
            Self::Repetitive => "repetitive",
            Self::NoAudio => "no_audio",
            Self::Failed => "failed",
        }
    }

    /// Parses the value produced by [AudioState::as_str].
    #[must_use]
    pub fn from_str_exact(s: &str) -> Option<Self> {
        match s {
            "ok" => Some(Self::Ok),
            "silent" => Some(Self::Silent),
            "repetitive" => Some(Self::Repetitive),
            "no_audio" => Some(Self::NoAudio),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// Audio chroma word sequence plus its sampling rate.
#[derive(Clone, Debug)]
pub struct AudioFingerprint {
    /// Chroma words, one per hop.
    pub words: Vec<AudioWord>,
    /// Words per second, typically 8.077.
    pub words_per_sec: f32,
    /// Health of the fingerprint.
    pub state: AudioState,
}

impl AudioFingerprint {
    /// Builds an unusable fingerprint for a file without audio.
    #[must_use]
    pub fn no_audio(words_per_sec: f32) -> Self {
        Self {
            words: Vec::new(),
            words_per_sec,
            state: AudioState::NoAudio,
        }
    }

    /// Number of words.
    #[must_use]
    pub fn len(&self) -> usize {
        self.words.len()
    }

    /// True when no words were produced.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// Converts a word index to a millisecond offset into the track.
    #[must_use]
    pub fn word_to_ms(&self, idx: usize) -> u64 {
        if self.words_per_sec <= 0.0 {
            return 0;
        }
        #[allow(clippy::cast_precision_loss)]
        let ms = idx as f32 / self.words_per_sec * 1000.0;
        ms.max(0.0) as u64
    }

    /// Converts a millisecond offset to the nearest word index.
    #[must_use]
    pub fn ms_to_word(&self, ms: u64) -> usize {
        #[allow(clippy::cast_precision_loss)]
        let idx = ms as f32 / 1000.0 * self.words_per_sec;
        if idx <= 0.0 {
            0
        } else {
            idx as usize
        }
    }
}

/// Black bar geometry in pixels, measured on the analysis frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct Border {
    /// Left dark columns.
    pub left: u16,
    /// Right dark columns.
    pub right: u16,
    /// Top dark rows.
    pub top: u16,
    /// Bottom dark rows.
    pub bottom: u16,
}

impl Border {
    /// True when no bar was detected on any side.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.left == 0 && self.right == 0 && self.top == 0 && self.bottom == 0
    }

    /// Serializes to eight bytes, four little endian u16 values.
    #[must_use]
    pub fn to_bytes(self) -> [u8; 8] {
        let mut out = [0u8; 8];
        out[0..2].copy_from_slice(&self.left.to_le_bytes());
        out[2..4].copy_from_slice(&self.right.to_le_bytes());
        out[4..6].copy_from_slice(&self.top.to_le_bytes());
        out[6..8].copy_from_slice(&self.bottom.to_le_bytes());
        out
    }

    /// Parses eight bytes produced by [Border::to_bytes].
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let arr: [u8; 8] = bytes.try_into().ok()?;
        Some(Self {
            left: u16::from_le_bytes([arr[0], arr[1]]),
            right: u16::from_le_bytes([arr[2], arr[3]]),
            top: u16::from_le_bytes([arr[4], arr[5]]),
            bottom: u16::from_le_bytes([arr[6], arr[7]]),
        })
    }
}

/// One sampled frame and every hash derived from it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisualSample {
    /// Timestamp of the sample inside its source file.
    pub ts_ms: u64,
    /// Primary perceptual hash.
    pub phash: PdqHash,
    /// Hash of the horizontally mirrored frame, for R3.
    pub phash_flipped: PdqHash,
    /// Hash after removing symmetric black bars, for R2.
    pub phash_cropped: Option<PdqHash>,
    /// Hash of the frame rotated clockwise by 90 degrees.
    pub phash_rot90: Option<PdqHash>,
    /// Hash of the frame rotated clockwise by 270 degrees.
    pub phash_rot270: Option<PdqHash>,
    /// Hash of the centered square crop, when the source aspect was known.
    pub phash_square: Option<PdqHash>,
    /// Detected black bars, when the cropped hash exists.
    pub border: Option<Border>,
    /// Hash quality in 0..=100; frames below the configured floor are skipped.
    pub quality: u8,
}

impl VisualSample {
    /// True when the sample is trustworthy enough to be compared.
    #[must_use]
    pub fn is_usable(&self, min_quality: u8) -> bool {
        self.quality >= min_quality
    }
}

/// One dense keyframe's perceptual hashes used by the visual sequence channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DenseVisualSample {
    /// Primary perceptual hash.
    pub phash: PdqHash,
    /// Clockwise 90 degree view.
    pub phash_rot90: Option<PdqHash>,
    /// Clockwise 270 degree view.
    pub phash_rot270: Option<PdqHash>,
    /// Quality in 0..=100.
    pub quality: u8,
}

/// Dense embedding timeline used by the sub-clip matcher.
///
/// Empty slots are preserved so that index to timestamp mapping stays trivial.
#[derive(Clone, Debug, Default)]
pub struct DenseTimeline {
    /// Nominal spacing between slots, in milliseconds.
    pub interval_ms: u32,
    /// Emitted slots; None marks a position whose frame could not be decoded.
    pub frames: Vec<Option<QuantEmbedding>>,
}

impl DenseTimeline {
    /// Creates an empty timeline with the given spacing.
    #[must_use]
    pub fn new(interval_ms: u32) -> Self {
        Self {
            interval_ms,
            frames: Vec::new(),
        }
    }

    /// Number of slots, including empty ones.
    #[must_use]
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    /// True when the timeline holds no slot at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Number of populated slots.
    #[must_use]
    pub fn occupied(&self) -> usize {
        self.frames.iter().filter(|f| f.is_some()).count()
    }

    /// Timestamp of slot i, in milliseconds from the start of the file.
    #[must_use]
    pub fn ts_ms(&self, i: usize) -> u64 {
        let idx = u64::try_from(i).unwrap_or(u64::MAX);
        idx.saturating_mul(u64::from(self.interval_ms))
    }

    /// Index of the slot nearest to the given timestamp.
    #[must_use]
    pub fn index_of(&self, ts_ms: u64) -> usize {
        if self.interval_ms == 0 {
            return 0;
        }
        #[allow(clippy::cast_possible_truncation)]
        let idx = (ts_ms / u64::from(self.interval_ms)) as usize;
        idx.min(self.frames.len().saturating_sub(1))
    }

    /// Appends a slot.
    pub fn push(&mut self, frame: Option<QuantEmbedding>) {
        self.frames.push(frame);
    }

    /// Duration covered by the timeline.
    #[must_use]
    pub fn span_ms(&self) -> u64 {
        let n = u64::try_from(self.frames.len()).unwrap_or(u64::MAX);
        n.saturating_mul(u64::from(self.interval_ms))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_state_round_trip() {
        for s in [
            AudioState::Ok,
            AudioState::Silent,
            AudioState::Repetitive,
            AudioState::NoAudio,
            AudioState::Failed,
        ] {
            assert_eq!(AudioState::from_str_exact(s.as_str()), Some(s));
        }
        assert!(AudioState::Ok.is_usable());
        assert!(!AudioState::Silent.is_usable());
    }

    #[test]
    fn word_time_mapping() {
        let fp = AudioFingerprint {
            words: vec![1, 2, 3],
            words_per_sec: 8.077,
            state: AudioState::Ok,
        };
        assert_eq!(fp.word_to_ms(0), 0);
        // 8.077 words/s means roughly 124 ms per word.
        assert!((fp.word_to_ms(8) as i64 - 991).abs() < 5);
        assert_eq!(fp.ms_to_word(1000), 8);
    }

    #[test]
    fn border_round_trip() {
        let b = Border {
            left: 1,
            right: 2,
            top: 3,
            bottom: 4,
        };
        assert_eq!(Border::from_bytes(&b.to_bytes()), Some(b));
        assert!(Border::default().is_empty());
    }

    #[test]
    fn dense_timeline_indexing() {
        let mut tl = DenseTimeline::new(5000);
        tl.push(None);
        tl.push(Some(QuantEmbedding::default()));
        assert_eq!(tl.len(), 2);
        assert_eq!(tl.occupied(), 1);
        assert_eq!(tl.ts_ms(1), 5000);
        assert_eq!(tl.index_of(7000), 1);
        assert_eq!(tl.index_of(0), 0);
        assert_eq!(tl.span_ms(), 10_000);
    }
}
