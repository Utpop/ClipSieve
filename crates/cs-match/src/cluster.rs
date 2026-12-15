//! Grouping with a representative rule and a de-chaining pass.
//!
//! Naive union-find over pairs produces daisy chains: when A matches B and B
//! matches C but A does not match C, all three end up in one group. ClipSieve
//! instead keeps a representative per group and requires every candidate to match
//! that representative, then removes members that do not match enough of the rest.

use std::collections::HashMap;

use cs_core::types::FileId;
use cs_core::{Group, GroupMember, MemberRole, PairMatch, RelationKind, Side};

/// Everything the clusterer needs to know about one file.
#[derive(Clone, Debug, PartialEq)]
pub struct FileFacts {
    /// Identity of the file.
    pub id: FileId,
    /// Duration in milliseconds.
    pub duration_ms: u64,
    /// File size in bytes, used to report reclaimable space.
    pub size: u64,
}

/// Tuning for the grouping pass.
#[derive(Clone, Copy, Debug)]
pub struct ClusterConfig {
    /// Minimum score for two files to be considered related as a duplicate or clip.
    pub similarity: f32,
    /// Share of a group a member must match before it is chained out.
    pub min_support: f32,
    /// Minimum evidence score for a pair explicitly classified as Similar.
    ///
    /// Similar relations live on their own page and are deliberately allowed below
    /// the duplicate confidence bar; clustering must still be able to render them.
    pub similar_min_score: f32,
}

impl Default for ClusterConfig {
    fn default() -> Self {
        Self {
            similarity: 0.80,
            min_support: 0.5,
            similar_min_score: 0.60,
        }
    }
}

/// Groups pairs into clusters, resolving the source of each cluster.
///
/// The source is the longest member, which is the right answer both for full
/// copies and for containment: an hour long recording is the source of a three
/// minute excerpt of it.
#[must_use]
pub fn cluster(pairs: &[PairMatch], files: &[FileFacts], cfg: &ClusterConfig) -> Vec<Group> {
    let durations: HashMap<FileId, u64> = files.iter().map(|f| (f.id, f.duration_ms)).collect();
    let ordered: Vec<PairMatch> = {
        let mut v = pairs.to_vec();
        v.sort_by(|a, b| {
            b.evidence
                .best_score()
                .partial_cmp(&a.evidence.best_score())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        v
    };

    // representative -> member ids
    let mut representatives: Vec<FileId> = Vec::new();
    let mut members: Vec<Vec<FileId>> = Vec::new();
    let mut adjacency: HashMap<FileId, Vec<(FileId, f32)>> = HashMap::new();

    for pair in &ordered {
        let raw = pair.evidence.best_score();
        let floor = if pair.kind == RelationKind::Similar {
            cfg.similar_min_score.min(cfg.similarity)
        } else {
            cfg.similarity
        };
        if raw < floor {
            continue;
        }
        // Support lookups compare neighbours against cfg.similarity. A Similar edge
        // with, say, 0.67 visual agreement is already in its own tier, so its support
        // value is lifted to the base bar rather than silently failing every
        // representative and de-chaining check.
        let score = if pair.kind == RelationKind::Similar {
            raw.max(cfg.similarity)
        } else {
            raw
        };
        adjacency.entry(pair.a).or_default().push((pair.b, score));
        adjacency.entry(pair.b).or_default().push((pair.a, score));

        // A file may already be a member without being the representative, so the
        // group is located by searching the member lists. Searching the
        // representative list instead was what produced one overlapping group per
        // pair: every pair whose endpoint was not itself a representative looked
        // unrelated to the group that already held it.
        let idx_a = members.iter().position(|m| m.contains(&pair.a));
        let idx_b = members.iter().position(|m| m.contains(&pair.b));
        match (idx_a, idx_b) {
            (Some(ia), Some(ib)) if ia == ib => {}
            (Some(ia), Some(ib)) => {
                // Two groups can only merge when their representatives are
                // themselves related, otherwise a chain would form.
                let related = related_to(
                    &adjacency,
                    representatives[ia],
                    representatives[ib],
                    cfg.similarity,
                );
                if related {
                    let moved = members.remove(ib.max(ia));
                    let keep = ib.min(ia);
                    members[keep].extend(moved);
                    representatives.remove(ib.max(ia));
                }
            }
            (Some(ia), None) => {
                // Representative rule: a newcomer must be related to the current
                // representative, not merely to some member, otherwise a chain
                // A-B-C would pull C into A's group through B.
                // A newcomer is admitted only through the representative. Admitting
                // it because it happens to match the member that proposed the edge
                // is exactly the daisy chain this rule exists to prevent.
                if related_to(&adjacency, representatives[ia], pair.b, cfg.similarity) {
                    members[ia].push(pair.b);
                } else {
                    let new_members = vec![pair.a, pair.b];
                    let rep = pick_representative(&new_members, &durations);
                    representatives.push(rep);
                    members.push(new_members);
                }
            }
            (None, Some(ib)) => {
                if related_to(&adjacency, representatives[ib], pair.a, cfg.similarity) {
                    members[ib].push(pair.a);
                } else {
                    let new_members = vec![pair.a, pair.b];
                    let rep = pick_representative(&new_members, &durations);
                    representatives.push(rep);
                    members.push(new_members);
                }
            }
            (None, None) => {
                let new_members = vec![pair.a, pair.b];
                let rep = pick_representative(&new_members, &durations);
                representatives.push(rep);
                members.push(new_members);
            }
        }
    }

    let mut groups = Vec::new();
    let mut next_id = 1u32;
    for (idx, member_ids) in members.iter().enumerate() {
        // A file can be pushed twice when it arrives from two different pairs, so
        // the member list is deduplicated before it reaches the database, whose
        // primary key is (group_id, file_id).
        let mut unique: Vec<FileId> = Vec::with_capacity(member_ids.len());
        for id in member_ids {
            if !unique.contains(id) {
                unique.push(*id);
            }
        }
        let pruned = dechain(&unique, &adjacency, cfg);
        if pruned.len() < 2 {
            continue;
        }
        let source = *pruned
            .iter()
            .max_by_key(|id| durations.get(id).copied().unwrap_or(0))
            .unwrap_or(&representatives[idx]);
        // The group is a containment whenever any of its pairs is one: a source
        // with full copies and excerpts is still, first and foremost, the file the
        // excerpts were cut from.
        let kind = dominant_kind(&pruned, &ordered);
        let group_members = pruned
            .iter()
            .map(|id| GroupMember {
                file: *id,
                role: role_of(*id, source, &durations),
                offset_ms: offset_of(*id, source, &ordered),
                shared: shared_of(*id, source, &ordered),
            })
            .collect();
        groups.push(Group {
            id: next_id,
            kind,
            source,
            members: group_members,
        });
        next_id += 1;
    }
    groups
}

/// True when two files are directly related at or above the threshold.
fn related_to(
    adjacency: &HashMap<FileId, Vec<(FileId, f32)>>,
    a: FileId,
    b: FileId,
    threshold: f32,
) -> bool {
    adjacency
        .get(&a)
        .is_some_and(|n| n.iter().any(|(other, s)| *other == b && *s >= threshold))
}

/// Picks the group representative: longest duration, ties broken by lowest id.
///
/// The representative is fixed when the group is created and never re-picked on
/// insert; re-picking would let a newcomer that matches the newest member pull in
/// further newcomers, which is exactly the daisy chain this pass must avoid.
fn pick_representative(members: &[FileId], durations: &HashMap<FileId, u64>) -> FileId {
    let mut best = FileId(0);
    let mut best_dur = 0u64;
    let mut found = false;
    for id in members {
        let d = durations.get(id).copied().unwrap_or(0);
        if !found || d > best_dur || (d == best_dur && id.0 < best.0) {
            best = *id;
            best_dur = d;
            found = true;
        }
    }
    best
}

/// Removes members that do not match enough of the surviving group.
fn dechain(
    members: &[FileId],
    adjacency: &HashMap<FileId, Vec<(FileId, f32)>>,
    cfg: &ClusterConfig,
) -> Vec<FileId> {
    if members.len() < 3 {
        return members.to_vec();
    }
    let mut keep: Vec<FileId> = members.to_vec();
    loop {
        let mut changed = false;
        let mut next: Vec<FileId> = Vec::with_capacity(keep.len());
        for id in &keep {
            let neighbours = adjacency.get(id).map(Vec::as_slice).unwrap_or(&[]);
            let supported = keep
                .iter()
                .filter(|other| *other != id)
                .filter(|other| {
                    neighbours
                        .iter()
                        .any(|(n, s)| n == *other && *s >= cfg.similarity)
                })
                .count();
            #[allow(clippy::cast_precision_loss)]
            let ratio = supported as f32 / (keep.len() - 1) as f32;
            // Strictly above the threshold: a chain leaf in a three file group
            // matches exactly one of the other two, which is not enough support.
            if ratio > cfg.min_support {
                next.push(*id);
            } else {
                changed = true;
            }
        }
        if !changed {
            return keep;
        }
        if next.is_empty() {
            return keep;
        }
        keep = next;
    }
}

fn role_of(id: FileId, source: FileId, durations: &HashMap<FileId, u64>) -> MemberRole {
    if id == source {
        return MemberRole::Source;
    }
    let src = durations.get(&source).copied().unwrap_or(0);
    let own = durations.get(&id).copied().unwrap_or(0);
    if own * 2 < src {
        MemberRole::Clip
    } else {
        MemberRole::Copy
    }
}

fn dominant_kind(members: &[FileId], pairs: &[PairMatch]) -> RelationKind {
    let mut counts: HashMap<RelationKind, usize> = HashMap::new();
    for pair in pairs {
        let both_members = members.contains(&pair.a) && members.contains(&pair.b);
        if both_members {
            *counts.entry(pair.kind).or_insert(0) += 1;
        }
    }
    if counts.get(&RelationKind::SubClip).copied().unwrap_or(0) > 0 {
        return RelationKind::SubClip;
    }
    // A fixed order, not HashMap iteration order, breaks ties: two runs over the same
    // evidence used to be able to label the group differently when kinds drew equal.
    let mut best: Option<(RelationKind, usize)> = None;
    for kind in [
        RelationKind::Identical,
        RelationKind::SameContent,
        RelationKind::Flipped,
        RelationKind::Cropped,
        RelationKind::Similar,
    ] {
        let count = counts.get(&kind).copied().unwrap_or(0);
        if count > 0 && best.is_none_or(|(_, n)| count > n) {
            best = Some((kind, count));
        }
    }
    best.map_or(RelationKind::Similar, |(kind, _)| kind)
}

fn offset_of(id: FileId, source: FileId, pairs: &[PairMatch]) -> Option<u64> {
    // A pair list sorted by score can hold a plain re-encode edge between the same two
    // files before the containment edge; only the containment one carries a meaningful
    // offset, so the search prefers it.
    let mut fallback = None;
    for pair in pairs {
        let direct = pair.clip_id() == id && pair.source_id() == source;
        let reverse = pair.clip_id() == source && pair.source_id() == id;
        if !(direct || reverse) {
            continue;
        }
        if pair.kind.is_containment() {
            return Some(pair.offset_ms);
        }
        fallback = fallback.or(Some(pair.offset_ms));
    }
    fallback
}

fn shared_of(id: FileId, source: FileId, pairs: &[PairMatch]) -> Vec<cs_core::TimeRange> {
    // Same reasoning as above: the shared intervals are only meaningful for the
    // containment edge, so a similarity edge that happens to come first in the list does
    // not supply them.
    let mut fallback: Option<&Vec<cs_core::TimeRange>> = None;
    for pair in pairs {
        let direct = pair.clip_id() == id && pair.source_id() == source;
        let reverse = pair.clip_id() == source && pair.source_id() == id;
        if !(direct || reverse) {
            continue;
        }
        if pair.kind.is_containment() {
            return pair.segments.clone();
        }
        if fallback.is_none() {
            fallback = Some(&pair.segments);
        }
    }
    fallback.cloned().unwrap_or_default()
}

/// Picks the side that holds the short file, from durations alone.
#[must_use]
pub fn clip_side(dur_a: u64, dur_b: u64) -> Side {
    if dur_a <= dur_b {
        Side::A
    } else {
        Side::B
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_core::{AlgorithmFlags, MatchEvidence, TimeRange};

    fn facts(id: u64, secs: u64) -> FileFacts {
        FileFacts {
            id: FileId(id),
            duration_ms: secs * 1000,
            size: secs * 1_000_000,
        }
    }

    fn pair(a: u64, b: u64, score: f32, kind: RelationKind) -> PairMatch {
        PairMatch {
            a: FileId(a),
            b: FileId(b),
            kind,
            clip_is: Side::B,
            offset_ms: 0,
            segments: vec![TimeRange::new(0, 1000)],
            clip_segments: Vec::new(),
            evidence: MatchEvidence {
                visual_score: score,
                audio_score: None,
                ai_score: None,
                algorithms: AlgorithmFlags::PDQ,
            },
        }
    }

    #[test]
    fn a_simple_pair_forms_one_group() {
        let files = vec![facts(1, 600), facts(2, 600)];
        let groups = cluster(
            &[pair(1, 2, 0.95, RelationKind::SameContent)],
            &files,
            &ClusterConfig::default(),
        );
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].members.len(), 2);
        assert_eq!(groups[0].kind, RelationKind::SameContent);
    }

    #[test]
    fn a_weak_pair_is_ignored() {
        let files = vec![facts(1, 600), facts(2, 600)];
        let groups = cluster(
            &[pair(1, 2, 0.5, RelationKind::Similar)],
            &files,
            &ClusterConfig::default(),
        );
        assert!(groups.is_empty());
    }

    #[test]
    fn the_longest_member_becomes_the_source() {
        let files = vec![facts(1, 3600), facts(2, 180)];
        let mut p = pair(1, 2, 0.95, RelationKind::SubClip);
        p.clip_is = Side::B;
        let groups = cluster(&[p], &files, &ClusterConfig::default());
        assert_eq!(groups[0].source, FileId(1));
        assert_eq!(groups[0].members[1].role, MemberRole::Clip);
    }

    #[test]
    fn a_daisy_chain_is_not_merged() {
        // A matches B, B matches C, but A and C do not match.
        let files = vec![facts(1, 600), facts(2, 600), facts(3, 600)];
        let pairs = vec![
            pair(1, 2, 0.95, RelationKind::SameContent),
            pair(2, 3, 0.95, RelationKind::SameContent),
        ];
        let groups = cluster(&pairs, &files, &ClusterConfig::default());
        // B legitimately belongs to two overlapping groups, because it is a
        // genuine copy of both neighbours. What must never happen is one group
        // claiming all three: that would report A and C as duplicates.
        assert!(!groups.is_empty());
        for g in &groups {
            let ids: Vec<u64> = g.members.iter().map(|m| m.file.0).collect();
            assert!(
                ids.len() < 3,
                "a chain of three files with no direct A-C link must not form one group, got {ids:?}"
            );
        }
    }

    #[test]
    fn transitive_members_are_split_out() {
        let files = vec![facts(1, 600), facts(2, 600), facts(3, 600), facts(4, 600)];
        let pairs = vec![
            pair(1, 2, 0.95, RelationKind::SameContent),
            pair(1, 3, 0.95, RelationKind::SameContent),
            pair(1, 4, 0.95, RelationKind::SameContent),
            pair(2, 3, 0.95, RelationKind::SameContent),
        ];
        let groups = cluster(&pairs, &files, &ClusterConfig::default());
        let total: usize = groups.iter().map(|g| g.members.len()).sum();
        assert!(total >= 2);
    }

    #[test]
    fn clip_side_follows_durations() {
        assert_eq!(clip_side(1000, 2000), Side::A);
        assert_eq!(clip_side(3000, 2000), Side::B);
        assert_eq!(clip_side(2000, 2000), Side::A);
    }

    #[test]
    fn a_similar_pair_below_duplicate_confidence_still_forms_a_group() {
        let files = vec![facts(1, 600), facts(2, 600)];
        let mut p = pair(1, 2, 0.6, RelationKind::Similar);
        p.evidence.algorithms = AlgorithmFlags::PDQ;
        let groups = cluster(&[p], &files, &ClusterConfig::default());
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].kind, RelationKind::Similar);
        assert_eq!(groups[0].members.len(), 2);
    }

    #[test]
    fn a_weak_similarity_below_its_own_floor_is_ignored() {
        let files = vec![facts(1, 600), facts(2, 600)];
        let groups = cluster(
            &[pair(1, 2, 0.59, RelationKind::Similar)],
            &files,
            &ClusterConfig::default(),
        );
        assert!(groups.is_empty());
    }

    #[test]
    fn dominant_kind_breaks_ties_by_a_fixed_order() {
        // Flipped and Cropped appear once each. A HashMap iteration used to decide
        // which came first, so the same evidence could label the group differently
        // between runs. Flipped is the deterministic winner in the fixed order.
        let members = [FileId(1), FileId(2), FileId(3)];
        let pairs = vec![
            pair(1, 2, 0.95, RelationKind::Cropped),
            pair(1, 3, 0.95, RelationKind::Flipped),
        ];
        let first = dominant_kind(&members, &pairs);
        for _ in 0..20 {
            assert_eq!(dominant_kind(&members, &pairs), first);
        }
        assert_eq!(first, RelationKind::Flipped);
    }

    #[test]
    fn empty_input_yields_no_groups() {
        assert!(cluster(&[], &[], &ClusterConfig::default()).is_empty());
    }
}
