//! Human and machine readable reports.
//!
//! The JSON shape is the stable interface: the CLI prints it, the GUI toasts it,
//! and the acceptance harness parses it. Field names are snake case and mirror the
//! domain model so that a change is obvious in review.

use std::collections::HashMap;

use cs_core::types::{FileId, TimeRange};
use cs_core::{Group, PairMatch, RelationKind};
use serde::Serialize;

/// One member of a reported group.
#[derive(Clone, Debug, Serialize)]
pub struct ReportMember {
    /// Database identity.
    pub file_id: u64,
    /// Absolute path.
    pub path: String,
    /// Duration in milliseconds.
    pub duration_ms: u64,
    /// Size in bytes.
    pub size: u64,
    /// Role name: source, copy or clip.
    pub role: String,
    /// Offset inside the source, for clips.
    pub offset_ms: Option<u64>,
    /// Intervals shared with the source.
    pub shared: Vec<TimeRange>,
}

/// One reported group.
#[derive(Clone, Debug, Serialize)]
pub struct ReportGroup {
    /// Stable group number.
    pub group_id: u32,
    /// Dominant relation name.
    pub kind: String,
    /// Identity of the source file.
    pub source: u64,
    /// Bytes that could be reclaimed by deleting every non source member.
    pub reclaimable_bytes: u64,
    /// Members, source first.
    pub members: Vec<ReportMember>,
}

/// One reported pair, including the correspondence points the UI needs.
#[derive(Clone, Debug, Serialize)]
pub struct ReportPair {
    /// First file.
    pub a: u64,
    /// Second file.
    pub b: u64,
    /// Relation name.
    pub kind: String,
    /// Side that holds the short file: a or b.
    pub clip_is: String,
    /// Offset of the clip inside the source.
    pub offset_ms: u64,
    /// Shared intervals on the source timeline.
    pub segments: Vec<TimeRange>,
    /// Shared intervals on the clip timeline.
    pub clip_segments: Vec<TimeRange>,
    /// Visual score.
    pub visual_score: f32,
    /// Audio score.
    pub audio_score: Option<f32>,
    /// Embedding score.
    pub ai_score: Option<f32>,
    /// Algorithm flag bits as a list of names.
    pub algorithms: Vec<String>,
}

/// Top level report document.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    /// Schema version of the report itself.
    pub version: u32,
    /// Files that were compared.
    pub files: usize,
    /// Confirmed pairs.
    pub pairs: Vec<ReportPair>,
    /// Groups.
    pub groups: Vec<ReportGroup>,
    /// Total bytes that could be reclaimed.
    pub reclaimable_bytes: u64,
}

/// Builds a report from pairs, groups and file facts.
#[must_use]
pub fn build_report(
    pairs: &[PairMatch],
    groups: &[Group],
    files: &HashMap<FileId, (String, u64, u64)>,
) -> Report {
    let report_pairs: Vec<ReportPair> = pairs
        .iter()
        .map(|p| ReportPair {
            a: p.a.0,
            b: p.b.0,
            kind: p.kind.as_str().to_string(),
            clip_is: p.clip_is.as_str().to_string(),
            offset_ms: p.offset_ms,
            segments: p.segments.clone(),
            clip_segments: p.clip_segments.clone(),
            visual_score: p.evidence.visual_score,
            audio_score: p.evidence.audio_score,
            ai_score: p.evidence.ai_score,
            algorithms: flag_names(p.evidence.algorithms),
        })
        .collect();

    // The groups table records role and offset but not the shared intervals, so a
    // report rebuilt from the database has to recover them from the pairs. Doing it
    // here keeps the JSON identical whether it was rendered right after a comparison
    // or read back after a restart.
    let mut shared_of: HashMap<(FileId, FileId), Vec<TimeRange>> = HashMap::new();
    for p in pairs {
        if !p.kind.is_containment() {
            continue;
        }
        let (clip, source) = (p.clip_id(), p.source_id());
        shared_of.insert((clip, source), p.segments.clone());
        shared_of.insert((source, clip), p.segments.clone());
    }

    let mut total = 0u64;
    let report_groups: Vec<ReportGroup> = groups
        .iter()
        .map(|g| {
            let mut members: Vec<ReportMember> = g
                .members
                .iter()
                .map(|m| {
                    let (path, size, duration_ms) = files
                        .get(&m.file)
                        .cloned()
                        .unwrap_or_else(|| (String::new(), 0, 0));
                    // A group rendered straight after a comparison still carries its
                    // intervals; one read back from the database does not, so the pair
                    // table is consulted instead.
                    let shared = if m.shared.is_empty() {
                        shared_of
                            .get(&(m.file, g.source))
                            .cloned()
                            .unwrap_or_default()
                    } else {
                        m.shared.clone()
                    };
                    ReportMember {
                        file_id: m.file.0,
                        path,
                        duration_ms,
                        size,
                        role: m.role.as_str().to_string(),
                        offset_ms: m.offset_ms,
                        shared,
                    }
                })
                .collect();
            // Sorted on the source-first order, not on the rendered role name: comparing
            // strings meant a rename in \`as_str\` would silently reorder every group.
            members.sort_by_key(|m| (m.role != "source", std::cmp::Reverse(m.duration_ms)));
            // Similar videos are not duplicates: deleting them is a human decision,
            // so they must not inflate the "reclaimable" total.
            let reclaimable: u64 = if g.kind == RelationKind::Similar {
                0
            } else {
                members
                    .iter()
                    .filter(|m| m.file_id != g.source.0)
                    .map(|m| m.size)
                    .sum()
            };
            total += reclaimable;
            ReportGroup {
                group_id: g.id,
                kind: g.kind.as_str().to_string(),
                source: g.source.0,
                reclaimable_bytes: reclaimable,
                members,
            }
        })
        .collect();

    Report {
        version: 1,
        files: files.len(),
        pairs: report_pairs,
        groups: report_groups,
        reclaimable_bytes: total,
    }
}

/// Renders the flag bits as stable names.
#[must_use]
pub fn flag_names(flags: cs_core::AlgorithmFlags) -> Vec<String> {
    let mut out = Vec::new();
    for (flag, name) in [
        (cs_core::AlgorithmFlags::PDQ, "pdq"),
        (cs_core::AlgorithmFlags::GRAY, "gray"),
        (cs_core::AlgorithmFlags::AUDIO, "audio"),
        (cs_core::AlgorithmFlags::AI, "ai"),
    ] {
        if flags.contains(flag) {
            out.push(name.to_string());
        }
    }
    out
}

/// Formats a byte count for the terminal.
#[must_use]
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_core::{AlgorithmFlags, GroupMember, MatchEvidence, MemberRole, RelationKind, Side};

    fn pair() -> PairMatch {
        PairMatch {
            a: FileId(1),
            b: FileId(2),
            kind: RelationKind::SubClip,
            clip_is: Side::B,
            offset_ms: 60_000,
            segments: vec![TimeRange::new(60_000, 120_000)],
            clip_segments: Vec::new(),
            evidence: MatchEvidence {
                visual_score: 0.0,
                audio_score: Some(0.93),
                ai_score: Some(0.91),
                algorithms: AlgorithmFlags::AUDIO.with(AlgorithmFlags::AI),
            },
        }
    }

    fn group() -> Group {
        Group {
            id: 1,
            kind: RelationKind::SubClip,
            source: FileId(1),
            members: vec![
                GroupMember {
                    file: FileId(1),
                    role: MemberRole::Source,
                    offset_ms: None,
                    shared: Vec::new(),
                },
                GroupMember {
                    file: FileId(2),
                    role: MemberRole::Clip,
                    offset_ms: Some(60_000),
                    shared: Vec::new(),
                },
            ],
        }
    }

    fn files() -> HashMap<FileId, (String, u64, u64)> {
        let mut m = HashMap::new();
        m.insert(
            FileId(1),
            ("long.mp4".to_string(), 4_000_000_000, 3_600_000),
        );
        m.insert(FileId(2), ("clip.mp4".to_string(), 100_000_000, 60_000));
        m
    }

    #[test]
    fn report_carries_scores_and_algorithms() {
        let r = build_report(&[pair()], &[group()], &files());
        assert_eq!(r.pairs.len(), 1);
        assert_eq!(r.pairs[0].kind, "sub_clip");
        assert_eq!(r.pairs[0].algorithms, vec!["audio", "ai"]);
        assert_eq!(r.pairs[0].offset_ms, 60_000);
    }

    #[test]
    fn report_sources_first_and_counts_reclaimable() {
        let r = build_report(&[pair()], &[group()], &files());
        let g = &r.groups[0];
        assert_eq!(g.members[0].role, "source");
        assert_eq!(g.reclaimable_bytes, 100_000_000);
        assert_eq!(r.reclaimable_bytes, 100_000_000);
    }

    #[test]
    fn similar_groups_claim_no_reclaimable_space() {
        let mut similar = group();
        similar.kind = RelationKind::Similar;
        let r = build_report(&[], &[similar], &files());
        assert_eq!(r.groups[0].kind, "similar");
        assert_eq!(r.groups[0].reclaimable_bytes, 0);
        assert_eq!(r.reclaimable_bytes, 0);
    }

    #[test]
    fn report_serializes_to_json() {
        let r = build_report(&[pair()], &[group()], &files());
        let text = serde_json::to_string_pretty(&r).unwrap();
        assert!(text.contains("\"sub_clip\""));
        assert!(text.contains("\"offset_ms\": 60000"));
    }

    #[test]
    fn flag_names_are_stable() {
        assert_eq!(flag_names(AlgorithmFlags::PDQ), vec!["pdq"]);
        assert!(flag_names(AlgorithmFlags::empty()).is_empty());
    }

    #[test]
    fn byte_formatting_is_readable() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1024), "1.0 KiB");
        assert_eq!(human_bytes(1024 * 1024), "1.0 MiB");
    }
}
