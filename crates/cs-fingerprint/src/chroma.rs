//! Streaming chroma word extraction.
//!
//! The scheme follows VideoCull: a 4096 sample Hann window every 1365 samples
//! (8.077 words per second at 11025 Hz), a 12 bin chroma vector built from a log
//! frequency mapping, temporal smoothing, then 32 pairwise comparisons that
//! become one bit each.
//!
//! The band energies are kept for the whole track and turned into words only in
//! [`ChromaWordStream::finish`]. Whitening needs a window of neighbouring frames,
//! so words cannot be emitted before the track ends; see [`emit_words`] for why
//! the window has to be centred.

use std::sync::Arc;

use cs_core::fingerprint::AudioState;
use cs_core::types::AudioWord;
use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};

use crate::error::FingerprintError;

/// Lowest chroma band centre, in Hz.
pub const MIN_FREQ: f64 = 27.5;

/// Highest chroma band centre, in Hz. Kept for documentation of the band range.
pub const MAX_FREQ: f64 = 3520.0;

/// Energy below this value produces a zero word.
pub const SILENCE_ENERGY: f64 = 1e-10;

/// Number of bits produced per window.
pub const BITS_PER_WORD: usize = 32;

/// Half width of the centred window used for per band whitening, in frames.
///
/// Sixteen frames is about two seconds. The window only has to average out the
/// signal's own fluctuation; it does not have to be long, because a per band gain
/// cancels against a ratio whatever the window length is.
const WHITEN_WINDOW: usize = 16;

/// Band energy below this share of the average band energy counts as absent.
const WHITEN_FLOOR: f64 = 1e-3;

/// Upper bound on a whitened band value, so that a single spike cannot take over
/// every comparison in its frame.
const MAX_RATIO: f64 = 4.0;

/// Two bands closer than this share of the frame's peak carry no ordering.
const RELATIVE_EPSILON: f64 = 1e-3;

/// Temporal smoothing weights, oldest first, centred on the middle tap.
const SMOOTHING: [f64; 5] = [0.25, 0.5, 1.0, 0.5, 0.25];

/// Index of the centre tap inside [`SMOOTHING`].
const SMOOTHING_CENTRE: i64 = 2;

/// Pair layout: 12 adjacent semitones, 12 minor thirds, 8 tritones.
fn pairs() -> [(usize, usize); BITS_PER_WORD] {
    let mut out = [(0usize, 0usize); BITS_PER_WORD];
    for i in 0..12 {
        out[i] = (i, (i + 1) % 12);
    }
    for i in 12..24 {
        let base = i - 12;
        out[i] = (base, (base + 3) % 12);
    }
    for i in 24..32 {
        let base = i - 24;
        out[i] = (base, (base + 6) % 12);
    }
    out
}

/// Streams PCM in and emits chroma words.
///
/// Band energies are buffered for the whole track, which costs 48 bytes per
/// analysis frame: about 1.4 MB per hour of audio. That is the price of a
/// position independent whitening window.
pub struct ChromaWordStream {
    sample_rate: u32,
    frame_size: usize,
    hop_size: usize,
    fft: Arc<dyn Fft<f64>>,
    hann: Vec<f64>,
    bins: Vec<[usize; 2]>,
    carrier: Vec<f32>,
    pending_bytes: Vec<u8>,
    /// Raw 12 band energies, one row per analysis frame.
    frames: Vec<[f32; 12]>,
}

impl ChromaWordStream {
    /// Creates a stream; the frame size must be a power of two.
    pub fn new(
        sample_rate: u32,
        frame_size: usize,
        hop_size: usize,
    ) -> Result<Self, FingerprintError> {
        if sample_rate == 0 || frame_size < 32 || hop_size == 0 || hop_size > frame_size {
            return Err(FingerprintError::Parameter(format!(
                "sample_rate={sample_rate}, frame_size={frame_size}, hop_size={hop_size}"
            )));
        }
        if !frame_size.is_power_of_two() {
            return Err(FingerprintError::Parameter(format!(
                "frame_size {frame_size} must be a power of two for the radix-2 FFT"
            )));
        }
        let mut planner = FftPlanner::<f64>::new();
        let fft = planner.plan_fft_forward(frame_size);
        let hann: Vec<f64> = (0..frame_size)
            .map(|i| {
                #[allow(clippy::cast_precision_loss)]
                let t = i as f64 / frame_size as f64;
                0.5 - 0.5 * (2.0 * std::f64::consts::PI * t).cos()
            })
            .collect();

        #[allow(clippy::cast_precision_loss)]
        let bin_hz = f64::from(sample_rate) / frame_size as f64;
        let max_bin = frame_size / 2 - 1;
        let mut bins = vec![[1usize, 2usize]; 12];
        for (idx, slot) in bins.iter_mut().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let centre = MIN_FREQ * 2.0f64.powf(idx as f64 / 12.0);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let lo = ((centre / 1.06) / bin_hz).floor().max(1.0) as usize;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let hi = ((centre * 1.06) / bin_hz).ceil().max(1.0) as usize;
            let lo = lo.min(max_bin.saturating_sub(1)).max(1);
            *slot = [lo, hi.clamp(lo + 1, max_bin)];
        }

        Ok(Self {
            sample_rate,
            frame_size,
            hop_size,
            fft,
            hann,
            bins,
            carrier: Vec::with_capacity(frame_size * 2),
            pending_bytes: Vec::with_capacity(2),
            frames: Vec::new(),
        })
    }

    /// Sample rate the stream was built for.
    #[must_use]
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Number of samples advanced per emitted word.
    #[must_use]
    pub fn hop_size(&self) -> usize {
        self.hop_size
    }

    /// Frames analysed so far, which is also the number of words [finish] returns.
    ///
    /// [finish]: ChromaWordStream::finish
    #[must_use]
    pub fn words_emitted(&self) -> usize {
        self.frames.len()
    }

    /// Appends little endian signed 16 bit PCM; any chunk size is accepted.
    ///
    /// A dangling odd byte is carried into the next call so that chunk
    /// boundaries never corrupt a sample.
    pub fn push(&mut self, pcm_s16le: &[u8]) {
        let mut data: Vec<u8> = std::mem::take(&mut self.pending_bytes);
        data.extend_from_slice(pcm_s16le);

        let usable = data.len() - (data.len() % 2);
        self.carrier.extend(
            data[..usable]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| f32::from(i16::from_le_bytes(*c)) / 32_768.0),
        );
        self.pending_bytes = data[usable..].to_vec();

        self.drain_carrier();
    }

    /// Analyses every full window sitting in the sample carrier.
    fn drain_carrier(&mut self) {
        while self.carrier.len() >= self.frame_size {
            let frame: Vec<f32> = self.carrier[..self.frame_size].to_vec();
            let chroma = self.analyse(&frame);
            self.frames.push(chroma);
            self.carrier.drain(..self.hop_size);
        }
    }

    /// Raw 12 band energy of one window, before whitening.
    fn analyse(&mut self, frame: &[f32]) -> [f32; 12] {
        let mut buf: Vec<Complex<f64>> = frame
            .iter()
            .zip(self.hann.iter())
            .map(|(&s, &w)| Complex::new(f64::from(s) * w, 0.0))
            .collect();
        self.fft.process(&mut buf);

        let mut chroma = [0.0f32; 12];
        let mut energy = 0.0f64;
        for (idx, &[lo, hi]) in self.bins.iter().enumerate() {
            let mut acc = 0.0f64;
            for k in lo..=hi.min(buf.len() - 1) {
                acc += buf[k].norm_sqr();
            }
            energy += acc;
            #[allow(clippy::cast_possible_truncation)]
            {
                chroma[idx] = acc as f32;
            }
        }
        if energy < SILENCE_ENERGY {
            return [0.0f32; 12];
        }
        chroma
    }

    /// Consumes the buffered samples and returns every word produced so far.
    pub fn finish(mut self) -> Vec<AudioWord> {
        self.drain_carrier();
        emit_words(&self.frames)
    }
}

/// Turns raw band energies into one word per frame.
///
/// Each band is divided by its own local average, so a word encodes how a band
/// fluctuates relative to itself rather than how loud it is in absolute terms.
/// Two properties depend on that:
///
/// * **Division, not subtraction.** A lossy re-encode applies a roughly constant
///   gain per band, because the encoder's frequency response tilts the spectrum.
///   A ratio cancels such a gain exactly; a difference leaves a residual that
///   grows with the tilt and eventually makes every comparison in a frame read
///   the same way, which is the collapse this whitening exists to prevent.
/// * **A centred window, not a running average.** A running average carries the
///   state of every frame that preceded it, so a clip cut from the middle of a
///   source sees a different average than the source does at the same instant.
///   Measured on a noise-bedded source, the first four seconds of a thirty second
///   excerpt agreed with its source at 0.64 per block and only reached 0.92 after
///   eight seconds; the whole head was unusable and every excerpt lost its true
///   start. A centred window is a function of the surrounding audio alone, so the
///   words of a clip and of its source agree exactly everywhere except within
///   [`WHITEN_WINDOW`] frames of the clip's own edges.
fn emit_words(frames: &[[f32; 12]]) -> Vec<AudioWord> {
    let n = frames.len();
    if n == 0 {
        return Vec::new();
    }

    let mut white: Vec<[f64; 12]> = Vec::with_capacity(n);
    for i in 0..n {
        let lo = i.saturating_sub(WHITEN_WINDOW);
        let hi = (i + WHITEN_WINDOW).min(n - 1);
        let mut mean = [0.0f64; 12];
        for frame in &frames[lo..=hi] {
            for (slot, value) in mean.iter_mut().zip(frame.iter()) {
                *slot += f64::from(*value);
            }
        }
        #[allow(clippy::cast_precision_loss)]
        let count = (hi - lo + 1) as f64;
        for slot in &mut mean {
            *slot /= count;
        }
        let average = mean.iter().sum::<f64>() / 12.0;
        let floor = (average * WHITEN_FLOOR).max(f64::MIN_POSITIVE);
        let mut row = [0.0f64; 12];
        for ((slot, value), band) in row.iter_mut().zip(frames[i].iter()).zip(mean.iter()) {
            *slot = (f64::from(*value) / band.max(floor)).min(MAX_RATIO);
        }
        white.push(row);
    }

    let layout = pairs();
    let last = i64::try_from(n).unwrap_or(i64::MAX) - 1;
    let mut words = Vec::with_capacity(n);
    for i in 0..n {
        let mut smoothed = [0.0f64; 12];
        #[allow(clippy::cast_possible_wrap)]
        let here = i as i64;
        for (k, weight) in SMOOTHING.iter().enumerate() {
            #[allow(clippy::cast_possible_wrap)]
            let at = (here + k as i64 - SMOOTHING_CENTRE).clamp(0, last);
            #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
            let at = at as usize;
            for (slot, value) in smoothed.iter_mut().zip(white[at].iter()) {
                *slot += value * weight;
            }
        }

        // A relative epsilon keeps near ties from producing a fixed bit pattern:
        // two bands within a thousandth of each other carry no ordering
        // information, and forcing one of them to win is what makes different
        // content hash identically.
        let scale = smoothed
            .iter()
            .fold(0.0f64, |acc, v| acc.max(v.abs()))
            .max(f64::EPSILON);
        let eps = scale * RELATIVE_EPSILON;
        let mut word: AudioWord = 0;
        for (bit, (a, b)) in layout.iter().enumerate() {
            if smoothed[*a] - smoothed[*b] > eps {
                word |= 1u32 << bit;
            }
        }
        words.push(word);
    }
    words
}

/// Classifies a word stream.
///
/// A stream is silent when at least the configured share of its words is zero,
/// and repetitive when it carries too few distinct values to discriminate; both
/// states are excluded from matching.
#[must_use]
pub fn classify(
    words: &[AudioWord],
    silent_zero_share: f32,
    repetitive_distinct_share: f32,
) -> AudioState {
    if words.is_empty() {
        return AudioState::Silent;
    }
    let zeros = words.iter().filter(|&&w| w == 0).count();
    #[allow(clippy::cast_precision_loss)]
    let zero_share = zeros as f32 / words.len() as f32;
    if zero_share >= silent_zero_share {
        return AudioState::Silent;
    }
    let mut set = std::collections::HashSet::with_capacity(words.len().min(4096));
    for &w in words {
        set.insert(w);
        if set.len() > 4096 {
            break;
        }
    }
    #[allow(clippy::cast_precision_loss)]
    let distinct_share = set.len() as f32 / words.len() as f32;
    if distinct_share < repetitive_distinct_share {
        return AudioState::Repetitive;
    }
    AudioState::Ok
}
#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f64, seconds: f64, rate: u32) -> Vec<u8> {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let n = (seconds * f64::from(rate)) as usize;
        let mut out = Vec::with_capacity(n * 2);
        for i in 0..n {
            #[allow(clippy::cast_precision_loss)]
            let t = i as f64 / f64::from(rate);
            let v = (2.0 * std::f64::consts::PI * freq * t).sin();
            #[allow(clippy::cast_possible_truncation)]
            let s = (v * 20_000.0) as i16;
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }

    #[test]
    fn word_rate_matches_the_configuration() {
        let s = ChromaWordStream::new(11_025, 4096, 1365).unwrap();
        let rate = 11_025.0f32 / 1365.0;
        assert!((rate - 8.077).abs() < 0.01);
        assert_eq!(s.hop_size(), 1365);
    }

    #[test]
    fn silence_produces_zero_words() {
        let mut s = ChromaWordStream::new(11_025, 4096, 1365).unwrap();
        let silence = vec![0u8; 11_025 * 2 * 3];
        s.push(&silence);
        let words = s.finish();
        assert!(!words.is_empty());
        assert!(words.iter().all(|&w| w == 0));
        assert_eq!(classify(&words, 0.5, 0.2), AudioState::Silent);
    }

    #[test]
    fn a_clear_tone_produces_a_non_zero_word() {
        let mut s = ChromaWordStream::new(11_025, 4096, 1365).unwrap();
        s.push(&sine(440.0, 2.0, 11_025));
        let words = s.finish();
        assert!(
            words.len() >= 10,
            "expected about 16 words, got {}",
            words.len()
        );
        assert!(
            words.iter().any(|&w| w != 0),
            "a tone must produce a non zero word"
        );
    }

    #[test]
    fn chunk_boundaries_do_not_change_the_result() {
        let pcm = sine(300.0, 2.0, 11_025);

        let mut whole = ChromaWordStream::new(11_025, 4096, 1365).unwrap();
        whole.push(&pcm);
        let a = whole.finish();

        let mut split = ChromaWordStream::new(11_025, 4096, 1365).unwrap();
        for chunk in pcm.chunks(4093) {
            split.push(chunk);
        }
        let b = split.finish();

        assert_eq!(a.len(), b.len());
        assert_eq!(a, b, "streaming must be chunk independent");
    }

    #[test]
    fn odd_byte_is_carried_over() {
        let pcm = sine(300.0, 1.0, 11_025);

        let mut whole = ChromaWordStream::new(11_025, 4096, 1365).unwrap();
        whole.push(&pcm);
        let a = whole.finish();

        let mut odd = ChromaWordStream::new(11_025, 4096, 1365).unwrap();
        odd.push(&pcm[..1001]);
        odd.push(&pcm[1001..]);
        let b = odd.finish();

        assert_eq!(a, b);
    }

    #[test]
    fn classify_detects_repetition() {
        // A single repeated non zero word is not discriminative.
        let words = vec![0x0f0f_0f0fu32; 100];
        assert_eq!(classify(&words, 0.5, 0.2), AudioState::Repetitive);
        assert_eq!(classify(&[], 0.5, 0.2), AudioState::Silent);
    }

    #[test]
    fn rejects_bad_parameters() {
        assert!(ChromaWordStream::new(0, 4096, 1365).is_err());
        assert!(ChromaWordStream::new(11_025, 4097, 1365).is_err());
        assert!(ChromaWordStream::new(11_025, 4096, 5000).is_err());
    }

    /// Deterministic pseudo random PCM: broadband, so every band carries signal.
    fn noise(seconds: f64, rate: u32, seed: u32) -> Vec<u8> {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let n = (seconds * f64::from(rate)) as usize;
        let mut state = seed | 1;
        let mut out = Vec::with_capacity(n * 2);
        for _ in 0..n {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            #[allow(clippy::cast_possible_truncation)]
            let v = (state >> 16) as i16;
            out.extend_from_slice(&v.to_le_bytes());
        }
        out
    }

    fn words_of(pcm: &[u8]) -> Vec<AudioWord> {
        let mut s = ChromaWordStream::new(11_025, 4096, 1365).unwrap();
        s.push(pcm);
        s.finish()
    }

    #[test]
    fn words_do_not_depend_on_how_much_audio_preceded_them() {
        // The whitening window must be a function of the surrounding audio alone.
        // A causal running average made the first seconds of every excerpt differ
        // from its source, which cost the matcher the true start of every clip.
        let pcm = noise(40.0, 11_025, 7);
        let hop = 1365usize;
        let whole = words_of(&pcm);

        for lead in [8usize, 40, 200] {
            let clipped = words_of(&pcm[lead * hop * 2..]);
            let aligned = &whole[lead..lead + clipped.len()];
            let agree = clipped
                .iter()
                .zip(aligned.iter())
                .map(|(x, y)| 32 - (x ^ y).count_ones())
                .sum::<u32>();
            #[allow(clippy::cast_precision_loss)]
            let rate = f64::from(agree) / (32.0 * clipped.len() as f64);
            assert!(
                rate > 0.99,
                "lead {lead}: words after the lead differ from the whole stream ({rate:.3})"
            );
        }
    }
}
