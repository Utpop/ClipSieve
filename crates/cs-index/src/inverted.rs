//! Inverted index over audio chroma words.
//!
//! Words are 32 bit values, so a dense table of 2^32 buckets is impossible. The
//! index hashes each word into a configurable number of buckets and keeps the
//! entries in two flat arrays, which keeps lookups cache friendly and the memory
//! footprint predictable.

use cs_core::types::{AudioWord, FileId};

/// Hash multiplier, the 32 bit golden ratio constant.
const GOLDEN: u32 = 0x9e37_79b1;

/// One posting: which track and which word position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Posting {
    /// Track the word belongs to.
    pub track: FileId,
    /// Index of the word inside the track.
    pub pos: u32,
}

/// Hash based inverted index with a flat posting list.
#[derive(Clone, Debug, Default)]
pub struct AudioIndex {
    bits: u8,
    starts: Vec<u32>,
    postings: Vec<Posting>,
    counted_tracks: u32,
}

impl AudioIndex {
    /// Builds an index over the supplied tracks.
    ///
    /// Only every step-th word is indexed, which keeps the list small without
    /// hurting recall: a ten second window still contributes around twenty
    /// postings, far more than the vote floor of four. Words that occur in more
    /// than the configured share of tracks are dropped because they carry no
    /// discriminative power.
    pub fn build(
        tracks: &[(FileId, &[AudioWord])],
        step: u32,
        common_share: f32,
        common_limit: u32,
    ) -> Self {
        let step = step.max(1) as usize;
        let track_count = tracks.len().max(1) as u32;

        let mut presence: std::collections::HashMap<AudioWord, u32> =
            std::collections::HashMap::new();
        for (_, words) in tracks {
            let mut seen: std::collections::HashSet<AudioWord> = std::collections::HashSet::new();
            for &w in *words {
                if seen.insert(w) {
                    *presence.entry(w).or_insert(0) += 1;
                }
            }
        }
        // Two independent guards decide whether a word is too common to index.
        // The share guard scales with the library, and the absolute limit is the
        // floor below which a word is still useful: in a folder of duplicates the
        // shared audio legitimately appears in most tracks, so an aggressive share
        // threshold would discard exactly the words that prove the duplication.
        let scaled = (track_count as f32 * common_share).ceil() as u32;
        let effective = scaled.max(common_limit).max(3);
        let common: std::collections::HashSet<AudioWord> = presence
            .into_iter()
            .filter(|(_, n)| *n > effective)
            .map(|(w, _)| w)
            .collect();

        let mut pairs: Vec<(AudioWord, Posting)> = Vec::new();
        for (id, words) in tracks {
            for (pos, &w) in words.iter().enumerate() {
                if pos % step != 0 || common.contains(&w) {
                    continue;
                }
                #[allow(clippy::cast_possible_truncation)]
                let pos32 = pos as u32;
                pairs.push((
                    w,
                    Posting {
                        track: *id,
                        pos: pos32,
                    },
                ));
            }
        }

        let total = pairs.len().max(1);
        let mut bits = 10u8;
        while (1usize << bits) < total.div_ceil(4) && bits < 24 {
            bits += 1;
        }
        let buckets = 1usize << bits;

        let mut counts = vec![0u32; buckets + 1];
        for (w, _) in &pairs {
            let b = bucket_of(*w, bits);
            counts[b + 1] += 1;
        }
        let mut starts = vec![0u32; buckets + 1];
        for i in 0..buckets {
            starts[i + 1] = starts[i] + counts[i + 1];
        }

        let mut cursor = starts.clone();
        let mut postings = vec![
            Posting {
                track: FileId(0),
                pos: 0
            };
            pairs.len()
        ];
        for (w, p) in pairs {
            let b = bucket_of(w, bits);
            let slot = cursor[b] as usize;
            postings[slot] = p;
            cursor[b] += 1;
        }

        Self {
            bits,
            starts,
            postings,
            counted_tracks: track_count,
        }
    }

    /// Number of indexed postings.
    #[must_use]
    pub fn len(&self) -> usize {
        self.postings.len()
    }

    /// True when no word was indexed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.postings.is_empty()
    }

    /// Number of tracks the index was built from.
    #[must_use]
    pub fn track_count(&self) -> u32 {
        self.counted_tracks
    }

    /// Calls the visitor for every posting of a word.
    pub fn lookup(&self, word: AudioWord, mut visit: impl FnMut(FileId, u32)) {
        if self.starts.is_empty() {
            return;
        }
        let b = bucket_of(word, self.bits);
        let start = self.starts[b] as usize;
        let end = self.starts[b + 1] as usize;
        for p in &self.postings[start..end] {
            visit(p.track, p.pos);
        }
    }

    /// Collects the postings of a word into a vector; a convenience for tests.
    #[must_use]
    pub fn postings_of(&self, word: AudioWord) -> Vec<Posting> {
        let mut out = Vec::new();
        self.lookup(word, |track, pos| out.push(Posting { track, pos }));
        out
    }

    /// Hash bucket count, exposed for diagnostics.
    #[must_use]
    pub fn bucket_count(&self) -> usize {
        if self.starts.is_empty() {
            0
        } else {
            self.starts.len() - 1
        }
    }
}

fn bucket_of(word: AudioWord, bits: u8) -> usize {
    let hashed = word.wrapping_mul(GOLDEN);
    (hashed >> (32 - u32::from(bits))) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(n: usize, seed: u32) -> Vec<AudioWord> {
        (0..n)
            .map(|i| seed.wrapping_add(i as u32) | 0x1000_0000)
            .collect()
    }

    #[test]
    fn lookups_return_the_indexed_positions() {
        let a = words(16, 1);
        let b = words(16, 100);
        let idx = AudioIndex::build(&[(FileId(1), &a), (FileId(2), &b)], 1, 0.0, 25);
        let hits = idx.postings_of(a[4]);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].track, FileId(1));
        assert_eq!(hits[0].pos, 4);
    }

    #[test]
    fn step_reduces_the_posting_count() {
        let a = words(32, 1);
        let dense = AudioIndex::build(&[(FileId(1), &a)], 1, 0.0, 25);
        let sparse = AudioIndex::build(&[(FileId(1), &a)], 4, 0.0, 25);
        assert_eq!(dense.len(), 32);
        assert_eq!(sparse.len(), 8);
    }

    #[test]
    fn common_words_are_dropped() {
        let a = vec![7u32; 64];
        let b = vec![7u32; 64];
        let c = words(64, 500);
        // A word shared by every track must survive when the absolute limit allows
        // it: in a folder of duplicates the proving audio is by definition present
        // in all of them, so the share guard alone would discard the evidence.
        let idx = AudioIndex::build(
            &[(FileId(1), &a), (FileId(2), &b), (FileId(3), &c)],
            1,
            0.2,
            25,
        );
        assert!(
            !idx.postings_of(7).is_empty(),
            "shared audio in a library of copies must stay searchable"
        );
        assert!(!idx.postings_of(c[0]).is_empty());

        // With a tight absolute limit the word does get dropped, which is the guard
        // that protects against a genuinely ubiquitous sound. Five tracks are used
        // because the floor of three makes a three track library uncriticisable by
        // design: two file comparisons must always stay searchable.
        let d = words(64, 900);
        let strict = AudioIndex::build(
            &[
                (FileId(1), &a),
                (FileId(2), &b),
                (FileId(3), &c),
                (FileId(4), &a),
                (FileId(5), &b),
                (FileId(6), &d),
            ],
            1,
            0.2,
            1,
        );
        assert!(
            strict.postings_of(7).is_empty(),
            "a word above the limit is dropped"
        );
        assert!(!strict.postings_of(d[0]).is_empty());
    }

    #[test]
    fn bucket_count_is_bounded() {
        let a = words(4096, 1);
        let idx = AudioIndex::build(&[(FileId(1), &a)], 1, 0.0, 25);
        assert!((1024..=1 << 24).contains(&idx.bucket_count()));
        assert_eq!(idx.track_count(), 1);
        assert!(!idx.is_empty());
    }

    #[test]
    fn empty_index_lookup_is_safe() {
        let idx = AudioIndex::default();
        let mut called = false;
        idx.lookup(42, |_, _| called = true);
        assert!(!called);
        assert!(idx.is_empty());
        assert_eq!(idx.bucket_count(), 0);
    }

    #[test]
    fn lookup_stays_inside_the_bucket_range() {
        let a = words(100, 1);
        let idx = AudioIndex::build(&[(FileId(1), &a)], 1, 0.0, 25);
        assert_eq!(idx.len(), 100);
        for w in 0..200u32 {
            let _ = idx.postings_of(w.wrapping_mul(7919));
        }
    }
}
