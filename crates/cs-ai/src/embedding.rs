//! Quantized embedding arithmetic: similarity, Sign-LSH and its bound.
//!
//! Embeddings are L2 normalized before quantization, so the dot product of two
//! int8 vectors divided by 127 squared is a cosine in [-1, 1].

use cs_core::types::QuantEmbedding;

/// Number of 64 bit words in a Sign-LSH signature: 384 / 64 = 6.
pub const SIGN_WORDS: usize = QuantEmbedding::DIMS / 64;

/// Cosine similarity of two quantized embeddings, clamped into [-1, 1].
///
/// The clamp is mandatory: rounding during quantization can push the self dot
/// product slightly above 127 squared, which makes one minus the similarity
/// negative and breaks threshold comparisons.
#[must_use]
pub fn cosine(a: &QuantEmbedding, b: &QuantEmbedding) -> f32 {
    let mut dot: i32 = 0;
    for (x, y) in a.0.iter().zip(b.0.iter()) {
        dot += i32::from(*x) * i32::from(*y);
    }
    #[allow(clippy::cast_precision_loss)]
    let value = dot as f32 / (127.0 * 127.0);
    value.clamp(-1.0, 1.0)
}

/// Rounds a float embedding to int8 after L2 normalization.
#[must_use]
pub fn quantize(normalized: &[f32]) -> QuantEmbedding {
    let mut out = Box::new([0i8; QuantEmbedding::DIMS]);
    for (slot, value) in out.iter_mut().zip(normalized.iter()) {
        let scaled = (value * 127.0).round();
        let clamped = scaled.clamp(-127.0, 127.0);
        #[allow(clippy::cast_possible_truncation)]
        {
            *slot = clamped as i8;
        }
    }
    QuantEmbedding(out)
}

/// L2 normalizes a float vector in place; a zero vector stays zero.
pub fn l2_normalize(values: &mut [f32]) {
    let norm_sq: f32 = values.iter().map(|v| v * v).sum();
    if norm_sq <= f32::EPSILON {
        return;
    }
    let inv = 1.0 / norm_sq.sqrt();
    for v in values.iter_mut() {
        *v *= inv;
    }
}

/// Builds the 6 word Sign-LSH signature of an embedding.
///
/// Every dimension contributes its sign bit, which turns a cosine threshold into
/// a Hamming bound: two vectors with cosine at least t almost always fall within
/// the bound.
#[must_use]
pub fn sign_signature(e: &QuantEmbedding) -> [u64; SIGN_WORDS] {
    let mut out = [0u64; SIGN_WORDS];
    for (i, v) in e.0.iter().enumerate() {
        if *v > 0 {
            out[i / 64] |= 1u64 << (i % 64);
        }
    }
    out
}

/// Hamming distance between two Sign-LSH signatures.
#[must_use]
pub fn hamming(a: &[u64; SIGN_WORDS], b: &[u64; SIGN_WORDS]) -> u32 {
    a.iter()
        .zip(b.iter())
        .map(|(x, y)| (x ^ y).count_ones())
        .sum()
}

/// Upper bound on the Hamming distance of two unit vectors whose cosine is at
/// least the threshold.
///
/// For D dimensions and threshold t, two unit vectors disagree on the sign of a
/// dimension with probability p = acos(t)/pi, so the expected Hamming distance is
/// D * p. A pair that satisfies the threshold is still a draw from that
/// distribution, hence the bound ceil(E + 4.6 sigma) admits roughly one false
/// candidate in ten thousand.
#[must_use]
pub fn signature_bound(cos_threshold: f32) -> u32 {
    #[allow(clippy::cast_precision_loss)]
    let dims = QuantEmbedding::DIMS as f64;
    let t = f64::from(cos_threshold.clamp(-1.0, 1.0));
    let p = t.acos() / std::f64::consts::PI;
    let expected = dims * p;
    let variance = dims * p * (1.0 - p);
    let sigma = variance.max(0.0).sqrt();
    let bound = (expected + 4.6 * sigma).ceil();
    if bound <= 0.0 {
        0
    } else if bound >= dims {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            dims as u32
        }
    } else {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            bound as u32
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(values: &[f32]) -> QuantEmbedding {
        let mut v = values.to_vec();
        v.resize(QuantEmbedding::DIMS, 0.0);
        l2_normalize(&mut v);
        quantize(&v)
    }

    #[test]
    fn cosine_of_self_is_one() {
        let e = unit(&[1.0, 2.0, 3.0, -4.0]);
        assert!((cosine(&e, &e) - 1.0).abs() < 0.01);
    }

    #[test]
    fn cosine_of_opposite_is_minus_one() {
        let a = unit(&[1.0, 0.0, 0.0, 0.0]);
        let b = unit(&[-1.0, 0.0, 0.0, 0.0]);
        assert!((cosine(&a, &b) + 1.0).abs() < 0.01);
    }

    #[test]
    fn cosine_is_clamped() {
        let max = QuantEmbedding(Box::new([127i8; QuantEmbedding::DIMS]));
        let value = cosine(&max, &max);
        assert!(
            value <= 1.0,
            "clamped value must not exceed one, got {value}"
        );
    }

    #[test]
    fn orthogonal_vectors_have_near_zero_cosine() {
        let a = unit(&[1.0, 0.0, 0.0, 0.0]);
        let mut b_vec = vec![0.0f32; QuantEmbedding::DIMS];
        b_vec[1] = 1.0;
        let b = quantize(&b_vec);
        assert!(cosine(&a, &b).abs() < 0.01);
    }

    #[test]
    fn signature_bound_is_about_ninety_at_089() {
        // E = 384 * acos(0.89)/pi = 57.3, sigma = 7.0, E + 4.6 sigma = 89.4.
        let bound = signature_bound(0.89);
        assert!((86..=96).contains(&bound), "bound was {bound}");
    }

    #[test]
    fn signature_bound_shrinks_as_the_threshold_rises() {
        assert!(signature_bound(0.95) < signature_bound(0.80));
    }

    #[test]
    fn sign_signature_matches_dot_product_signs() {
        let mut v = vec![0.0f32; QuantEmbedding::DIMS];
        v[0] = 1.0;
        v[64] = -1.0;
        v[127] = 1.0;
        let e = quantize(&v);
        let sig = sign_signature(&e);
        assert_eq!(sig[0] & 1, 1, "dimension 0 is positive");
        assert_eq!(
            sig[1] & 1,
            0,
            "dimension 64 is negative so the bit stays clear"
        );
        assert_eq!(sig[1] >> 63 & 1, 1, "dimension 127 is positive");
        assert_eq!(hamming(&sig, &sig), 0);
    }

    #[test]
    fn hamming_of_complements_is_the_dimension_count() {
        let a = [0u64; SIGN_WORDS];
        let b = [u64::MAX; SIGN_WORDS];
        assert_eq!(hamming(&a, &b), 384);
    }

    #[test]
    fn normalize_handles_zero() {
        let mut v = vec![0.0f32; 4];
        l2_normalize(&mut v);
        assert!(v.iter().all(|x| *x == 0.0));
    }
}
