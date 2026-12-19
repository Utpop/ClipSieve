//! Primitive value types shared across the workspace.

use std::time::Duration;

/// Stable identity of a file inside one database.
#[derive(
    Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct FileId(pub u64);

impl FileId {
    /// Returns the raw database row id.
    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

impl std::fmt::Display for FileId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "#{}", self.0)
    }
}

/// Container level metadata produced by ffprobe.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaInfo {
    /// Total duration of the primary video stream.
    pub duration: Duration,
    /// Display width in pixels.
    pub width: u32,
    /// Display height in pixels.
    pub height: u32,
    /// Average frame rate, when the container reports one.
    pub fps: Option<f64>,
    /// Codec name of the first video stream.
    pub codec: String,
    /// Overall bitrate in bit/s, when reported.
    pub bitrate: Option<u64>,
    /// True when the file carries at least one audio stream.
    pub has_audio: bool,
}

/// 32x32 grayscale frame, 1024 bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct Gray32(pub Box<[u8; 1024]>);

impl Gray32 {
    /// Builds a frame from raw bytes.
    #[must_use]
    pub fn from_slice(bytes: &[u8]) -> Option<Self> {
        let arr: [u8; 1024] = bytes.try_into().ok()?;
        Some(Self(Box::new(arr)))
    }

    /// Borrows the pixel buffer.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        &self.0[..]
    }

    /// Reads one pixel.
    #[must_use]
    pub fn at(&self, x: usize, y: usize) -> u8 {
        self.0[y * 32 + x]
    }

    /// Returns the horizontally mirrored frame.
    #[must_use]
    pub fn flipped(&self) -> Self {
        let mut out = Box::new([0u8; 1024]);
        for y in 0..32 {
            for x in 0..32 {
                out[y * 32 + x] = self.0[y * 32 + (31 - x)];
            }
        }
        Self(out)
    }

    /// Returns the frame rotated clockwise by 90 degrees.
    #[must_use]
    pub fn rotated90(&self) -> Self {
        let mut out = Box::new([0u8; 1024]);
        for y in 0..32 {
            for x in 0..32 {
                // New (x, y) comes from old (y, 31 - x).
                out[y * 32 + x] = self.0[(31 - x) * 32 + y];
            }
        }
        Self(out)
    }

    /// Returns the frame rotated clockwise by 270 degrees (counter-clockwise 90).
    #[must_use]
    pub fn rotated270(&self) -> Self {
        let mut out = Box::new([0u8; 1024]);
        for y in 0..32 {
            for x in 0..32 {
                // New (x, y) comes from old (31 - y, x).
                out[y * 32 + x] = self.0[x * 32 + (31 - y)];
            }
        }
        Self(out)
    }

    /// Downsamples a 224x224 RGB frame to 32x32 grayscale by 7x7 area averaging.
    #[must_use]
    pub fn from_rgb224(frame: &Rgb224) -> Self {
        let mut out = Box::new([0u8; 1024]);
        let src = frame.as_slice();
        for oy in 0..32 {
            for ox in 0..32 {
                let mut sum = 0u32;
                for dy in 0..7 {
                    let y = oy * 7 + dy;
                    for dx in 0..7 {
                        let x = ox * 7 + dx;
                        let i = (y * 224 + x) * 3;
                        let luma = (77 * u32::from(src[i])
                            + 150 * u32::from(src[i + 1])
                            + 29 * u32::from(src[i + 2]))
                            >> 8;
                        sum += luma;
                    }
                }
                out[oy * 32 + ox] = (sum / 49) as u8;
            }
        }
        Self(out)
    }

    /// Mean luma of the frame, in 0..=255.
    #[must_use]
    pub fn mean_luma(&self) -> f64 {
        let sum: u32 = self.0.iter().map(|&v| u32::from(v)).sum();
        f64::from(sum) / 1024.0
    }
}

impl std::fmt::Debug for Gray32 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Gray32(mean={:.1})", self.mean_luma())
    }
}

/// 64x64 grayscale analysis frame, used for black-bar detection.
#[derive(Clone, PartialEq, Eq)]
pub struct Gray64(pub Box<[u8; 4096]>);

impl Gray64 {
    /// Builds a frame from raw bytes.
    #[must_use]
    pub fn from_slice(bytes: &[u8]) -> Option<Self> {
        let arr: [u8; 4096] = bytes.try_into().ok()?;
        Some(Self(Box::new(arr)))
    }

    /// Borrows the pixel buffer.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        &self.0[..]
    }

    /// Reads one pixel.
    #[must_use]
    pub fn at(&self, x: usize, y: usize) -> u8 {
        self.0[y * 64 + x]
    }
}

impl std::fmt::Debug for Gray64 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Gray64")
    }
}

/// 224x224 RGB24 frame, 150528 bytes; always heap allocated.
#[derive(Clone, PartialEq, Eq)]
pub struct Rgb224(pub Box<[u8; 150_528]>);

impl Rgb224 {
    /// Number of bytes in the pixel buffer.
    pub const LEN: usize = 150_528;

    /// Builds a frame from raw bytes.
    #[must_use]
    pub fn from_slice(bytes: &[u8]) -> Option<Self> {
        let arr: [u8; 150_528] = bytes.try_into().ok()?;
        Some(Self(Box::new(arr)))
    }

    /// Allocates a zeroed frame.
    #[must_use]
    pub fn zeroed() -> Self {
        Self(Box::new([0u8; 150_528]))
    }

    /// Borrows the pixel buffer.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        &self.0[..]
    }
}

impl std::fmt::Debug for Rgb224 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Rgb224")
    }
}

/// A 256 bit perceptual hash, stored as four 64 bit words.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub struct PdqHash(pub [u64; 4]);

impl PdqHash {
    /// Number of bytes when serialized.
    pub const BYTES: usize = 32;

    /// XOR-popcount distance to another hash.
    #[must_use]
    pub fn distance(self, other: &Self) -> u32 {
        self.0
            .iter()
            .zip(other.0.iter())
            .map(|(a, b)| (a ^ b).count_ones())
            .sum()
    }

    /// Serializes to 32 little endian bytes.
    #[must_use]
    pub fn to_bytes(self) -> [u8; 32] {
        let mut out = [0u8; 32];
        for (i, word) in self.0.iter().enumerate() {
            out[i * 8..i * 8 + 8].copy_from_slice(&word.to_le_bytes());
        }
        out
    }

    /// Parses 32 little endian bytes.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let arr: [u8; 32] = bytes.try_into().ok()?;
        let mut words = [0u64; 4];
        for (i, word) in words.iter_mut().enumerate() {
            let mut buf = [0u8; 8];
            buf.copy_from_slice(&arr[i * 8..i * 8 + 8]);
            *word = u64::from_le_bytes(buf);
        }
        Some(Self(words))
    }

    /// Normalized similarity in 0..=1 derived from the bit distance.
    #[must_use]
    pub fn similarity(self, other: &Self) -> f32 {
        let d = self.distance(other);
        #[allow(clippy::cast_precision_loss)]
        {
            1.0 - (d as f32 / 256.0)
        }
    }
}

/// A DINOv2 embedding quantized to int8, 384 dimensions.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct QuantEmbedding(pub Box<[i8; 384]>);

impl Default for QuantEmbedding {
    fn default() -> Self {
        Self(Box::new([0i8; 384]))
    }
}

impl QuantEmbedding {
    /// Number of dimensions.
    pub const DIMS: usize = 384;

    /// Builds an embedding from raw values.
    #[must_use]
    pub fn from_slice(values: &[i8]) -> Option<Self> {
        let arr: [i8; 384] = values.try_into().ok()?;
        Some(Self(Box::new(arr)))
    }

    /// Borrows the quantized values.
    #[must_use]
    pub fn as_slice(&self) -> &[i8] {
        &self.0[..]
    }
}

/// A 32 bit audio chroma word.
pub type AudioWord = u32;

/// Half open millisecond interval, start inclusive and end exclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct TimeRange {
    /// Inclusive start offset.
    pub start_ms: u64,
    /// Exclusive end offset.
    pub end_ms: u64,
}

impl TimeRange {
    /// Builds a range, normalizing inverted bounds.
    #[must_use]
    pub fn new(start_ms: u64, end_ms: u64) -> Self {
        // Reversing the bounds is normalised rather than rejected: some callers build a range
        // from two independently computed ends and the order is not known in advance.
        if end_ms < start_ms {
            Self {
                start_ms: end_ms,
                end_ms: start_ms,
            }
        } else {
            Self { start_ms, end_ms }
        }
    }

    /// Length in milliseconds.
    #[must_use]
    pub fn len_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }

    /// True when the two ranges share at least one millisecond.
    #[must_use]
    pub fn overlaps(&self, other: &Self) -> bool {
        self.start_ms < other.end_ms && other.start_ms < self.end_ms
    }

    /// Overlap length in milliseconds, zero when disjoint.
    #[must_use]
    pub fn overlap_ms(&self, other: &Self) -> u64 {
        self.end_ms
            .min(other.end_ms)
            .saturating_sub(self.start_ms.max(other.start_ms))
    }

    /// True when the range contains the given timestamp.
    #[must_use]
    pub fn contains(&self, ts_ms: u64) -> bool {
        ts_ms >= self.start_ms && ts_ms < self.end_ms
    }

    /// Returns the smallest range covering both.
    #[must_use]
    pub fn union(&self, other: &Self) -> Self {
        Self {
            start_ms: self.start_ms.min(other.start_ms),
            end_ms: self.end_ms.max(other.end_ms),
        }
    }

    /// Returns the intersection, or None when disjoint.
    #[must_use]
    pub fn intersection(&self, other: &Self) -> Option<Self> {
        let start = self.start_ms.max(other.start_ms);
        let end = self.end_ms.min(other.end_ms);
        if start < end {
            Some(Self {
                start_ms: start,
                end_ms: end,
            })
        } else {
            None
        }
    }
}

/// Merges ranges so that no two output entries overlap; touching ranges join.
#[must_use]
pub fn merge_ranges(mut ranges: Vec<TimeRange>) -> Vec<TimeRange> {
    if ranges.len() < 2 {
        return ranges;
    }
    ranges.sort_by_key(|r| (r.start_ms, r.end_ms));
    let mut out: Vec<TimeRange> = Vec::with_capacity(ranges.len());
    for r in ranges {
        match out.last_mut() {
            Some(last) if r.start_ms <= last.end_ms => {
                if r.end_ms > last.end_ms {
                    last.end_ms = r.end_ms;
                }
            }
            _ => out.push(r),
        }
    }
    out
}

/// Total length of a range list after merging.
#[must_use]
pub fn total_len_ms(ranges: &[TimeRange]) -> u64 {
    merge_ranges(ranges.to_vec())
        .iter()
        .map(TimeRange::len_ms)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdq_round_trip() {
        let h = PdqHash([1, 2, u64::MAX, 0x0123_4567_89ab_cdef]);
        assert_eq!(PdqHash::from_bytes(&h.to_bytes()), Some(h));
    }

    #[test]
    fn pdq_distance_and_similarity() {
        let a = PdqHash([0, 0, 0, 0]);
        let b = PdqHash([0, 0, 0, 0b1111]);
        assert_eq!(a.distance(&b), 4);
        assert!((a.similarity(&b) - (1.0 - 4.0 / 256.0)).abs() < 1e-6);
        assert_eq!(a.distance(&a), 0);
    }

    #[test]
    fn gray_flip_is_involutive() {
        let mut buf = [0u8; 1024];
        for (i, v) in buf.iter_mut().enumerate() {
            *v = u8::try_from(i % 251).unwrap();
        }
        let g = Gray32(Box::new(buf));
        assert_eq!(g.flipped().flipped(), g);
    }

    #[test]
    fn range_algebra() {
        let a = TimeRange::new(0, 1000);
        let b = TimeRange::new(500, 1500);
        assert!(a.overlaps(&b));
        assert_eq!(a.overlap_ms(&b), 500);
        assert_eq!(a.union(&b), TimeRange::new(0, 1500));
        assert_eq!(a.intersection(&b), Some(TimeRange::new(500, 1000)));
        assert_eq!(a.intersection(&TimeRange::new(2000, 3000)), None);
    }

    #[test]
    fn range_merge() {
        let merged = merge_ranges(vec![
            TimeRange::new(0, 100),
            TimeRange::new(100, 200),
            TimeRange::new(400, 500),
            TimeRange::new(50, 60),
        ]);
        assert_eq!(
            merged,
            vec![TimeRange::new(0, 200), TimeRange::new(400, 500)]
        );
        assert_eq!(total_len_ms(&merged), 300);
    }

    #[test]
    fn inverted_range_is_normalized() {
        assert_eq!(TimeRange::new(900, 100), TimeRange::new(100, 900));
    }
}
