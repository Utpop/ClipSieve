//! Perceptual hash of a 32x32 grayscale frame.
//!
//! The hash follows the structure of Meta's PDQ: take a low frequency block of
//! the 2D DCT, compare every coefficient against the median of the block, and
//! emit one bit per coefficient. A quality score derived from the gradient
//! energy lets the caller drop flat frames that would otherwise collide.

use cs_core::types::{Gray32, PdqHash};

/// Side length of the analysis frame.
pub const SIDE: usize = 32;

/// Side length of the low frequency block that is kept.
pub const BLOCK: usize = 16;

/// Number of bits in the hash.
pub const BITS: usize = BLOCK * BLOCK;

/// Precomputed cosine table for the 32 point DCT-II.
struct CosTable {
    table: Vec<f64>,
}

impl CosTable {
    fn new() -> Self {
        let n = SIDE;
        let mut table = vec![0.0f64; n * n];
        for (k, row) in table.chunks_mut(n).enumerate() {
            for (x, cell) in row.iter_mut().enumerate() {
                let angle =
                    std::f64::consts::PI * (2.0 * x as f64 + 1.0) * k as f64 / (2.0 * n as f64);
                *cell = angle.cos();
            }
        }
        Self { table }
    }

    fn at(&self, k: usize, x: usize) -> f64 {
        self.table[k * SIDE + x]
    }
}

thread_local! {
    static COS: CosTable = CosTable::new();
}

/// Hashes a frame and reports its quality in 0..=100.
///
/// Quality is the normalized gradient energy: flat or heavily blurred frames
/// score low and should be filtered out before comparison.
#[must_use]
pub fn pdq_from_gray32(frame: &Gray32) -> (PdqHash, u8) {
    let pixels: Vec<f64> = frame.0.iter().map(|&v| f64::from(v) - 128.0).collect();

    let mut rows = vec![0.0f64; SIDE * SIDE];
    COS.with(|cos| {
        for (y, row) in rows.chunks_mut(SIDE).enumerate() {
            let base = y * SIDE;
            for (u, cell) in row.iter_mut().enumerate() {
                let mut acc = 0.0f64;
                for x in 0..SIDE {
                    acc += pixels[base + x] * cos.at(u, x);
                }
                *cell = acc;
            }
        }
    });

    let mut coef = vec![0.0f64; BLOCK * BLOCK];
    COS.with(|cos| {
        for v in 0..BLOCK {
            for u in 0..BLOCK {
                let mut acc = 0.0f64;
                for y in 0..SIDE {
                    acc += rows[y * SIDE + u] * cos.at(v, y);
                }
                coef[v * BLOCK + u] = acc;
            }
        }
    });

    let mut sorted: Vec<f64> = coef[1..].to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mid = sorted.len() / 2;
    let median = if sorted.len().is_multiple_of(2) {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    } else {
        sorted[mid]
    };

    let mut words = [0u64; 4];
    // Bit zero is the DC coefficient, which is the frame's mean brightness and always
    // sits above the median of the other 255 coefficients, so setting it made that bit
    // carry no information and every non flat frame agreed on it. The comparison starts
    // at one and the bit stays clear, which is the PDQ layout.
    for (i, value) in coef.iter().enumerate().skip(1) {
        if *value > median {
            words[i / 64] |= 1u64 << (i % 64);
        }
    }

    (PdqHash(words), quality_of(frame))
}

/// Structure quality in 0..=100, derived from the frame standard deviation.
///
/// The metric answers one question: does this frame carry enough contrast for its
/// hash to be meaningful? A black frame, a fade or a solid colour card has a
/// deviation near zero and hashes to a value that collides with every other flat
/// frame, so it must be excluded. A deviation of 32 is already a well contrasted
/// picture, which is why the scale saturates there.
///
/// A gradient based metric was tried first and rejected: after the area weighted
/// reduction to 32x32, ordinary content has tiny neighbour differences, so every
/// real frame scored below the quality floor.
#[must_use]
pub fn quality_of(frame: &Gray32) -> u8 {
    let n = 1024.0f64;
    let mean: f64 = frame.0.iter().map(|&v| f64::from(v)).sum::<f64>() / n;
    let variance: f64 = frame
        .0
        .iter()
        .map(|&v| {
            let d = f64::from(v) - mean;
            d * d
        })
        .sum::<f64>()
        / n;
    let std_dev = variance.sqrt();
    let scaled = (std_dev / 32.0) * 100.0;
    if scaled >= 100.0 {
        100
    } else if scaled <= 0.0 {
        0
    } else {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            scaled as u8
        }
    }
}

/// Hash of the horizontally mirrored frame, computed from pixels.
#[must_use]
pub fn pdq_from_flipped(frame: &Gray32) -> (PdqHash, u8) {
    pdq_from_gray32(&frame.flipped())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gray_from_pixels(f: impl Fn(usize, usize) -> u8) -> Gray32 {
        gray_from_fn(f)
    }

    fn gray_from_fn(f: impl Fn(usize, usize) -> u8) -> Gray32 {
        let mut buf = [0u8; 1024];
        for y in 0..SIDE {
            for x in 0..SIDE {
                buf[y * SIDE + x] = f(x, y);
            }
        }
        Gray32(Box::new(buf))
    }

    #[test]
    fn flat_frame_has_zero_quality() {
        let flat = gray_from_fn(|_, _| 128);
        let (hash, q) = pdq_from_gray32(&flat);
        assert_eq!(q, 0);
        assert_eq!(
            hash.0, [0u64; 4],
            "median split of equal values yields no bits"
        );
    }

    #[test]
    fn the_dc_bit_stays_clear() {
        // The DC coefficient is the frame mean and always sits above the median of the
        // rest, so setting that bit made it constant. Every other bit may vary, but bit
        // zero never carries information.
        for pattern in [
            gray_from_pixels(|x, y| u8::try_from((x * 8 + y * 3) % 256).unwrap()),
            gray_from_pixels(|x, y| u8::try_from((x + y * 5) % 200).unwrap()),
        ] {
            let (hash, _) = pdq_from_gray32(&pattern);
            assert_eq!(hash.0[0] & 1, 0, "the DC bit must never be set");
        }
    }

    #[test]
    fn hash_is_stable_for_the_same_input() {
        let f = gray_from_fn(|x, y| u8::try_from((x * 7 + y * 13) % 256).unwrap());
        let a = pdq_from_gray32(&f);
        let b = pdq_from_gray32(&f);
        assert_eq!(a.0, b.0);
        assert_eq!(a.1, b.1);
    }

    #[test]
    fn hash_changes_when_content_changes() {
        let a = gray_from_fn(|x, y| u8::try_from((x * 3 + y) % 256).unwrap());
        let b = gray_from_fn(|x, y| u8::try_from((x + y * 3) % 256).unwrap());
        let (ha, _) = pdq_from_gray32(&a);
        let (hb, _) = pdq_from_gray32(&b);
        assert!(ha.distance(&hb) > 16, "distinct content should differ");
    }

    #[test]
    fn pixel_flip_changes_the_hash() {
        let f = gray_from_fn(|x, y| u8::try_from((x * 11 + y * 29) % 256).unwrap());
        let (h, _) = pdq_from_gray32(&f);
        let (hf, _) = pdq_from_flipped(&f);
        // A mirrored frame must hash to something different from the original;
        // the pair is recognised by comparing the stored flip hash instead.
        assert!(h.distance(&hf) > 0);
    }

    #[test]
    fn textured_frames_score_higher_than_blank() {
        let blank = gray_from_fn(|_, _| 100);
        let textured = gray_from_fn(|x, y| if (x / 4 + y / 4) % 2 == 0 { 20 } else { 240 });
        assert!(quality_of(&textured) > quality_of(&blank));
        assert!(quality_of(&textured) > 50);
    }

    #[test]
    fn real_like_frame_has_reasonable_distance_to_itself() {
        let a = gray_from_fn(|x, y| u8::try_from((x * x + y * y) % 200 + 20).unwrap());
        let (h, q) = pdq_from_gray32(&a);
        assert!(q > 10);
        assert_eq!(h.distance(&h), 0);
    }
}
