//! Pairwise match results and grouping.

use crate::types::{FileId, TimeRange};

/// What kind of copy relation was found between two files.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, serde::Serialize, serde::Deserialize)]
pub enum RelationKind {
    /// Byte or near-byte identical content.
    Identical,
    /// Same content, re-encoded.
    SameContent,
    /// Horizontally mirrored.
    Flipped,
    /// Cropped or letterboxed.
    Cropped,
    /// One file is a temporal sub-range of the other.
    SubClip,
    /// Weak but above threshold similarity.
    Similar,
}

impl RelationKind {
    /// Stable lower case name used in the schema and JSON output.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Identical => "identical",
            Self::SameContent => "same_content",
            Self::Flipped => "flipped",
            Self::Cropped => "cropped",
            Self::SubClip => "sub_clip",
            Self::Similar => "similar",
        }
    }

    /// Parses the value produced by [RelationKind::as_str].
    #[must_use]
    pub fn from_str_exact(s: &str) -> Option<Self> {
        match s {
            "identical" => Some(Self::Identical),
            "same_content" => Some(Self::SameContent),
            "flipped" => Some(Self::Flipped),
            "cropped" => Some(Self::Cropped),
            "sub_clip" => Some(Self::SubClip),
            "similar" => Some(Self::Similar),
            _ => None,
        }
    }

    /// True when the relation is a containment relation.
    #[must_use]
    pub fn is_containment(self) -> bool {
        matches!(self, Self::SubClip)
    }
}

/// Which side of a pair is the short one.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, serde::Serialize, serde::Deserialize)]
pub enum Side {
    /// The file recorded as a in the pair.
    A,
    /// The file recorded as b in the pair.
    B,
}

impl Side {
    /// Stable lower case name used in the schema.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::A => "a",
            Self::B => "b",
        }
    }

    /// Parses the value produced by [Side::as_str].
    #[must_use]
    pub fn from_str_exact(s: &str) -> Option<Self> {
        match s {
            "a" => Some(Self::A),
            "b" => Some(Self::B),
            _ => None,
        }
    }

    /// Returns the other side.
    #[must_use]
    pub fn flip(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }
}

/// Bit set recording which algorithms contributed to a match.
#[derive(
    Clone, Copy, PartialEq, Eq, Debug, Default, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct AlgorithmFlags(pub u8);

impl AlgorithmFlags {
    /// Perceptual hash contribution.
    pub const PDQ: Self = Self(1 << 0);
    /// Grayscale correlation contribution.
    pub const GRAY: Self = Self(1 << 1);
    /// Audio chroma contribution.
    pub const AUDIO: Self = Self(1 << 2);
    /// Dense embedding contribution.
    pub const AI: Self = Self(1 << 3);

    /// Empty set.
    #[must_use]
    pub const fn empty() -> Self {
        Self(0)
    }

    /// True when every flag of other is present.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// True when no flag is set.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Union of two flag sets.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Returns the flags with the given one added.
    #[must_use]
    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl std::ops::BitOr for AlgorithmFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for AlgorithmFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

/// Scores backing one pair match, each in 0..=1.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MatchEvidence {
    /// Visual similarity.
    pub visual_score: f32,
    /// Audio similarity, when an audio pass ran.
    pub audio_score: Option<f32>,
    /// Dense embedding similarity, when an AI pass ran.
    pub ai_score: Option<f32>,
    /// Which algorithms contributed.
    pub algorithms: AlgorithmFlags,
}

impl Default for MatchEvidence {
    fn default() -> Self {
        Self {
            visual_score: 0.0,
            audio_score: None,
            ai_score: None,
            algorithms: AlgorithmFlags::empty(),
        }
    }
}

impl MatchEvidence {
    /// Best available score, preferring audio then AI then visual.
    #[must_use]
    pub fn best_score(&self) -> f32 {
        let mut best = self.visual_score;
        if let Some(a) = self.audio_score {
            best = best.max(a);
        }
        if let Some(a) = self.ai_score {
            best = best.max(a);
        }
        best
    }
}

/// A confirmed relation between two files.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PairMatch {
    /// First file, always the one with the smaller id.
    pub a: FileId,
    /// Second file.
    pub b: FileId,
    /// Kind of relation.
    pub kind: RelationKind,
    /// Which side is the short one.
    pub clip_is: Side,
    /// Offset of the clip inside the source, in milliseconds.
    pub offset_ms: u64,
    /// Shared intervals, expressed on the source timeline.
    pub segments: Vec<TimeRange>,
    /// Shared intervals, expressed on the clip timeline.
    ///
    /// The clip can align to the source with more than one offset when one file has
    /// an insertion, so the clip-side position of a shared stretch is not derivable
    /// from `offset_ms` alone. Empty on rows written before schema v5; readers fall
    /// back to shifting `segments` by `offset_ms` in that case.
    #[serde(default)]
    pub clip_segments: Vec<TimeRange>,
    /// Scores backing the decision.
    pub evidence: MatchEvidence,
}

impl PairMatch {
    /// Returns the short side of the pair.
    #[must_use]
    pub fn clip_id(&self) -> FileId {
        match self.clip_is {
            Side::A => self.a,
            Side::B => self.b,
        }
    }

    /// Returns the long side of the pair.
    #[must_use]
    pub fn source_id(&self) -> FileId {
        match self.clip_is {
            Side::A => self.b,
            Side::B => self.a,
        }
    }

    /// Total shared length in milliseconds, after merging overlaps.
    #[must_use]
    pub fn shared_ms(&self) -> u64 {
        crate::types::total_len_ms(&self.segments)
    }
}

/// Role of one member inside a group.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, serde::Serialize, serde::Deserialize)]
pub enum MemberRole {
    /// The file the others were derived from.
    Source,
    /// A full length copy.
    Copy,
    /// A short excerpt of the source.
    Clip,
}

impl MemberRole {
    /// Stable lower case name used in the schema.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Copy => "copy",
            Self::Clip => "clip",
        }
    }

    /// Parses the value produced by [MemberRole::as_str].
    #[must_use]
    pub fn from_str_exact(s: &str) -> Option<Self> {
        match s {
            "source" => Some(Self::Source),
            "copy" => Some(Self::Copy),
            "clip" => Some(Self::Clip),
            _ => None,
        }
    }
}

/// One file inside a duplicate group.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GroupMember {
    /// File this member refers to.
    pub file: FileId,
    /// Role inside the group.
    pub role: MemberRole,
    /// Offset inside the source timeline, for clips.
    pub offset_ms: Option<u64>,
    /// Intervals shared with the source, on the source timeline.
    pub shared: Vec<TimeRange>,
}

/// A set of files that are copies of one source.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Group {
    /// Stable group number assigned during clustering.
    pub id: u32,
    /// Dominant relation kind of the group.
    pub kind: RelationKind,
    /// The file considered the source.
    pub source: FileId,
    /// All members, including the source, sorted by descending duration.
    pub members: Vec<GroupMember>,
}

impl Group {
    /// Total bytes that could be reclaimed by keeping only the source.
    #[must_use]
    pub fn reclaimable(&self, sizes: &std::collections::HashMap<FileId, u64>) -> u64 {
        self.members
            .iter()
            .filter(|m| m.file != self.source)
            .filter_map(|m| sizes.get(&m.file).copied())
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relation_round_trip() {
        for k in [
            RelationKind::Identical,
            RelationKind::SameContent,
            RelationKind::Flipped,
            RelationKind::Cropped,
            RelationKind::SubClip,
            RelationKind::Similar,
        ] {
            assert_eq!(RelationKind::from_str_exact(k.as_str()), Some(k));
        }
        assert!(RelationKind::SubClip.is_containment());
        assert!(!RelationKind::Identical.is_containment());
    }

    #[test]
    fn side_flip() {
        assert_eq!(Side::A.flip(), Side::B);
        assert_eq!(Side::B.as_str(), "b");
    }

    #[test]
    fn flags_union() {
        let f = AlgorithmFlags::PDQ.with(AlgorithmFlags::AUDIO);
        assert!(f.contains(AlgorithmFlags::PDQ));
        assert!(f.contains(AlgorithmFlags::AUDIO));
        assert!(!f.contains(AlgorithmFlags::AI));
        assert!(!AlgorithmFlags::empty().contains(AlgorithmFlags::PDQ));
        assert!(AlgorithmFlags::empty().is_empty());
    }

    #[test]
    fn pair_sides_and_shared_length() {
        let p = PairMatch {
            a: FileId(1),
            b: FileId(2),
            kind: RelationKind::SubClip,
            clip_is: Side::B,
            offset_ms: 1000,
            segments: vec![TimeRange::new(1000, 2000), TimeRange::new(1500, 2500)],
            clip_segments: Vec::new(),
            evidence: MatchEvidence::default(),
        };
        assert_eq!(p.clip_id(), FileId(2));
        assert_eq!(p.source_id(), FileId(1));
        assert_eq!(p.shared_ms(), 1500);
    }

    #[test]
    fn evidence_best_score() {
        let e = MatchEvidence {
            visual_score: 0.5,
            audio_score: Some(0.9),
            ai_score: Some(0.7),
            algorithms: AlgorithmFlags::AUDIO,
        };
        assert!((e.best_score() - 0.9).abs() < 1e-6);
    }
}
